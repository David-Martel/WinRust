//! Non-blocking SMB reachability preflight and cloud-placeholder attribute guards.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
};

pub(crate) const SMB_PREFLIGHT_MS: u64 = 400;

/// True when a file carries attributes indicating reads may stall or trigger cloud hydration.
pub(crate) fn is_cloud_placeholder(attrs: u32) -> bool {
    attrs & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}

/// Bounded TCP preflight so offline SMB/SFTP hosts fail fast instead of stalling WNet/UI workers.
pub(crate) fn probe_tcp_reachable(host: &str, port: u16, timeout_ms: u64) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.is_empty() { return false; }
    let timeout = Duration::from_millis(timeout_ms.max(50));
    let Ok(addrs) = (trimmed, port).to_socket_addrs() else { return false; };
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn cloud_placeholder_flags_match_offline_and_recall_bits() {
        assert!(!is_cloud_placeholder(0));
        assert!(!is_cloud_placeholder(0x20)); // ARCHIVE
        assert!(is_cloud_placeholder(FILE_ATTRIBUTE_OFFLINE));
        assert!(is_cloud_placeholder(FILE_ATTRIBUTE_RECALL_ON_OPEN));
        assert!(is_cloud_placeholder(FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS));
    }

    #[test]
    fn tcp_preflight_positive_and_negative_controls() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(probe_tcp_reachable("127.0.0.1", port, 500));
        drop(listener);
        assert!(!probe_tcp_reachable("127.0.0.1", port, 250));
        assert!(!probe_tcp_reachable("", 445, 100));
    }
}