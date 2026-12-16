//! The storage API: the S3 subset, through OpenDAL, with session keys that
//! renew themselves.

use std::fmt;
use std::ops::RangeBounds;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use opendal::reqsign_core::{self, Context, ProvideCredential};
use opendal::services::S3;
use opendal::services::reqsign_aws_v4;
use opendal::{ErrorKind, Executor, HttpTransporter, OperationContext, Operator};
use opendal_executor_tokio::TokioExecutor;
use opendal_http_transport_reqwest::ReqwestTransport;

use crate::client::DriveClient;
use crate::drive::StorageLocation;
use crate::error::{ApiError, Error, Operation, StorageErrorKind};
use crate::ids::Timestamp;

/// How long before a storage session's `expires_at` [`Storage`] renews its
/// keys, at the latest: 2 minutes, the least the Provider API v1 asks of
/// clients.
pub const STORAGE_KEY_RENEWAL_MARGIN: Duration = Duration::from_secs(2 * 60);

/// The least time keys from a new session are handed to the signer for, so
/// the operation that started the session can sign with them however close
/// to `expires_at` they arrive.
const SIGNING_WINDOW: Duration = Duration::from_secs(15);

/// Size of each part of a multipart upload. S3 needs at least 5 MiB.
const PART_BYTES: usize = 8 * 1024 * 1024;

/// What a `HeadObject` tells about an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ObjectInfo {
    /// The object's size in bytes.
    pub size: u64,
}

/// Storage API access for one drive, as one member.
///
/// Keys are object keys relative to the drive's prefix, such as `d` or
/// `c/<keyed hash>`. Objects are write-once: [`Storage::put`] never
/// replaces an object.
///
/// The first operation starts a storage session at the sync API. The keys
/// are renewed [`STORAGE_KEY_RENEWAL_MARGIN`] before their `expires_at` at
/// the latest, so operations never run with expired keys. Keys that arrive
/// with less life left than that still sign the request that fetched them,
/// so short sessions make progress at the cost of at most one new session
/// per request. When the
/// storage API refuses the keys (after a role change, say), the operation
/// starts a new session and runs once more. Cheap to clone; clones share
/// connections and keys.
#[derive(Clone)]
pub struct Storage {
    drive: DriveClient,
    location: Arc<StorageLocation>,
    /// The operator in use. Renewing the keys swaps in a new one.
    operator: Arc<ArcSwap<Operator>>,
}

impl fmt::Debug for Storage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Storage")
            .field("drive", self.drive.id())
            .finish_non_exhaustive()
    }
}

impl Storage {
    pub(crate) fn new(drive: &DriveClient, location: &StorageLocation) -> Result<Self, Error> {
        crate::url::check_endpoint(&location.endpoint)?;
        let operator = build_operator(drive, location)?;
        Ok(Self {
            drive: drive.clone(),
            location: Arc::new(location.clone()),
            operator: Arc::new(ArcSwap::from_pointee(operator)),
        })
    }

    /// Runs `op` with the current keys; if the storage API refuses them,
    /// starts a new session and runs it once more.
    ///
    /// `op` is a plain `Fn` returning a future, not an `AsyncFn`: futures
    /// called through `AsyncFn` bounds can't be shown to be `Send`.
    async fn run<T, F, Fut>(&self, operation: Operation, key: &str, op: F) -> Result<T, Error>
    where
        F: Fn(Operator) -> Fut,
        Fut: Future<Output = opendal::Result<T>>,
    {
        let in_use = self.operator.load_full();
        let err = match op(Operator::clone(&in_use)).await {
            Ok(value) => return Ok(value),
            Err(err) if err.kind() == ErrorKind::PermissionDenied => err,
            Err(err) => return Err(storage_error(err, operation, key)),
        };
        tracing::debug!(drive = %self.drive.id(), %operation, error = %err, "storage keys refused, renewing");
        let operator = self.renew(&in_use)?;
        op(operator)
            .await
            .map_err(|err| storage_error(err, operation, key))
    }

