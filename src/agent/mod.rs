//! The `rocketeers:agent` daemon: it takes frames from app processes on a socket, spools their records
//! and uploads them in batches to the Rocketeers ingest API.

pub mod backoff;
pub mod batch;
pub mod log;
pub mod server;
pub mod spool;
pub mod transport;
pub mod uploader;
