//! One transfer belongs to one running workbench. Only encrypted output and
//! uploaded bytes are spooled. No passphrase is retained in the transfer table.
use super::*;
use crate::{ApiError, ApiResult, App};
use age::secrecy::SecretString;
use axum::{
    body::Bytes,
    extract::{Path as Param, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Seek, SeekFrom, Write};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use uuid::Uuid;

#[path = "../../../shared/backup_transfer.rs"]
mod wire;
use wire::valid_passphrase;
pub(crate) use wire::CHUNK;
pub(super) use wire::MAX_SIZE;

// Bound both new archives and untrusted age headers to 128 MiB of scrypt memory.
const LOG_N: u8 = 17;
const IDLE: Duration = Duration::from_secs(15 * 60);

fn storage_error(error: io::Error) -> ApiError {
    if error.kind() == io::ErrorKind::FileTooLarge {
        return crate::bad("备份文件太大或磁盘空间不足。");
    }
    ApiError(
        StatusCode::INTERNAL_SERVER_ERROR,
        "备份文件读写失败，请检查可用空间。".into(),
    )
}

fn invalid() -> ApiError {
    crate::bad("备份密码错误或文件已损坏。")
}

fn conflict() -> ApiError {
    ApiError(StatusCode::CONFLICT, "备份传输已中断，请重试。".into())
}

pub(super) struct Archive {
    file: fs::File,
    size: u64,
    hash: Sha256,
}

impl Write for Archive {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.size.saturating_add(bytes.len() as u64) > MAX_SIZE {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let n = self.file.write(bytes)?;
        self.hash.update(&bytes[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub(super) fn encrypt(
    target: &Path,
    passphrase: SecretString,
    include_secrets: bool,
) -> Result<Archive, ApiError> {
    let mut recipient = age::scrypt::Recipient::new(passphrase);
    recipient.set_work_factor(LOG_N);
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|_| crate::bad("导出备份失败"))?;
    let mut archive = Archive {
        file: tempfile::tempfile().map_err(storage_error)?,
        size: 0,
        hash: Sha256::new(),
    };
    let mut encrypted = encryptor.wrap_output(&mut archive).map_err(storage_error)?;
    write_tar_gz(target, &mut encrypted, include_secrets).map_err(storage_error)?;
    encrypted.finish().map_err(storage_error)?;
    Ok(archive)
}

pub(super) fn unpack(
    reader: impl io::BufRead,
    dest: &Path,
    passphrase: Option<SecretString>,
    limit: u64,
) -> Result<(), ApiError> {
    let Some(passphrase) = passphrase else {
        return extract_limited(reader, dest, limit);
    };
    let decryptor = age::Decryptor::new_buffered(reader).map_err(|_| invalid())?;
    if !decryptor.is_scrypt() {
        return Err(invalid());
    }
    let mut identity = age::scrypt::Identity::new(passphrase);
    identity.set_max_work_factor(LOG_N);
    let mut clear = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|_| invalid())?;
    extract_limited(&mut clear, dest, limit)?;
    // The gzip member can finish before the final authenticated age frame.
    // Check all remaining input before the restore can touch the live database.
    if io::copy(&mut clear, &mut io::sink()).map_err(|_| invalid())? != 0 {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Default)]
pub struct Transfers(tokio::sync::Mutex<HashMap<Uuid, Transfer>>);

struct Transfer {
    touched: Instant,
    phase: Phase,
}

enum Phase {
    Packing,
    Download {
        file: tokio::fs::File,
        size: u64,
        digest: String,
    },
    Upload {
        file: tokio::fs::File,
        size: u64,
        next: u64,
        hash: Sha256,
    },
    Restoring,
    Restored,
    Failed(ApiError),
}

impl Transfer {
    fn status(&mut self, id: Uuid) -> ApiResult {
        self.touched = Instant::now();
        let mut value = match &self.phase {
            Phase::Packing => json!({"state": "packing"}),
            Phase::Download { size, digest, .. } => {
                json!({"state":"download", "size":size, "sha256":digest})
            }
            Phase::Upload { size, next, .. } => {
                json!({"state":"upload", "size":size, "offset":next})
            }
            Phase::Restoring => json!({"state":"restoring"}),
            Phase::Restored => json!({"state":"restored", "restored":true}),
            Phase::Failed(error) => return Err(ApiError(error.0, error.1.clone())),
        };
        value["id"] = json!(id);
        Ok(Json(value))
    }
}

impl Transfers {
    async fn start(self: &Arc<Self>, id: Uuid, phase: Phase) -> Result<bool, ApiError> {
        let mut map = self.0.lock().await;
        if id.is_nil() {
            return Err(conflict());
        }
        if let Some(old) = map.get(&id) {
            return match (&phase, &old.phase) {
                (Phase::Packing, Phase::Packing | Phase::Download { .. }) => Ok(false),
                (Phase::Upload { size, .. }, Phase::Upload { size: old, .. }) if size == old => {
                    Ok(false)
                }
                _ => Err(conflict()),
            };
        }
        if map.len() >= 2 {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "已有备份正在传输，请稍后重试。".into(),
            ));
        }
        map.insert(
            id,
            Transfer {
                phase,
                touched: Instant::now(),
            },
        );
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut wait = IDLE;
            loop {
                tokio::time::sleep(wait).await;
                let Some(store) = weak.upgrade() else { break };
                let mut map = store.0.lock().await;
                let Some(item) = map.get(&id) else { break };
                // Never recycle a job ID while a worker can still publish to it.
                if matches!(item.phase, Phase::Packing | Phase::Restoring) {
                    wait = IDLE;
                    continue;
                }
                wait = IDLE.saturating_sub(item.touched.elapsed());
                if wait.is_zero() {
                    map.remove(&id);
                    break;
                }
            }
        });
        Ok(true)
    }

    async fn finish(&self, id: Uuid, result: Result<Phase, ApiError>) {
        if let Some(transfer) = self.0.lock().await.get_mut(&id) {
            transfer.touched = Instant::now();
            transfer.phase = result.unwrap_or_else(Phase::Failed);
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Export {
    id: Uuid,
    passphrase: String,
    #[serde(default)]
    include_secrets: bool,
}

pub(crate) async fn export(
    State(a): State<App>,
    Param(name): Param<String>,
    Json(request): Json<Export>,
) -> ApiResult {
    ensure_backup_allowed(&a)?;
    if !matches!(backup_kind(&name), Some("manual" | "daily")) {
        return Err(crate::bad("无效的备份名称"));
    }
    if !valid_passphrase(&request.passphrase) {
        return Err(crate::bad("备份密码至少需要 12 个字符。"));
    }
    let Export {
        id,
        passphrase,
        include_secrets,
    } = request;
    let passphrase = SecretString::from(passphrase);
    if a.backup_transfers.start(id, Phase::Packing).await? {
        let into = app_dir(&a);
        let store = a.backup_transfers.clone();
        tokio::spawn(async move {
            let packed = tokio::task::spawn_blocking(move || {
                pack_backup_in(&into, &name, passphrase, include_secrets)
            })
            .await
            .unwrap_or_else(|_| Err(conflict()));
            store
                .finish(
                    id,
                    packed.map(|archive| Phase::Download {
                        file: tokio::fs::File::from_std(archive.file),
                        size: archive.size,
                        digest: format!("{:x}", archive.hash.finalize()),
                    }),
                )
                .await;
        });
    }
    status(State(a), Param(id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Upload {
    id: Uuid,
    size: u64,
}

pub(crate) async fn upload(
    State(a): State<App>,
    Json(Upload { id, size }): Json<Upload>,
) -> ApiResult {
    ensure_backup_allowed(&a)?;
    a.require_admission()?;
    if size == 0 || size > MAX_SIZE || check_free_space(&std::env::temp_dir(), size).is_err() {
        return Err(crate::bad("备份文件太大或磁盘空间不足。"));
    }
    let file = tokio::fs::File::from_std(tempfile::tempfile().map_err(storage_error)?);
    a.backup_transfers
        .start(
            id,
            Phase::Upload {
                file,
                size,
                next: 0,
                hash: Sha256::new(),
            },
        )
        .await?;
    status(State(a), Param(id)).await
}

pub(crate) async fn status(State(a): State<App>, Param(id): Param<Uuid>) -> ApiResult {
    ensure_backup_allowed(&a)?;
    a.backup_transfers
        .0
        .lock()
        .await
        .get_mut(&id)
        .ok_or_else(conflict)?
        .status(id)
}

pub(crate) async fn download(
    State(a): State<App>,
    Param((id, offset)): Param<(Uuid, u64)>,
) -> Result<Response, ApiError> {
    ensure_backup_allowed(&a)?;
    let mut map = a.backup_transfers.0.lock().await;
    let item = map.get_mut(&id).ok_or_else(conflict)?;
    let Phase::Download { file, size, .. } = &mut item.phase else {
        return Err(conflict());
    };
    if offset >= *size || !offset.is_multiple_of(CHUNK as u64) {
        return Err(conflict());
    }
    item.touched = Instant::now();
    let mut buf = vec![0; (*size - offset).min(CHUNK as u64) as usize];
    file.seek(SeekFrom::Start(offset))
        .await
        .map_err(storage_error)?;
    file.read_exact(&mut buf).await.map_err(storage_error)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], buf).into_response())
}

pub(crate) async fn append(
    State(a): State<App>,
    Param((id, offset)): Param<(Uuid, u64)>,
    body: Bytes,
) -> ApiResult {
    ensure_backup_allowed(&a)?;
    a.require_admission()?;
    let mut map = a.backup_transfers.0.lock().await;
    let item = map.get_mut(&id).ok_or_else(conflict)?;
    let Phase::Upload {
        file,
        size,
        next,
        hash,
    } = &mut item.phase
    else {
        return Err(conflict());
    };
    if offset > *next
        || offset >= *size
        || !offset.is_multiple_of(CHUNK as u64)
        || body.len() as u64 != (*size - offset).min(CHUNK as u64)
    {
        return Err(conflict());
    }
    file.seek(SeekFrom::Start(offset))
        .await
        .map_err(storage_error)?;
    if offset == *next {
        file.write_all(&body).await.map_err(storage_error)?;
        file.flush().await.map_err(storage_error)?;
        hash.update(&body);
        *next += body.len() as u64;
    } else {
        // A lost acknowledgement can repeat a chunk, never replace an earlier one.
        let mut existing = vec![0; body.len()];
        file.read_exact(&mut existing)
            .await
            .map_err(storage_error)?;
        if body.as_ref() != existing.as_slice() {
            return Err(conflict());
        }
    }
    item.status(id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Restore {
    sha256: String,
    passphrase: Option<String>,
}

pub(crate) async fn restore(
    State(a): State<App>,
    Param(id): Param<Uuid>,
    Json(request): Json<Restore>,
) -> ApiResult {
    ensure_backup_allowed(&a)?;
    a.require_admission()?;
    let mut map = a.backup_transfers.0.lock().await;
    let item = map.get_mut(&id).ok_or_else(conflict)?;
    match &item.phase {
        Phase::Restored | Phase::Restoring | Phase::Failed(_) => return item.status(id),
        Phase::Upload {
            size, next, hash, ..
        } if size == next && format!("{:x}", hash.clone().finalize()) == request.sha256 => {}
        _ => return Err(conflict()),
    }
    let passphrase = request.passphrase.map(SecretString::from);
    let Phase::Upload { file, .. } = std::mem::replace(&mut item.phase, Phase::Restoring) else {
        unreachable!()
    };
    let reply = item.status(id);
    drop(map);
    // The client polls the same operation after a lost response. It must not
    // apply the restore twice or depend on a single long-lived HTTP request.
    tokio::spawn(async move {
        let mut file = file.into_std().await;
        let result = match file.rewind() {
            Ok(()) => restore_upload(a.clone(), file, passphrase, MAX_SIZE)
                .await
                .map(|_| Phase::Restored),
            Err(e) => Err(storage_error(e)),
        };
        a.backup_transfers.finish(id, result).await;
    });
    reply
}

pub(crate) async fn close(State(a): State<App>, Param(id): Param<Uuid>) -> ApiResult {
    ensure_backup_allowed(&a)?;
    let mut map = a.backup_transfers.0.lock().await;
    if matches!(
        map.get(&id).map(|t| &t.phase),
        Some(Phase::Packing | Phase::Restoring)
    ) {
        return Err(conflict());
    }
    map.remove(&id);
    Ok(Json(json!({"closed": true})))
}
