//! Uploads batches to `POST {api_url}/ingest` and acts on each response as the ingest contract says
//! (`Rocketeers\Laravel\Agent\Uploader`): a 2xx is done; 401, 403, 404 and 405 are configuration
//! problems where retrying is pointless, so uploads pause for five minutes and clients post errors
//! directly meanwhile; 0, 408, 429 and 5xx are retried with backoff, never undercutting Retry-After;
//! 413 splits the batch; anything else drops it. A batch is given up after two hours.

use std::collections::{HashMap, VecDeque};
use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;

use super::backoff::Backoff;
use super::batch::Batch;
use super::log::Log;
use super::spool::Spool;
use super::transport::{Outcome, Transport};

pub const MAX_IN_FLIGHT: usize = 2;
pub const PAUSE_SECONDS: f64 = 300.0;
pub const GIVE_UP_SECONDS: f64 = 7200.0;
pub const PAUSE_STATUSES: [u16; 4] = [401, 403, 404, 405];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub batches: usize,
    pub records: usize,
    pub retries: usize,
    pub dropped: usize,
}

pub struct Uploader<T: Transport> {
    transport: T,
    base_url: String,
    token: String,
    version: String,
    server: String,
    backoff: Backoff,
    log: Log,
    in_flight: HashMap<String, Batch>,
    retries: VecDeque<Batch>,
    failures: i64,
    retry_at: f64,
    paused_until: Option<f64>,
    probe: Option<String>,
    stats: Stats,
}

impl<T: Transport> Uploader<T> {
    pub fn new(
        transport: T,
        base_url: &str,
        token: &str,
        version: &str,
        server: Option<&str>,
        backoff: Backoff,
        log: Log,
    ) -> Self {
        let server = server
            .map(str::to_owned)
            .unwrap_or_else(|| gethostname::gethostname().to_string_lossy().into_owned())
            .chars()
            .take(255)
            .collect();

        Self {
            transport,
            base_url: base_url.trim_end_matches('/').to_owned(),
            token: token.to_owned(),
            version: version.to_owned(),
            server,
            backoff,
            log,
            in_flight: HashMap::new(),
            retries: VecDeque::new(),
            failures: 0,
            retry_at: 0.0,
            paused_until: None,
            probe: None,
            stats: Stats::default(),
        }
    }

    /// Collects finished posts and starts new ones, taking batches from `next` (`true` when the
    /// batch is a probe after a pause, which must go even if the spool is not due).
    pub fn pump(&mut self, now: f64, mut next: impl FnMut(bool) -> Option<Batch>) {
        for outcome in self.transport.poll() {
            if let Some(batch) = self.in_flight.remove(&outcome.id) {
                self.handle(batch, outcome, now);
            }
        }

        if self.paused_until.is_some() {
            self.probe(now, &mut next);
            return;
        }

        while self.in_flight.len() < MAX_IN_FLIGHT && now >= self.retry_at {
            let Some(batch) = self.retries.pop_front().or_else(|| next(false)) else {
                return;
            };

            self.start(batch);
        }
    }

    pub fn paused(&self) -> bool {
        self.paused_until.is_some()
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight.len()
    }

    pub fn idle(&self) -> bool {
        self.in_flight.is_empty() && self.retries.is_empty()
    }

    /// Records the uploader still holds, in flight or waiting for a retry.
    pub fn holding(&self) -> usize {
        self.in_flight
            .values()
            .chain(self.retries.iter())
            .map(|batch| batch.lines.len())
            .sum()
    }

    /// Seconds until the uploader can start another post.
    pub fn ready_in(&self, now: f64) -> f64 {
        if let Some(until) = self.paused_until {
            return if self.probe.is_some() {
                f64::INFINITY
            } else {
                (until - now).max(0.0)
            };
        }

        if self.in_flight.len() >= MAX_IN_FLIGHT {
            f64::INFINITY
        } else {
            (self.retry_at - now).max(0.0)
        }
    }

