//! Wire limits for portable backups. Keep every binary request and response
//! small enough to pass through either a direct or a remote client transport.
pub const CHUNK: usize = 4 * 1024 * 1024;
pub const MAX_SIZE: u64 = 256 * 1024 * 1024 * 1024;

pub fn valid_passphrase(passphrase: &str) -> bool {
    passphrase.len() <= 1024 && passphrase.trim().chars().count() >= 12
}
