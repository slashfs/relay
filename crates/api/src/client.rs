//! The sync API client.

use std::time::Duration;

use reqwest::header::{self, HeaderMap};
use reqwest::{Method, RequestBuilder, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::cbor;
use crate::discovery::{DISCOVERY_PATH, Discovery};
use crate::drive::{
    CreateDriveRequest, CreateMemberRequest, CreatedMember, DriveList, DriveRecord, Member,
    SessionKeys, SessionRequest, StorageLocation, UpdateMemberRequest,
};
use crate::entry::{EntryPage, EntryQuery, NewEntry, PostEntriesResponse};
use crate::error::{ApiError, Error, ErrorBody};
use crate::events::EventStream;
use crate::ids::{Credential, DriveId, MemberId, Seq};
use crate::storage::Storage;
use crate::url::ProviderUrl;

/// How long one sync API call may take, end to end. The push stream has no limit.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn transport(err: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Transport(Box::new(err))
}

/// A client for one provider. Cheap to clone; clones share connections.
///
/// Start with [`Client::discover`], then use [`Client::account`] for account
/// calls or [`Client::drive`] for one drive.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base: ProviderUrl,
}

impl Client {
    /// A client for the provider at `base`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Transport`] if the HTTP client can't be set up, for
    /// example when the system's TLS roots can't be loaded.
    pub fn new(base: ProviderUrl) -> Result<Self, Error> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("slashfs-api/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONNECT_TIMEOUT)
            .tls_version_min(reqwest::tls::Version::TLS_1_3)
            .build()
            .map_err(transport)?;
        Ok(Self { http, base })
    }

    /// The provider's base URL.
    #[must_use]
    pub fn base_url(&self) -> &ProviderUrl {
        &self.base
    }

    /// Reads the discovery document and checks that the provider serves v1.
    ///
    /// # Errors
    ///
    /// - [`Error::Transport`] if the provider can't be reached;
    /// - [`Error::Api`] if it answers with an error status;
    /// - [`Error::Decode`] if the document isn't valid JSON of the right
    ///   shape, or advertises limits below the API's minimums;
    /// - [`Error::UnsupportedVersion`] if it doesn't list `v1`.
    pub async fn discover(&self) -> Result<Discovery, Error> {
        let request = self
            .http
            .get(self.base.join(DISCOVERY_PATH))
            .header(header::ACCEPT, "application/json")
            .timeout(CALL_TIMEOUT);
        let response = self.send(request).await?;
        let body = response.bytes().await.map_err(transport)?;
        let doc: Discovery = serde_json::from_slice(&body).map_err(|err| {
            Error::Decode(cbor::DecodeError::with_source(
                "invalid discovery document",
                err,
            ))
        })?;
        if !doc.supports_v1() {
            return Err(Error::UnsupportedVersion { offered: doc.api });
        }
        if !doc.limits.meets_minimums() {
            return Err(Error::Decode(cbor::DecodeError::new(
                "the discovery document advertises limits below the API's minimums",
            )));
        }
        Ok(doc)
    }

    /// Account calls (create and list drives) with an account credential.
    #[must_use]
    pub fn account(&self, credential: Credential) -> AccountClient {
        AccountClient {
            client: self.clone(),
            credential,
        }
    }

    /// Calls on one drive with any member credential, or an account credential.
    #[must_use]
    pub fn drive(&self, drive: DriveId, credential: Credential) -> DriveClient {
        DriveClient {
            client: self.clone(),
            credential,
            drive,
        }
    }

    fn request(&self, method: Method, path: &str, credential: &Credential) -> RequestBuilder {
        self.http
            .request(method, self.base.join(path))
            .bearer_auth(credential.expose())
            .header(header::ACCEPT, cbor::MEDIA_TYPE)
    }

    /// Sends `request` and turns error statuses into [`Error::Api`].
    async fn send(&self, request: RequestBuilder) -> Result<Response, Error> {
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(Error::Api(api_error(response).await))
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        credential: &Credential,
        body: Option<&(impl Serialize + Sync + ?Sized)>,
    ) -> Result<T, Error> {
        let response = self.call_raw(method, path, credential, body).await?;
        let bytes = response.bytes().await.map_err(transport)?;
        Ok(cbor::from_slice(&bytes)?)
    }

