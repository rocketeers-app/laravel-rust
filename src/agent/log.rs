//! The agent's log (`Rocketeers\Laravel\Agent\Log`): lines go to the command's output, and a warning
//! of a kind already written in the last minute is held back and counted instead, so a dead API does
//! not flood the supervisor's log with the same line every second.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::support::time;

pub const THROTTLE_SECONDS: f64 = 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
}

type Writer = Arc<dyn Fn(Level, &str) + Send + Sync>;

#[derive(Clone)]
pub struct Log {
    write: Writer,
    throttle: Arc<Mutex<Throttle>>,
}

#[derive(Default)]
struct Throttle {
    logged_at: HashMap<String, f64>,
    held: HashMap<String, usize>,
}

impl Log {
    pub fn new(write: impl Fn(Level, &str) + Send + Sync + 'static) -> Self {
        Self {
            write: Arc::new(write),
            throttle: Arc::default(),
        }
    }

    /// Writes to stderr as `[Y-m-d H:i:s] message`, the way the PHP agent's command does.
    pub fn stderr() -> Self {
        Self::new(|_, message| eprintln!("[{}] {message}", time::iso_seconds(std::time::SystemTime::now())))
    }

    pub fn silent() -> Self {
        Self::new(|_, _| {})
    }

    pub fn debug(&self, message: &str) {
        (self.write)(Level::Debug, message);
    }

    pub fn info(&self, message: &str) {
        (self.write)(Level::Info, message);
    }

    pub fn error(&self, message: &str) {
        (self.write)(Level::Error, message);
    }

    pub fn warning(&self, kind: &str, message: &str, now: f64) {
        let held = {
            let Ok(mut throttle) = self.throttle.lock() else {
                return;
            };

            if throttle
                .logged_at
                .get(kind)
                .is_some_and(|at| now - at < THROTTLE_SECONDS)
            {
                *throttle.held.entry(kind.to_owned()).or_default() += 1;

                return;
            }

            throttle.logged_at.insert(kind.to_owned(), now);
            throttle.held.remove(kind).unwrap_or(0)
        };

        if held > 0 {
            (self.write)(
                Level::Warning,
                &format!("{message} ({held} more like it held back in the last minute)"),
            );
        } else {
            (self.write)(Level::Warning, message);
        }
    }
}