    pub fn pull_stats(&mut self) -> Stats {
        std::mem::take(&mut self.stats)
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    fn probe(&mut self, now: f64, next: &mut impl FnMut(bool) -> Option<Batch>) {
        if self.paused_until.is_some_and(|until| now < until) || self.probe.is_some() {
            return;
        }

        let Some(batch) = self.retries.pop_front().or_else(|| next(true)) else {
            self.paused_until = None;
            return;
        };

        self.probe = Some(batch.id.clone());
        self.start(batch);
    }

    fn start(&mut self, batch: Batch) {
        let body = batch.body();
        let gzipped = gzip(body.as_bytes());
        let headers = self.headers(&batch, gzipped.is_some());
        let url = format!("{}/ingest", self.base_url);

        self.transport.post(
            batch.id.clone(),
            url,
            headers,
            gzipped.unwrap_or_else(|| body.into_bytes()),
        );
        self.in_flight.insert(batch.id.clone(), batch);
    }

    fn headers(&self, batch: &Batch, gzip: bool) -> Vec<(String, String)> {
        let mut headers = vec![
            ("Authorization".to_owned(), format!("Bearer {}", self.token)),
            ("Content-Type".to_owned(), "application/x-ndjson".to_owned()),
        ];

        if gzip {
            headers.push(("Content-Encoding".to_owned(), "gzip".to_owned()));
        }

        headers.push(("X-Rocketeers-Batch".to_owned(), batch.id.clone()));

        if !self.server.is_empty() {
            headers.push(("X-Rocketeers-Server".to_owned(), self.server.clone()));
        }

        headers.push(("X-Rocketeers-Agent".to_owned(), self.version.clone()));
        headers.push(("Accept".to_owned(), "application/json".to_owned()));

        headers
    }

    fn handle(&mut self, batch: Batch, outcome: Outcome, now: f64) {
        let status = outcome.status;

        if self.probe.as_deref() == Some(batch.id.as_str()) {
            self.probe = None;

            if !PAUSE_STATUSES.contains(&status) {
                self.paused_until = None;
            }
        }

        match status {
            200..=299 => self.delivered(&batch),
            _ if PAUSE_STATUSES.contains(&status) => self.pause(batch, status, now),
            0 | 408 | 429 | 500.. => self.retry(batch, &outcome, now),
            413 => self.split(batch, now),
            _ => {
                let reason = reason(&outcome.body);
                self.drop_batch(&batch, &format!("the API answered {status}{reason}"), now);
            }
        }
    }

    fn delivered(&mut self, batch: &Batch) {
        self.failures = 0;
        self.retry_at = 0.0;
        self.paused_until = None;
        self.stats.batches += 1;
        self.stats.records += batch.lines.len();
    }

    fn pause(&mut self, batch: Batch, status: u16, now: f64) {
        self.paused_until = Some(now + PAUSE_SECONDS);

        if now - batch.created_at >= GIVE_UP_SECONDS {
            self.drop_batch(
                &batch,
                &format!(
                    "the API answered {status}, and its records have been waiting for {} hours",
                    GIVE_UP_SECONDS / 3600.0
                ),
                now,
            );
        } else {
            self.retries.push_front(batch);
        }

        let check = if matches!(status, 401 | 403) {
            "check that ROCKETEERS_API_TOKEN is the token of this environment."
        } else {
            "check ROCKETEERS_API_URL."
        };

        self.log.warning(
            "paused",
            &format!(
                "The API answered {status} to {}/ingest: {check} Uploads are paused for {} minutes; clients send errors directly meanwhile.",
                self.base_url,
                PAUSE_SECONDS / 60.0
            ),
            now,
        );
    }

    fn retry(&mut self, batch: Batch, outcome: &Outcome, now: f64) {
        let problem = if outcome.status == 0 {
            outcome.error.clone().unwrap_or_else(|| "no response".to_owned())
        } else {
            format!("the API answered {}", outcome.status)
        };

        if now - batch.created_at >= GIVE_UP_SECONDS {
            self.drop_batch(
                &batch,
                &format!(
                    "{problem}, and its records have been waiting for {} hours",
                    GIVE_UP_SECONDS / 3600.0
                ),
                now,
            );
            return;
        }

        self.failures += 1;
        let delay = self
            .backoff
            .delay(self.failures, Backoff::retry_after(outcome.retry_after.as_deref()));
        self.retry_at = now + delay;
        self.stats.retries += 1;
        self.retries.push_front(batch);
        self.log.warning(
            "retry",
            &format!("Upload failed: {problem}. Retrying in {delay:.1} seconds."),
            now,
        );
    }

    fn split(&mut self, batch: Batch, now: f64) {
        let lines = batch.lines.len();

        match batch.clone().split() {
            Some((first, second)) => {
                self.retries.push_front(second);
                self.retries.push_front(first);
            }
            None if lines < 2 => self.drop_batch(&batch, "the API found a single record too large", now),
            None => {}
        }
    }

    fn drop_batch(&mut self, batch: &Batch, why: &str, now: f64) {
        let errors = batch.lines.iter().filter(|line| Spool::is_error(line)).count();

        self.stats.dropped += batch.lines.len();
        self.log.warning(
            "dropped",
            &format!(
                "Dropped a batch of {} records ({errors} errors): {why}.",
                batch.lines.len()
            ),
            now,
        );
    }
}

fn gzip(body: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(body).ok()?;

    encoder.finish().ok()
}

/// The API's `message` from a JSON body, for the log line of a dropped batch.
fn reason(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| {
            json.get("message")
                .and_then(|message| message.as_str())
                .map(str::to_owned)
        })
        .filter(|message| !message.trim().is_empty())
        .map(|message| format!(": {}", message.trim()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    type Post = (String, String, Vec<(String, String)>, Vec<u8>);

    #[derive(Default)]
    struct FakeTransport {
        posted: Vec<Post>,
        answers: Vec<Outcome>,
    }

    impl Transport for FakeTransport {
        fn post(&mut self, id: String, url: String, headers: Vec<(String, String)>, body: Vec<u8>) {
            self.posted.push((id, url, headers, body));
        }

        fn poll(&mut self) -> Vec<Outcome> {
            std::mem::take(&mut self.answers)
        }
    }

    fn uploader() -> Uploader<FakeTransport> {
        Uploader::new(
            FakeTransport::default(),
            "https://api.test/v1/",
            "token",
            "0.1.0",
            Some("web-1"),
            Backoff::new(|| 1.0),
            Log::silent(),
        )
    }

    fn batch(lines: usize, created_at: f64) -> Batch {
        Batch::new(
            (0..lines)
                .map(|line| format!("{{\"t\":\"outgoing_request\",\"n\":{line}}}"))
                .collect(),
            created_at,
            None,
        )
    }

    fn answer(uploader: &mut Uploader<FakeTransport>, index: usize, status: u16, retry_after: Option<&str>) {
        let id = uploader.transport.posted[index].0.clone();

        uploader.transport.answers.push(Outcome {
            id,
            status,
            retry_after: retry_after.map(str::to_owned),
            error: (status == 0).then(|| "connection refused".to_owned()),
            body: String::new(),
        });
    }

    #[test]
    fn posts_gzipped_ndjson_with_the_contract_headers() {
        let mut uploader = uploader();
        let mut queue = vec![batch(2, 0.0)];

        uploader.pump(0.0, |_| queue.pop());

        let (id, url, headers, body) = &uploader.transport.posted[0];
        let header = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };

        assert_eq!(url, "https://api.test/v1/ingest");
        assert_eq!(header("Authorization"), Some("Bearer token"));
        assert_eq!(header("Content-Type"), Some("application/x-ndjson"));
        assert_eq!(header("Content-Encoding"), Some("gzip"));
        assert_eq!(header("X-Rocketeers-Batch"), Some(id.as_str()));
        assert_eq!(header("X-Rocketeers-Server"), Some("web-1"));
        assert_eq!(header("X-Rocketeers-Agent"), Some("0.1.0"));

        let mut decoded = String::new();
        std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(body.as_slice()), &mut decoded).expect("gzip");
        assert_eq!(decoded.lines().count(), 2);
        assert!(decoded.ends_with('\n'));
    }

