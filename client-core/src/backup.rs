//! Portable workbench transfers. Retry only a named operation or a known
//! byte range. A different backend session must never inherit an old upload.
use crate::{api::Refusal, i18n::t, Api, Reply};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
    thread,
    time::Duration,
};
use uuid::Uuid;

#[path = "../../shared/backup_transfer.rs"]
mod wire;
pub use wire::valid_passphrase;
use wire::{CHUNK, MAX_SIZE};

fn interrupted() -> String {
    t("备份传输已中断，请重试。", &[])
}

/// Why a file on this computer was not written, for the person who saved it.
pub fn not_saved(error: std::io::Error) -> String {
    eprintln!("File not saved: {:?}", error.kind());
    if error.kind() == std::io::ErrorKind::StorageFull {
        t("磁盘空间不足，没有保存。", &[])
    } else {
        t("保存文件没有完成，请重试。", &[])
    }
}

struct Transfer<'a> {
    api: &'a Api,
    id: String,
    path: String,
    active: &'a dyn Fn() -> bool,
}

impl<'a> Transfer<'a> {
    fn new(api: &'a Api, active: &'a dyn Fn() -> bool) -> Self {
        let id = Uuid::new_v4().to_string();
        Self {
            api,
            path: format!("/backups/transfers/{id}"),
            id,
            active,
        }
    }

    fn current(&self) -> bool {
        self.api.is_current() && (self.active)()
    }

    fn retry<T>(&self, mut operation: impl FnMut() -> Result<T, Refusal>) -> Result<T, String> {
        let mut delays = [250, 500, 1000, 2000, 5000, 10000].into_iter();
        loop {
            if !self.current() {
                return Err(interrupted());
            }
            match operation() {
                Ok(value) if self.current() => return Ok(value),
                Ok(_) => return Err(interrupted()),
                Err(e) if matches!(e.status, 0 | 408 | 502 | 503 | 504) && self.current() => {
                    let Some(ms) = delays.next() else {
                        return Err(e.said);
                    };
                    thread::sleep(Duration::from_millis(ms));
                }
                Err(e) if e.status == 405 => {
                    return Err(crate::i18n::t_server(
                        "服务器版本较旧，请先升级服务器后再连接",
                    ));
                }
                Err(e) => return Err(e.said),
            }
        }
    }

    fn status(&self, mut value: Value, target: &str) -> Reply {
        loop {
            if value["id"] != self.id {
                return Err(interrupted());
            }
            match value["state"].as_str() {
                Some(state) if state == target => return Ok(value),
                Some("packing" | "restoring") => {
                    thread::sleep(Duration::from_millis(400));
                    value = self.retry(|| self.api.get_coded(&self.path))?;
                }
                _ => return Err(interrupted()),
            }
        }
    }
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        if self.current() {
            let _ = self.api.delete_slow(&self.path, None, 5);
        }
    }
}

impl Api {
    /// The caller publishes its temporary file only after this digest matches.
    pub fn download_backup(
        &self,
        route: &str,
        passphrase: String,
        include_secrets: bool,
        output: &mut impl Write,
        current: impl Fn() -> bool,
    ) -> Result<(), String> {
        let transfer = Transfer::new(self, &current);
        let body =
            json!({"id": transfer.id, "passphrase":passphrase, "include_secrets":include_secrets});
        let start = transfer.retry(|| self.post_slow_coded(route, body.clone(), 30))?;
        drop(body);
        let info = transfer.status(start, "download")?;
        let size = info["size"]
            .as_u64()
            .filter(|s| (1..=MAX_SIZE).contains(s))
            .ok_or_else(interrupted)?;
        let mut hash = Sha256::new();
        let mut offset = 0;
        while offset < size {
            let n = (size - offset).min(CHUNK as u64) as usize;
            let path = format!("{}/chunks/{offset}", transfer.path);
            let chunk = transfer.retry(|| {
                let bytes = self.bytes_limited_slow(&path, n, 120)?;
                if bytes.len() != n {
                    return Err(interrupted().into());
                }
                Ok(bytes)
            })?;
            output.write_all(&chunk).map_err(not_saved)?;
            hash.update(&chunk);
            offset += n as u64;
        }
        if info["sha256"] != format!("{:x}", hash.finalize()) {
            return Err(interrupted());
        }
        Ok(())
    }