    /// Replaces the operator, and with it the cached keys, unless another
    /// caller already replaced `refused`.
    fn renew(&self, refused: &Arc<Operator>) -> Result<Operator, Error> {
        let current = self.operator.load();
        if !Arc::ptr_eq(&current, refused) {
            return Ok(Operator::clone(&current));
        }
        let renewed = Arc::new(build_operator(&self.drive, &self.location)?);
        let previous = self
            .operator
            .compare_and_swap(refused, Arc::clone(&renewed));
        if Arc::ptr_eq(&previous, refused) {
            Ok(Operator::clone(&renewed))
        } else {
            Ok(Operator::clone(&previous))
        }
    }

    /// Stores a new object, failing if one already exists under `key`.
    ///
    /// Returns once the provider has stored it durably.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`] with [`StorageErrorKind::AlreadyExists`] if the key
    /// is taken, [`StorageErrorKind::Denied`] if the caller's role can't
    /// write, or [`Error::Api`] if no storage session could be started.
    pub async fn put(&self, key: &str, data: impl Into<Bytes>) -> Result<(), Error> {
        let data = data.into();
        self.run(Operation::Put, key, |operator| {
            let data = data.clone();
            async move {
                operator
                    .write_with(key, data)
                    .if_not_exists(true)
                    .await
                    .map(drop)
            }
        })
        .await
    }

    /// Reads a whole object.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`] with [`StorageErrorKind::NotFound`] if there is no
    /// such object, or as for [`Self::put`].
    pub async fn get(&self, key: &str) -> Result<Bytes, Error> {
        self.run(Operation::Get, key, |operator| async move {
            operator.read(key).await.map(|buffer| buffer.to_bytes())
        })
        .await
    }

    /// Reads part of an object, such as `0..4096` or `1024..`.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`] with [`StorageErrorKind::InvalidRange`] if the
    /// range starts past the end, or as for [`Self::get`].
    pub async fn get_range(
        &self,
        key: &str,
        range: impl RangeBounds<u64> + Clone + Send + Sync,
    ) -> Result<Bytes, Error> {
        self.run(Operation::Get, key, |operator| {
            let range = range.clone();
            async move {
                operator
                    .read_with(key)
                    .range(range)
                    .await
                    .map(|buffer| buffer.to_bytes())
            }
        })
        .await
    }

    /// The object's size, or `None` if there is no such object.
    ///
    /// # Errors
    ///
    /// As for [`Self::put`].
    pub async fn head(&self, key: &str) -> Result<Option<ObjectInfo>, Error> {
        self.run(Operation::Head, key, |operator| async move {
            match operator.stat(key).await {
                Ok(meta) => Ok(Some(ObjectInfo {
                    size: meta.content_length(),
                })),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
                Err(err) => Err(err),
            }
        })
        .await
    }

    /// Lists every object key under `dir` (such as `k/`), in ascending order,
    /// starting after `start_after` if given.
    ///
    /// # Errors
    ///
    /// As for [`Self::put`].
    pub async fn list(&self, dir: &str, start_after: Option<&str>) -> Result<Vec<String>, Error> {
        let entries: Vec<opendal::Entry> = self
            .run(Operation::List, dir, |operator| async move {
                let mut lister = operator.lister_with(dir).recursive(true);
                if let Some(start_after) = start_after {
                    lister = lister.start_after(start_after);
                }
                lister.await?.try_collect().await
            })
            .await?;
        let mut keys: Vec<String> = entries
            .into_iter()
            .filter(|entry| !entry.metadata().is_dir())
            .map(|entry| entry.path().to_owned())
            .collect();
        keys.sort_unstable();
        Ok(keys)
    }

    /// Deletes an object. Owners only. Deleting a missing object succeeds.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`] with [`StorageErrorKind::Denied`] for non-owners,
    /// or as for [`Self::put`].
    pub async fn delete(&self, key: &str) -> Result<(), Error> {
        self.run(Operation::Delete, key, |operator| async move {
            operator.delete(key).await
        })
        .await
    }

