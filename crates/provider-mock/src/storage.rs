//! The storage API, served by `s3s-fs` with SigV4 checked against the
//! storage keys the sync API issued.

use std::sync::Arc;

use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as ConnBuilder;
use s3s::access::{S3Access, S3AccessContext};
use s3s::auth::{S3Auth, SecretKey};
use s3s::path::S3Path;
use s3s::{S3Result, s3_error};
use slashfs_api::{Role, Timestamp};
use tokio::net::TcpListener;

use crate::state::Shared;
use crate::{BUCKET, serve_to_end};

pub(crate) fn spawn_storage(listener: TcpListener, root: &std::path::Path, shared: Arc<Shared>) {
    let fs = s3s_fs::FileSystem::new(root).unwrap();
    let mut builder = s3s::service::S3ServiceBuilder::new(fs);
    builder.set_auth(MockAuth(Arc::clone(&shared)));
    builder.set_access(MockAccess(shared));
    let service = builder.build();
    tokio::spawn(async move {
        let server = ConnBuilder::new(TokioExecutor::new());
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                continue;
            };
            let conn = server
                .serve_connection(TokioIo::new(socket), service.clone())
                .into_owned();
            tokio::spawn(serve_to_end(conn));
        }
    });
}

struct MockAuth(Arc<Shared>);

#[async_trait::async_trait]
impl S3Auth for MockAuth {
    async fn get_secret_key(&self, access_key: &str) -> S3Result<SecretKey> {
        let mut state = self.0.lock();
        state.keys_used.push(access_key.to_owned());
        let Some(key) = state.keys.get(access_key) else {
            return Err(s3_error!(InvalidAccessKeyId));
        };
        if key.expires_at <= Timestamp::now() {
            return Err(s3_error!(ExpiredToken));
        }
        Ok(SecretKey::from(key.secret.clone()))
    }
}

struct MockAccess(Arc<Shared>);

#[async_trait::async_trait]
impl S3Access for MockAccess {
    async fn check(&self, cx: &mut S3AccessContext<'_>) -> S3Result<()> {
        let Some(credentials) = cx.credentials() else {
            return Err(s3_error!(AccessDenied));
        };
        let state = self.0.lock();
        let Some(key) = state.keys.get(&credentials.access_key).cloned() else {
            return Err(s3_error!(AccessDenied));
        };
        let member_ok = state.drives.get(&key.drive).is_some_and(|d| {
            d.members
                .get(&key.member)
                .is_some_and(|m| !m.revoked && m.member.role == key.role)
        });
        if !member_ok {
            return Err(s3_error!(AccessDenied));
        }
        let prefix = format!("drives/{}/", key.drive);
        match cx.s3_path() {
            S3Path::Object {
                bucket,
                key: object,
            } => {
                if &**bucket != BUCKET || !object.starts_with(&prefix) {
                    return Err(s3_error!(AccessDenied));
                }
            }
            S3Path::Bucket { bucket } => {
                let listing_prefix = cx
                    .uri()
                    .query()
                    .and_then(|q| {
                        url::form_urlencoded::parse(q.as_bytes())
                            .find(|(k, _)| k == "prefix")
                            .map(|(_, v)| v.into_owned())
                    })
                    .unwrap_or_default();
                if &**bucket != BUCKET || !listing_prefix.starts_with(&prefix) {
                    return Err(s3_error!(AccessDenied));
                }
            }
            S3Path::Root => return Err(s3_error!(AccessDenied)),
        }
        let needed = match cx.s3_op().name() {
            "GetObject" | "HeadObject" | "ListObjectsV2" => Role::Viewer,
            "PutObject"
            | "CreateMultipartUpload"
            | "UploadPart"
            | "CompleteMultipartUpload"
            | "AbortMultipartUpload" => Role::Editor,
            "DeleteObject" => Role::Owner,
            _ => return Err(s3_error!(AccessDenied)),
        };
        let allowed = match needed {
            Role::Viewer => true,
            Role::Editor => key.role.can_write(),
            Role::Owner => key.role.is_owner(),
        };
        if allowed {
            Ok(())
        } else {
            Err(s3_error!(AccessDenied))
        }
    }
}
