//! Rocketeers for Laravel for Rust: reports errors and records outgoing HTTP requests to Rocketeers,
//! through the local `rocketeers:agent` daemon when one runs. The Rust counterpart of the PHP package
//! `rocketeers-app/laravel`, speaking the same wire format and API contract.

pub mod agent;
pub mod commands;
pub mod config;
pub mod execution;
pub mod ingest;
pub mod provider;
pub mod report;
pub mod support;

pub use config::RocketeersConfig;
pub use ingest::layer::without_recording;
pub use provider::RocketeersServiceProvider;
pub use support::redactor::Redactor;