    /// Opens a streaming upload of a new object, sent as a multipart upload
    /// when it grows past one part (8 MiB).
    ///
    /// # Errors
    ///
    /// As for [`Self::put`].
    pub async fn writer(&self, key: &str) -> Result<StorageWriter, Error> {
        let inner = self
            .run(Operation::Put, key, |operator| async move {
                operator
                    .writer_with(key)
                    .if_not_exists(true)
                    .chunk(PART_BYTES)
                    .await
            })
            .await?;
        Ok(StorageWriter {
            inner,
            key: key.to_owned(),
        })
    }
}

fn build_operator(drive: &DriveClient, location: &StorageLocation) -> Result<Operator, Error> {
    let loader = SessionLoader {
        drive: drive.clone(),
    };
    let builder = S3::default()
        .endpoint(&location.endpoint)
        .bucket(&location.bucket)
        .region(&location.region)
        .root(&format!("/{}", location.prefix))
        .disable_config_load()
        .disable_ec2_metadata()
        .credential_provider(loader);
    let context = OperationContext::new()
        .with_http_transport(HttpTransporter::new(ReqwestTransport::new(
            drive.http().clone(),
        )))
        .with_executor(Executor::with(TokioExecutor::default()));
    let operator = Operator::new(builder)
        .map_err(|err| storage_error(err, Operation::Setup, ""))?
        .with_context(context);
    Ok(operator)
}

/// A streaming upload from [`Storage::writer`]. Nothing is visible until
/// [`StorageWriter::close`] succeeds.
pub struct StorageWriter {
    inner: opendal::Writer,
    key: String,
}

impl fmt::Debug for StorageWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageWriter")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl StorageWriter {
    /// Appends bytes to the upload.
    ///
    /// # Errors
    ///
    /// As for [`Storage::put`].
    pub async fn write(&mut self, data: impl Into<Bytes>) -> Result<(), Error> {
        self.inner
            .write(data.into())
            .await
            .map_err(|err| storage_error(err, Operation::Put, &self.key))
    }

    /// Finishes the upload. Returns once the object is durably stored.
    ///
    /// # Errors
    ///
    /// As for [`Storage::put`], including
    /// [`StorageErrorKind::AlreadyExists`].
    pub async fn close(mut self) -> Result<(), Error> {
        self.inner
            .close()
            .await
            .map(drop)
            .map_err(|err| storage_error(err, Operation::Put, &self.key))
    }

    /// Abandons the upload and frees the parts sent so far.
    ///
    /// # Errors
    ///
    /// As for [`Storage::put`].
    pub async fn abort(mut self) -> Result<(), Error> {
        self.inner
            .abort()
            .await
            .map_err(|err| storage_error(err, Operation::Abort, &self.key))
    }
}

/// Starts storage sessions for OpenDAL's signer whenever it needs keys.
struct SessionLoader {
    drive: DriveClient,
}

impl fmt::Debug for SessionLoader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionLoader")
            .field("drive", self.drive.id())
            .finish_non_exhaustive()
    }
}

impl ProvideCredential for SessionLoader {
    type Credential = reqsign_aws_v4::Credential;

    async fn provide_credential(
        &self,
        _ctx: &Context,
    ) -> reqsign_core::Result<Option<Self::Credential>> {
        let keys = match self.drive.session().await {
            Ok(keys) => keys,
            Err(err) => {
                tracing::debug!(drive = %self.drive.id(), error = %err, "storage session failed");
                return Err(reqsign_core::Error::credential_invalid(
                    "cannot start a storage session",
                )
                .with_source(err));
            }
        };
        let renew_at = renewal_due(keys.expires_at, Timestamp::now());
        tracing::debug!(
            drive = %self.drive.id(),
            expires_at = keys.expires_at.as_secs(),
            renew_at = renew_at.as_secs(),
            "storage session started"
        );
        let renew_at = i64::try_from(renew_at.as_secs()).unwrap_or(i64::MAX);
        Ok(Some(reqsign_aws_v4::Credential {
            access_key_id: keys.access_key_id,
            secret_access_key: keys.secret_access_key,
            session_token: keys.session_token,
            expires_in: Some(reqsign_core::time::Timestamp::from_second(renew_at)?),
        }))
    }
}

