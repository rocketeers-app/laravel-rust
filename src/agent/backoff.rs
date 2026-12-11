//! How long to wait before retrying a failed upload (`Rocketeers\Laravel\Agent\Backoff`): exponential
//! from 1 up to 60 seconds with full jitter, so the agents of many servers that lost the API at the
//! same moment do not all return at the same moment either. A `Retry-After` is never undercut.

pub const BASE_SECONDS: f64 = 1.0;

pub const MAX_SECONDS: f64 = 60.0;

pub struct Backoff {
    random: Box<dyn Fn() -> f64 + Send + Sync>,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(crate::support::uuid::random_unit)
    }
}

impl Backoff {
    /// `random` returns a number from 0 to 1.
    pub fn new(random: impl Fn() -> f64 + Send + Sync + 'static) -> Self {
        Self {
            random: Box::new(random),
        }
    }

    /// `failures` counts consecutive failures so far, the first being 1.
    pub fn delay(&self, failures: i64, retry_after: Option<i64>) -> f64 {
        let exponent = (failures.max(1) - 1).min(10) as i32;
        let ceiling = MAX_SECONDS.min(BASE_SECONDS * 2f64.powi(exponent));
        let delay = ceiling * (self.random)().clamp(0.0, 1.0);

        match retry_after {
            Some(seconds) => delay.max(seconds as f64),
            None => delay,
        }
    }

    /// Only the delay-seconds form is honoured; an HTTP date falls back to the backoff.
    pub fn retry_after(header: Option<&str>) -> Option<i64> {
        let header = header.unwrap_or_default().trim();

        if header.is_empty() || !header.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }

        header.parse().ok()
    }
}