    async fn call_raw(
        &self,
        method: Method,
        path: &str,
        credential: &Credential,
        body: Option<&(impl Serialize + Sync + ?Sized)>,
    ) -> Result<Response, Error> {
        let mut request = self.request(method, path, credential).timeout(CALL_TIMEOUT);
        if let Some(body) = body {
            let bytes = cbor::to_vec(body)?;
            request = request
                .header(header::CONTENT_TYPE, cbor::MEDIA_TYPE)
                .body(bytes);
        }
        self.send(request).await
    }
}

/// Builds an [`ApiError`] from an error response, tolerating bodies that
/// aren't CBOR error bodies.
async fn api_error(response: Response) -> ApiError {
    let status = response.status();
    let retry_after = retry_after(response.headers());
    let parsed = match response.bytes().await {
        Ok(bytes) => cbor::from_slice::<ErrorBody>(&bytes)
            .inspect_err(|err| tracing::debug!(%status, error = %err, "error body isn't CBOR"))
            .ok(),
        Err(err) => {
            tracing::debug!(%status, error = %err, "cannot read error body");
            None
        }
    };
    let (code, message) = parsed.map(|body| (body.code, body.message)).unzip();
    ApiError {
        status: status.as_u16(),
        code,
        message,
        retry_after,
    }
}

/// `Retry-After` in seconds. The API only sends seconds, so the HTTP-date
/// form, which some proxies send, is ignored.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?;
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

const NO_BODY: Option<&()> = None;

/// Account calls: create and list drives.
#[derive(Debug, Clone)]
pub struct AccountClient {
    client: Client,
    credential: Credential,
}

impl AccountClient {
    /// Creates a drive and its first member, the account's owner member.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] with `unauthenticated` for a bad credential, or any
    /// [`Error`] from transport or decoding.
    pub async fn create_drive(&self) -> Result<DriveRecord, Error> {
        self.client
            .call(
                Method::POST,
                "v1/drives",
                &self.credential,
                Some(&CreateDriveRequest {}),
            )
            .await
    }

    /// Lists the account's drives, in creation order.
    ///
    /// # Errors
    ///
    /// As for [`Self::create_drive`].
    pub async fn list_drives(&self) -> Result<Vec<DriveRecord>, Error> {
        let list: DriveList = self
            .client
            .call(Method::GET, "v1/drives", &self.credential, NO_BODY)
            .await?;
        Ok(list.drives)
    }

    /// Calls on one of the account's drives, with the account credential.
    #[must_use]
    pub fn drive(&self, drive: DriveId) -> DriveClient {
        self.client.drive(drive, self.credential.clone())
    }
}

/// Calls on one drive with one credential.
#[derive(Debug, Clone)]
pub struct DriveClient {
    client: Client,
    credential: Credential,
    drive: DriveId,
}

impl DriveClient {
    /// The drive's ID.
    #[must_use]
    pub fn id(&self) -> &DriveId {
        &self.drive
    }

    fn path(&self, rest: &str) -> String {
        if rest.is_empty() {
            format!("v1/drives/{}", self.drive)
        } else {
            format!("v1/drives/{}/{rest}", self.drive)
        }
    }

    /// Reads the drive record, including the caller's own membership.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] with `not_found` if the credential can't see the drive,
    /// a `401` code if it doesn't work, or any [`Error`] from transport or
    /// decoding.
    pub async fn get(&self) -> Result<DriveRecord, Error> {
        self.client
            .call(Method::GET, &self.path(""), &self.credential, NO_BODY)
            .await
    }

    /// Deletes the drive and everything in it. Owners only.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] with `forbidden` for non-owners, or as for [`Self::get`].
    pub async fn delete(&self) -> Result<(), Error> {
        self.client
            .call_raw(Method::DELETE, &self.path(""), &self.credential, NO_BODY)
            .await
            .map(drop)
    }

    /// Adds a member and returns its one-time credential. Owners only.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] with `forbidden` for non-owners, `bad_request` for an
    /// expiry in the past, or as for [`Self::get`].
    pub async fn create_member(
        &self,
        request: &CreateMemberRequest,
    ) -> Result<CreatedMember, Error> {
        self.client
            .call(
                Method::POST,
                &self.path("members"),
                &self.credential,
                Some(request),
            )
            .await
    }