/// When keys that expire at `expires_at`, fetched at `now`, are due for
/// renewal: [`STORAGE_KEY_RENEWAL_MARGIN`] before `expires_at`, but no sooner
/// than [`SIGNING_WINDOW`] after `now` and never after `expires_at`.
///
/// The signer is told the keys expire at this time, so it renews them by
/// then whatever margin of its own it keeps.
fn renewal_due(expires_at: Timestamp, now: Timestamp) -> Timestamp {
    let due = expires_at
        .as_secs()
        .saturating_sub(STORAGE_KEY_RENEWAL_MARGIN.as_secs());
    let signable = now.saturating_add(SIGNING_WINDOW).as_secs();
    Timestamp::from_secs(due.max(signable).min(expires_at.as_secs()))
}

/// The sync API's answer that made [`SessionLoader`] fail, found in the
/// source chain OpenDAL and reqsign keep for a signing failure.
fn session_error(err: &opendal::Error) -> Option<ApiError> {
    std::iter::successors(std::error::Error::source(err), |source| source.source()).find_map(
        |source| match source.downcast_ref::<Error>() {
            Some(Error::Api(api)) => Some(api.clone()),
            _ => None,
        },
    )
}

fn storage_error(err: opendal::Error, operation: Operation, key: &str) -> Error {
    if let Some(api) = session_error(&err) {
        return Error::Api(api);
    }
    let kind = match err.kind() {
        ErrorKind::NotFound => StorageErrorKind::NotFound,
        ErrorKind::ConditionNotMatch | ErrorKind::AlreadyExists => StorageErrorKind::AlreadyExists,
        ErrorKind::PermissionDenied => StorageErrorKind::Denied,
        ErrorKind::RangeNotSatisfied => StorageErrorKind::InvalidRange,
        _ => StorageErrorKind::Other,
    };
    Error::Storage {
        kind,
        operation,
        key: key.to_owned(),
        source: Box::new(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, Credential, DriveId, ProviderUrl};

    fn renewal_due_at(expires_at: u64, now: u64) -> u64 {
        renewal_due(Timestamp::from_secs(expires_at), Timestamp::from_secs(now)).as_secs()
    }

    #[test]
    fn keys_are_due_for_renewal_the_margin_before_they_expire() {
        assert_eq!(renewal_due_at(1000, 100), 880);
    }

    #[test]
    fn keys_that_arrive_inside_the_margin_last_one_signing_window() {
        assert_eq!(renewal_due_at(1000, 870), 885);
        assert_eq!(renewal_due_at(1000, 900), 915);
    }

    #[test]
    fn keys_are_never_kept_past_their_expiry() {
        assert_eq!(renewal_due_at(1000, 990), 1000);
        assert_eq!(renewal_due_at(1000, 1000), 1000);
    }

    fn assert_send<T: Send>(_: &T) {}

    #[test]
    fn storage_futures_are_send() {
        let url = ProviderUrl::parse("http://127.0.0.1:1").expect("valid");
        let drive = Client::new(url)
            .expect("builds")
            .drive(DriveId::new("d1").expect("valid"), Credential::new("x"));
        let storage = drive
            .storage(&StorageLocation {
                endpoint: "http://127.0.0.1:2".into(),
                bucket: "b".into(),
                prefix: "p/".into(),
                region: "r".into(),
            })
            .expect("valid endpoint");

        assert_send(&storage.put("k", Vec::new()));
        assert_send(&storage.get("k"));
        assert_send(&storage.get_range("k", 0..1));
        assert_send(&storage.head("k"));
        assert_send(&storage.list("k/", None));
        assert_send(&storage.delete("k"));
        assert_send(&storage.writer("k"));
        assert_send(&drive.events(None).next());
        assert_send(&drive.post_entries(&[]));
    }
}
