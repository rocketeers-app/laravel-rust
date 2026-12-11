//! `rocketeers:agent`: runs the agent until a stop signal, then drains. It holds a lock file so a
//! second agent waits for the first to stop rather than taking its socket, and sits idle (still
//! running, so the supervisor stays calm) while there is nothing to do: no token, ingest switched off,
//! or an environment that does not report.

use std::fs::{File, TryLockError};
use std::time::Duration;

use laravel::console::{Console, Shutdown, clap, command};

use crate::agent::log::Log;
use crate::agent::server::{Agent, Options};
use crate::config::RocketeersConfig;
use crate::ingest::client;
use crate::ingest::endpoint::Endpoint;
use crate::report::delivery;
use crate::support::signature;

pub const LOCK_FILE: &str = "rocketeers-agent.lock";
pub const LOCK_RETRY: Duration = Duration::from_secs(1);

/// Run the Rocketeers agent, which uploads errors and outgoing requests in the background.
#[derive(Debug, clap::Parser)]
#[command(name = "rocketeers:agent")]
pub struct AgentCommand {
    /// Address to listen on instead of ROCKETEERS_INGEST_URI or the default socket.
    #[arg(long)]
    listen: Option<String>,

    /// Seconds to keep uploading after a stop signal.
    #[arg(long, default_value_t = 5.0)]
    drain: f64,

    /// Stop gracefully above this many MB, for the supervisor to restart.
    #[arg(long, default_value_t = 128)]
    max_memory: u64,

    /// Log upload statistics every minute.
    #[arg(long)]
    stats: bool,
}

#[command(long_running)]
impl AgentCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        delivery::bypass(true);

        let log = Log::stderr();
        let shutdown = console.trap_shutdown()?;
        let config = laravel::config().get::<RocketeersConfig>().cloned();

        if let Some(reason) = idle_reason(config.as_ref()) {
            log.info(&format!(
                "Rocketeers agent idle: {reason}. Errors are sent directly and no outgoing requests are recorded."
            ));
            shutdown.wait().await;

            return Ok(0);
        }

        let config = config.expect("an idle reason covers a missing config");
        let token = config.token().unwrap_or_default().to_owned();
        let framework = laravel::config().app.storage_path("framework");

        if let Err(error) = std::fs::create_dir_all(&framework) {
            log.error(&format!("Could not create {}: {error}.", framework.display()));

            return Ok(1);
        }

        let endpoint = match &self.listen {
            Some(listen) => Endpoint::new(listen),
            None => client::endpoint(&config),
        };

        if endpoint.too_long() {
            let path = endpoint
                .path()
                .map(|path| path.display().to_string())
                .unwrap_or_default();

            log.error(&format!(
                "The socket path {path} is {} bytes long, more than the {} a unix socket allows. Set ROCKETEERS_INGEST_URI to a shorter unix:// path, or to tcp://127.0.0.1:<port>.",
                path.len(),
                crate::ingest::endpoint::MAX_PATH_BYTES
            ));

            return Ok(1);
        }

        let Some(_lock) = lock(&log, &shutdown).await else {
            return Ok(if shutdown.is_requested() { 0 } else { 1 });
        };

        let version = env!("CARGO_PKG_VERSION").to_owned();
        let agent = Agent::new(
            Options {
                endpoint,
                key: signature::ingest_key(&token),
                base_url: config.base_url(),
                token,
                version: version.clone(),
                drain: self.drain.max(0.0),
                stats: self.stats,
                max_memory_bytes: Some(self.max_memory.max(1) * 1_048_576),
            },
            log.clone(),
        );

        let listener = match agent.listen().await {
            Ok(listener) => listener,
            Err(error) => {
                log.error(&error);
                return Ok(1);
            }
        };

        log.info(&format!("Rocketeers agent {version} listening on {}", agent.address()));

        let stop = shutdown.clone();
        agent.run(listener, async move { stop.wait().await }).await;

        Ok(0)
    }
}

fn idle_reason(config: Option<&RocketeersConfig>) -> Option<String> {
    let Some(config) = config else {
        return Some("the Rocketeers service provider is not registered".to_owned());
    };

    if config.token().is_none() {
        return Some("ROCKETEERS_API_TOKEN is not set".to_owned());
    }

    if !config.ingest {
        return Some("ingest is disabled (ROCKETEERS_INGEST=false)".to_owned());
    }

    let environment = laravel::config().app.env.as_str().to_owned();

    if !config.reports_in(&environment) {
        return Some(format!(
            "the \"{environment}\" environment is not listed in ROCKETEERS_ENVIRONMENTS"
        ));
    }

    None
}

/// Only the holder of the lock may replace a socket left behind, so a second agent waits its turn.
async fn lock(log: &Log, shutdown: &Shutdown) -> Option<File> {
    let path = laravel::config().app.storage_path("framework").join(LOCK_FILE);
    let file = match File::options().create(true).truncate(false).write(true).open(&path) {
        Ok(file) => file,
        Err(error) => {
            log.error(&format!("Could not open the lock file {}: {error}.", path.display()));
            return None;
        }
    };

    let mut waiting = false;

    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => {
                log.error(&format!("Could not lock {}: {error}.", path.display()));
                return None;
            }
        }

        if shutdown.is_requested() {
            return None;
        }

        if !waiting {
            waiting = true;
            log.info(&format!(
                "Another Rocketeers agent holds {}; waiting for it to stop.",
                path.display()
            ));
        }

        tokio::time::sleep(LOCK_RETRY).await;
    }
}