    /// Changes a member's role or expiry. Owners only.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] with `forbidden` for non-owners, `not_found` for an
    /// unknown member, `conflict` when demoting the last owner, or as for
    /// [`Self::get`].
    pub async fn update_member(
        &self,
        member: &MemberId,
        request: &UpdateMemberRequest,
    ) -> Result<Member, Error> {
        let path = self.path(&format!("members/{member}"));
        self.client
            .call(Method::PATCH, &path, &self.credential, Some(request))
            .await
    }

    /// Revokes a member at once on both parts of the API. Owners only.
    ///
    /// # Errors
    ///
    /// As for [`Self::update_member`].
    pub async fn revoke_member(&self, member: &MemberId) -> Result<(), Error> {
        let path = self.path(&format!("members/{member}"));
        self.client
            .call_raw(Method::DELETE, &path, &self.credential, NO_BODY)
            .await
            .map(drop)
    }

    /// Trades the credential for short-lived storage keys.
    ///
    /// [`Self::storage`] calls this itself whenever the keys need renewing.
    ///
    /// # Errors
    ///
    /// As for [`Self::get`].
    pub async fn session(&self) -> Result<SessionKeys, Error> {
        self.client
            .call(
                Method::POST,
                &self.path("session"),
                &self.credential,
                Some(&SessionRequest {}),
            )
            .await
    }

    /// Posts a batch of entries, all or nothing, and returns their sequence
    /// numbers in order.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] with `forbidden` if the caller's role can't post one of
    /// the kinds, `too_large` over the provider's limits, or as for
    /// [`Self::get`].
    pub async fn post_entries(&self, entries: &[NewEntry]) -> Result<Vec<Seq>, Error> {
        /// [`crate::entry::PostEntriesRequest`] without copying the bodies.
        #[derive(Serialize)]
        struct Borrowed<'a> {
            entries: &'a [NewEntry],
        }
        let response: PostEntriesResponse = self
            .client
            .call(
                Method::POST,
                &self.path("entries"),
                &self.credential,
                Some(&Borrowed { entries }),
            )
            .await?;
        Ok(response.seqs)
    }

    /// Reads one page of entries. Follow [`EntryPage::next`] until it is
    /// `None` to read every matching entry.
    ///
    /// # Errors
    ///
    /// As for [`Self::get`].
    pub async fn entries(&self, query: &EntryQuery) -> Result<EntryPage, Error> {
        let path = format!("{}?{}", self.path("entries"), query.to_query_string());
        self.client
            .call(Method::GET, &path, &self.credential, NO_BODY)
            .await
    }

    /// Deletes one entry. Owners only.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] with `not_found` if there is no such entry, or as for
    /// [`Self::delete`].
    pub async fn delete_entry(&self, seq: Seq) -> Result<(), Error> {
        let path = self.path(&format!("entries/{seq}"));
        self.client
            .call_raw(Method::DELETE, &path, &self.credential, NO_BODY)
            .await
            .map(drop)
    }

    /// Follows the push stream, starting after `after`.
    ///
    /// The stream first replays every entry after `after` (from the first
    /// entry for `None`), then delivers new ones. It reconnects by itself and
    /// resumes where it stopped. After catching up with [`Self::entries`],
    /// pass the last sequence number seen.
    #[must_use]
    pub fn events(&self, after: Option<Seq>) -> EventStream {
        EventStream::new(self.clone(), after)
    }

    /// Storage API access at `location`, normally the drive record's `storage`.
    ///
    /// No request is made until the first operation, which starts a storage
    /// session; keys are renewed before they expire.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidUrl`] if the endpoint isn't `https://` (or plain HTTP
    /// on loopback), or [`Error::Storage`] if the S3 client can't be set up.
    pub fn storage(&self, location: &StorageLocation) -> Result<Storage, Error> {
        Storage::new(self, location)
    }

    /// The HTTP client, shared with storage access.
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.client.http
    }

    /// Opens the push stream, resuming after `last_event_id` (0 for the start).
    pub(crate) async fn open_events(&self, last_event_id: u64) -> Result<Response, Error> {
        let request = self
            .client
            .request(Method::GET, &self.path("events"), &self.credential)
            .header(header::ACCEPT, crate::sse::MEDIA_TYPE)
            .header("Last-Event-ID", last_event_id.to_string());
        self.client.send(request).await
    }
}