    #[test]
    fn keeps_at_most_two_uploads_in_flight() {
        let mut uploader = uploader();
        let mut queue = vec![batch(1, 0.0), batch(1, 0.0), batch(1, 0.0)];

        uploader.pump(0.0, |_| queue.pop());

        assert_eq!(uploader.in_flight(), 2);
        assert_eq!(uploader.ready_in(0.0), f64::INFINITY);

        answer(&mut uploader, 0, 202, None);
        uploader.pump(0.1, |_| queue.pop());

        assert_eq!(uploader.transport.posted.len(), 3);
        assert_eq!(uploader.pull_stats().batches, 1);
    }

    #[test]
    fn retries_the_same_batch_after_a_server_error_without_undercutting_retry_after() {
        let mut uploader = uploader();
        let mut queue = vec![batch(1, 0.0)];

        uploader.pump(0.0, |_| queue.pop());
        answer(&mut uploader, 0, 503, Some("30"));
        uploader.pump(1.0, |_| None);

        assert!(!uploader.idle());
        assert_eq!(uploader.ready_in(1.0), 30.0);

        uploader.pump(31.0, |_| None);

        assert_eq!(uploader.transport.posted.len(), 2);
        assert_eq!(uploader.transport.posted[0].0, uploader.transport.posted[1].0);
    }

