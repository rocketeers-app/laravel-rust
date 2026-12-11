//! Where app processes find the agent (`Rocketeers\Laravel\Ingest\AgentEndpoint`). By default a unix
//! socket next to the framework cache: every server of an environment uses the same path without a
//! port to allocate, and the socket's file permissions decide who may write to it. `ROCKETEERS_INGEST_URI`
//! points elsewhere, for a separate container (tcp) or a storage path too long for a socket address.

use std::path::{Path, PathBuf};

pub const SOCKET: &str = "rocketeers.sock";

/// Socket addresses top out at 104 bytes on macOS and 108 on Linux; stay clear of both.
pub const MAX_PATH_BYTES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    uri: String,
}

impl Endpoint {
    /// `unix:///abs/path.sock`, `tcp://host:port`, or a bare `host:port` for tcp.
    pub fn new(uri: &str) -> Self {
        Self {
            uri: normalize(uri.trim()),
        }
    }

    /// The configured URI, or the default socket inside `framework_path`: canonicalized, so every
    /// release finds the same socket in shared storage, and absolute while the directory is missing.
    pub fn from_config(configured: Option<&str>, framework_path: &Path) -> Self {
        if let Some(uri) = configured.map(str::trim).filter(|uri| !uri.is_empty()) {
            return Self::new(uri);
        }

        let directory = std::fs::canonicalize(framework_path)
            .or_else(|_| std::path::absolute(framework_path))
            .unwrap_or_else(|_| framework_path.to_path_buf());

        Self {
            uri: format!("unix://{}/{SOCKET}", directory.display()),
        }
    }

    pub fn uri(&self) -> &str {
        &self.uri
    }

    pub fn is_unix(&self) -> bool {
        self.uri.starts_with("unix://")
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.uri.strip_prefix("unix://").map(PathBuf::from)
    }

    /// `host:port` of a tcp endpoint.
    pub fn address(&self) -> Option<&str> {
        self.uri.strip_prefix("tcp://")
    }

    pub fn too_long(&self) -> bool {
        self.uri
            .strip_prefix("unix://")
            .is_some_and(|path| path.len() > MAX_PATH_BYTES)
    }

    /// A unix socket is there when its file is; a tcp agent can only be found out by connecting.
    pub fn present(&self) -> bool {
        match self.path() {
            Some(path) => !self.too_long() && path.exists(),
            None => true,
        }
    }
}

fn normalize(uri: &str) -> String {
    if uri.contains("://") {
        uri.to_owned()
    } else if uri.starts_with('/') {
        format!("unix://{uri}")
    } else {
        format!("tcp://{uri}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_bare_paths_and_addresses() {
        assert_eq!(Endpoint::new("/tmp/a.sock").uri(), "unix:///tmp/a.sock");
        assert_eq!(Endpoint::new("agent:7171").uri(), "tcp://agent:7171");
        assert_eq!(Endpoint::new(" tcp://10.0.0.1:7171 ").address(), Some("10.0.0.1:7171"));
    }

    #[test]
    fn defaults_to_a_socket_in_the_framework_directory() {
        let endpoint = Endpoint::from_config(Some("  "), Path::new("/definitely/missing"));

        assert_eq!(endpoint.uri(), "unix:///definitely/missing/rocketeers.sock");
        assert!(!endpoint.present());
    }

    #[test]
    fn refuses_socket_paths_longer_than_an_address_holds() {
        let endpoint = Endpoint::new(&format!("/{}.sock", "a".repeat(120)));

        assert!(endpoint.too_long());
        assert!(!endpoint.present());
        assert!(Endpoint::new("tcp://host:1").present());
    }
}