    /// The last acknowledged offset is the resume point, even when a response
    /// was lost after the server already flushed a chunk.
    pub fn restore_backup(&self, source: &Path, passphrase: Option<String>) -> Reply {
        let unreadable = || t("无法读取所选备份文件。", &[]);
        let mut file = File::open(source).map_err(|_| unreadable())?;
        let metadata = file.metadata().map_err(|_| unreadable())?;
        let size = metadata.len();
        if !metadata.is_file() || size == 0 {
            return Err(unreadable());
        }
        if size > MAX_SIZE {
            return Err(t("备份文件太大或磁盘空间不足。", &[]));
        }
        let transfer = Transfer::new(self, &|| true);
        let begin = json!({"id":transfer.id, "size":size});
        let start =
            transfer.retry(|| self.post_slow_coded("/backups/transfers", begin.clone(), 30))?;
        let info = transfer.status(start, "upload")?;
        if info["size"] != size || info["offset"] != 0 {
            return Err(interrupted());
        }
        let mut offset = 0;
        let mut hash = Sha256::new();
        while offset < size {
            let n = (size - offset).min(CHUNK as u64) as usize;
            let mut chunk = vec![0; n];
            file.read_exact(&mut chunk).map_err(|_| unreadable())?;
            let path = format!("{}/chunks/{offset}", transfer.path);
            let ack = transfer.retry(|| self.upload_coded(&path, chunk.clone()))?;
            if ack["id"] != transfer.id || ack["offset"] != offset + n as u64 {
                return Err(interrupted());
            }
            hash.update(&chunk);
            offset += n as u64;
        }
        if file.read(&mut [0]).map_err(|_| unreadable())? != 0 {
            return Err(unreadable());
        }
        let path = format!("{}/restore", transfer.path);
        let request = json!({"passphrase":passphrase, "sha256":format!("{:x}",hash.finalize())});
        let reply = transfer.retry(|| self.post_slow_coded(&path, request.clone(), 30))?;
        drop(request);
        transfer.status(reply, "restored")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{Failure, Raw, RawStream, TransportBackend};
    use std::sync::{Arc, Mutex};

    #[test]
    fn only_a_full_disk_is_called_full() {
        use std::io::{Error, ErrorKind};
        let full = not_saved(ErrorKind::StorageFull.into());
        let other = not_saved(Error::other("private detail"));
        assert_ne!(full, other);
        assert!(!other.contains("private detail"));
    }

    #[derive(Default)]
    struct State {
        id: String,
        received: u64,
        uploaded: u64,
        lost_download: bool,
        lost_upload: bool,
        closed: usize,
        restored: bool,
    }

    #[derive(Default)]
    struct InterruptedTransfer {
        legacy: bool,
        state: Mutex<State>,
        size: u64,
        digest: String,
    }

    impl TransportBackend for InterruptedTransfer {
        fn exchange(
            &self,
            method: &str,
            path: &str,
            _: &[(&str, &str)],
            body: Option<(&str, Vec<u8>)>,
            _: Duration,
            limit: Option<usize>,
            _: bool,
        ) -> Result<Raw, Failure> {
            let mut s = self.state.lock().unwrap();
            assert!(!path.contains("test password"));
            if self.legacy {
                assert!(method == "POST" || method == "DELETE");
                return Ok(Raw {
                    status: 405,
                    headers: vec![],
                    body: vec![],
                });
            }
            let response = |body| {
                Ok(Raw {
                    status: 200,
                    headers: vec![],
                    body,
                })
            };
            let value = |v: Value| response(serde_json::to_vec(&v).unwrap());
            let bytes = body.map(|b| b.1).unwrap_or_default();
            assert!(bytes.len() <= CHUNK);
            if path == "/api/backups/transfers" || path.ends_with("/archive") {
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                s.id = body["id"].as_str().unwrap().to_owned();
                if path.ends_with("/archive") {
                    assert_eq!(body["passphrase"], "test password");
                    return value(
                        json!({"id":s.id,"state":"download","size":self.size,"sha256":self.digest}),
                    );
                }
                assert_eq!(body["size"], self.size);
                return value(json!({"id":s.id,"state":"upload","size":self.size,"offset":0}));
            }
            assert!(path.starts_with(&format!("/api/backups/transfers/{}", s.id)));
            if method == "DELETE" {
                s.closed += 1;
                return value(json!({"closed":true}));
            }
            if path.ends_with("/restore") {
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(body["sha256"], self.digest);
                assert_eq!(s.uploaded, self.size);
                s.restored = true;
                return value(json!({"id":s.id,"state":"restored","restored":true}));
            }
            let offset: u64 = path.rsplit('/').next().unwrap().parse().unwrap();
            let count = (self.size - offset).min(CHUNK as u64);
            if method == "GET" {
                assert_eq!(offset, s.received);
                assert_eq!(limit, Some(count as usize));
                if offset == CHUNK as u64 && !s.lost_download {
                    s.lost_download = true;
                    return Err(Failure::Connect);
                }
                s.received += count;
                return response(vec![0; count as usize]);
            }
            assert_eq!(bytes.len() as u64, count);
            if offset == CHUNK as u64 && !s.lost_upload {
                s.uploaded += count;
                s.lost_upload = true;
                return Err(Failure::Timeout);
            }
            if offset < s.uploaded {
                assert_eq!(offset, CHUNK as u64);
                assert_eq!(s.uploaded, offset + count);
            } else {
                assert_eq!(s.uploaded, offset);
                s.uploaded += count;
            }
            value(json!({"id":s.id,"offset":s.uploaded,"state":"upload"}))
        }

        fn stream_exchange(
            &self,
            _: &str,
            _: &[(&str, &str)],
            _: (&str, Vec<u8>),
            _: Duration,
        ) -> Result<RawStream, Failure> {
            unreachable!()
        }
    }

    #[test]
    fn encrypted_transfers_prompt_to_update_legacy_servers_without_falling_back_to_plaintext() {
        let backend = Arc::new(InterruptedTransfer {
            legacy: true,
            ..Default::default()
        });
        let mut api = Api::new(0, Arc::new(crate::Server::with_transport(backend)), Some(0));
        api.csrf = "test".into();
        let _language = crate::i18n::lock_test_language();
        let message = crate::i18n::t_server("服务器版本较旧，请先升级服务器后再连接");
        let mut out = Vec::new();
        assert_eq!(
            api.download_backup(
                "/backups/fixture/archive",
                "test password".into(),
                false,
                &mut out,
                || true
            ),
            Err(message.clone())
        );
        assert!(out.is_empty());
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(1).unwrap();
        assert_eq!(api.restore_backup(file.path(), None), Err(message));
    }

    #[test]
    fn backup_resumes_at_the_missing_chunk_past_all_single_message_limits() {
        // A sparse file avoids keeping a half-gigabyte fixture in memory.
        let file = tempfile::NamedTempFile::new().unwrap();
        let size = 512 * 1024 * 1024 + 37;
        file.as_file().set_len(size).unwrap();
        let mut hash = Sha256::new();
        let block = vec![0; CHUNK];
        for _ in 0..size / CHUNK as u64 {
            hash.update(&block);
        }
        hash.update(&block[..37]);
        let backend = Arc::new(InterruptedTransfer {
            size,
            digest: format!("{:x}", hash.finalize()),
            ..Default::default()
        });
        let mut api = Api::new(
            0,
            Arc::new(crate::Server::with_transport(backend.clone())),
            Some(0),
        );
        api.csrf = "test".into();
        api.download_backup(
            "/backups/fixture/archive",
            "test password".into(),
            false,
            &mut std::io::sink(),
            || true,
        )
        .unwrap();
        assert_eq!(
            api.restore_backup(file.path(), Some("test password".into()))
                .unwrap()["restored"],
            true
        );
        let state = backend.state.lock().unwrap();
        assert!(state.lost_upload && state.lost_download && state.restored);
        assert_eq!(state.closed, 2);
        assert_eq!(state.received, size);
    }
}