    #[test]
    fn pauses_on_a_configuration_problem_and_probes_after_five_minutes() {
        let mut uploader = uploader();
        let mut queue = vec![batch(1, 0.0)];

        uploader.pump(0.0, |_| queue.pop());
        answer(&mut uploader, 0, 401, None);
        uploader.pump(1.0, |_| None);

        assert!(uploader.paused());
        assert_eq!(uploader.ready_in(1.0), 300.0);

        uploader.pump(100.0, |_| None);
        assert_eq!(uploader.transport.posted.len(), 1);

        uploader.pump(301.0, |_| None);
        assert_eq!(uploader.transport.posted.len(), 2);

        answer(&mut uploader, 1, 200, None);
        uploader.pump(302.0, |_| None);
        assert!(!uploader.paused());
    }

    #[test]
    fn splits_a_batch_the_api_found_too_large_and_drops_a_single_record() {
        let mut uploader = uploader();
        let mut queue = vec![batch(4, 0.0)];

        uploader.pump(0.0, |_| queue.pop());
        answer(&mut uploader, 0, 413, None);
        uploader.pump(1.0, |_| None);

        assert_eq!(uploader.transport.posted.len(), 3);
        assert_eq!(uploader.holding(), 4);

        let mut uploader = self::uploader();
        let mut queue = vec![batch(1, 0.0)];

        uploader.pump(0.0, |_| queue.pop());
        answer(&mut uploader, 0, 413, None);
        uploader.pump(1.0, |_| None);

        assert!(uploader.idle());
        assert_eq!(uploader.pull_stats().dropped, 1);
    }

    #[test]
    fn gives_a_batch_up_after_two_hours() {
        let mut uploader = uploader();
        let mut queue = vec![batch(3, 0.0)];

        uploader.pump(7200.0, |_| queue.pop());
        answer(&mut uploader, 0, 0, None);
        uploader.pump(7201.0, |_| None);

        assert!(uploader.idle());
        assert_eq!(uploader.pull_stats().dropped, 3);
    }
}
