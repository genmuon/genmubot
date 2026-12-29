//! Pluggable in-process transport backend for [`crate::Server`] and [`crate::Api`].
//!
//! When a [`crate::Server`] is constructed via [`crate::Server::with_transport`], requests bypass
//! the owned loopback child process and route through this trait instead.
use std::{io::Read, time::Duration};

/// A reply as it came, from either transport.
pub struct Raw {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Raw {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A streaming reply from a transport backend before JSON error decoding.
pub enum RawStream {
    Stream {
        reader: Box<dyn Read + Send>,
        transport: Option<String>,
    },
    Error {
        status: u16,
        body: Vec<u8>,
    },
}

/// Why no reply came: the caller words it by whether a mutation may have landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Connect,
    Timeout,
    Other,
}

/// In-process transport backend powering [`crate::Server::with_transport`].
pub trait TransportBackend: Send + Sync + 'static {
    #[allow(clippy::too_many_arguments)]
    fn exchange(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, Vec<u8>)>,
        timeout: Duration,
        limit: Option<usize>,
        poll: bool,
    ) -> Result<Raw, Failure>;

    fn stream_exchange(
        &self,
        path: &str,
        headers: &[(&str, &str)],
        body: (&str, Vec<u8>),
        timeout: Duration,
    ) -> Result<RawStream, Failure>;

    fn maintenance_block(&self) -> Option<String> {
        None
    }

    fn clear_maintenance_block(&self) {}

    fn take_session_change(&self) -> bool {
        false
    }

    fn resume(&self) {}

    fn resume_pending(&self) -> bool {
        false
    }

    fn finish_resume(&self) -> bool {
        false
    }

    fn stop(&self) {}
}
