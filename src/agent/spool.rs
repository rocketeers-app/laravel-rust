//! Holds accepted records until they are uploaded, in two bounded queues (`Rocketeers\Laravel\Agent\Spool`).
//! Errors are what clients post themselves when the agent refuses them, so a full error queue refuses
//! new ones rather than losing old ones; outgoing requests are telemetry, so the oldest make room for the
//! newest. Errors wait at most a second and always go first, telemetry waits up to ten seconds.

use std::collections::VecDeque;

use super::batch::Batch;

pub const ERROR_PREFIX: &str = "{\"t\":\"error\"";
pub const MAX_ERROR_BYTES: usize = 8_388_608;
pub const MAX_OUTGOING_BYTES: usize = 16_777_216;
pub const MAX_BATCH_BYTES: usize = 1_048_576;
pub const ERROR_WAIT_SECONDS: f64 = 1.0;
pub const OUTGOING_WAIT_SECONDS: f64 = 10.0;

#[derive(Debug, Default)]
pub struct Spool {
    errors: VecDeque<(String, f64)>,
    outgoing: VecDeque<(String, f64)>,
    error_bytes: usize,
    outgoing_bytes: usize,
    dropped: usize,
}

impl Spool {
    pub fn new() -> Self {
        Self::default()
    }

    /// The client always encodes the type first, so a prefix tells an error from the rest.
    pub fn is_error(line: &str) -> bool {
        line.starts_with(ERROR_PREFIX)
    }

    /// The error records and all others of a frame body.
    pub fn classify(body: &str) -> (Vec<String>, Vec<String>) {
        let mut errors = Vec::new();
        let mut others = Vec::new();

        for line in body.split('\n') {
            let line = line.trim_end_matches('\r');

            if line.is_empty() {
                continue;
            }

            if Self::is_error(line) {
                errors.push(line.to_owned());
            } else {
                others.push(line.to_owned());
            }
        }

        (errors, others)
    }

    /// Takes all records of a frame, or none of them when its errors do not fit.
    pub fn push(&mut self, errors: Vec<String>, others: Vec<String>, now: f64) -> bool {
        if self.error_bytes + bytes(&errors) > MAX_ERROR_BYTES {
            return false;
        }

        for line in errors {
            self.error_bytes += line.len() + 1;
            self.errors.push_back((line, now));
        }

        for line in others {
            self.outgoing_bytes += line.len() + 1;
            self.outgoing.push_back((line, now));
        }

        while self.outgoing_bytes > MAX_OUTGOING_BYTES {
            let Some((line, _)) = self.outgoing.pop_front() else {
                break;
            };

            self.outgoing_bytes -= line.len() + 1;
            self.dropped += 1;
        }

        true
    }

    pub fn due(&self, now: f64) -> bool {
        self.due_in(now) <= 0.0
    }

    /// Seconds until a batch should be uploaded: 0 when one is due, infinity when there is nothing.
    pub fn due_in(&self, now: f64) -> f64 {
        if self.error_bytes + self.outgoing_bytes >= MAX_BATCH_BYTES {
            return 0.0;
        }

        let mut due_in = f64::INFINITY;

        if let Some((_, at)) = self.errors.front() {
            due_in = due_in.min(at + ERROR_WAIT_SECONDS - now);
        }

        if let Some((_, at)) = self.outgoing.front() {
            due_in = due_in.min(at + OUTGOING_WAIT_SECONDS - now);
        }

        due_in.max(0.0)
    }

    /// The next batch of at most `MAX_BATCH_BYTES`, errors first. A single record larger than that
    /// still makes a batch of its own: the server decides whether it is too large.
    pub fn take(&mut self) -> Option<Batch> {
        let mut lines = Vec::new();
        let mut size = 0;
        let mut oldest: Option<f64> = None;

        if take_from(
            &mut self.errors,
            &mut self.error_bytes,
            &mut lines,
            &mut size,
            &mut oldest,
        ) {
            take_from(
                &mut self.outgoing,
                &mut self.outgoing_bytes,
                &mut lines,
                &mut size,
                &mut oldest,
            );
        }

        (!lines.is_empty()).then(|| Batch::new(lines, oldest.unwrap_or_default(), None))
    }

    pub fn is_empty(&self) -> bool {
        self.errors.is_empty() && self.outgoing.is_empty()
    }

    pub fn count(&self) -> usize {
        self.errors.len() + self.outgoing.len()
    }

    pub fn size(&self) -> usize {
        self.error_bytes + self.outgoing_bytes
    }

    /// Outgoing records dropped to make room since the last call.
    pub fn pull_dropped(&mut self) -> usize {
        std::mem::take(&mut self.dropped)
    }
}

/// Whether the queue was emptied with room to spare.
fn take_from(
    queue: &mut VecDeque<(String, f64)>,
    queue_bytes: &mut usize,
    lines: &mut Vec<String>,
    size: &mut usize,
    oldest: &mut Option<f64>,
) -> bool {
    while let Some((line, at)) = queue.front() {
        let line_size = line.len() + 1;

        if !lines.is_empty() && *size + line_size > MAX_BATCH_BYTES {
            return false;
        }

        let at = *at;
        let (line, _) = queue.pop_front().expect("front exists");
        *queue_bytes -= line_size;
        lines.push(line);
        *size += line_size;
        *oldest = Some(oldest.map_or(at, |current| current.min(at)));
    }

    true
}

fn bytes(lines: &[String]) -> usize {
    lines.iter().map(|line| line.len() + 1).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(id: usize) -> String {
        format!("{{\"t\":\"error\",\"v\":1,\"payload\":{{\"id\":{id}}}}}")
    }

    fn outgoing(size: usize) -> String {
        format!(
            "{{\"t\":\"outgoing_request\",\"v\":1,\"pad\":\"{}\"}}",
            "x".repeat(size)
        )
    }

    #[test]
    fn classifies_errors_by_their_prefix_and_skips_blank_lines() {
        let (errors, others) = Spool::classify(&format!("{}\r\n\n{}\n", error(1), outgoing(1)));

        assert_eq!(errors, vec![error(1)]);
        assert_eq!(others.len(), 1);
    }

    #[test]
    fn errors_are_due_after_a_second_and_outgoing_records_after_ten() {
        let mut spool = Spool::new();

        assert_eq!(spool.due_in(0.0), f64::INFINITY);

        spool.push(vec![], vec![outgoing(1)], 100.0);
        assert_eq!(spool.due_in(100.0), 10.0);
        assert!(!spool.due(105.0));

        spool.push(vec![error(1)], vec![], 104.0);
        assert_eq!(spool.due_in(104.0), 1.0);
        assert!(spool.due(105.0));
    }

    #[test]
    fn refuses_a_frame_whose_errors_do_not_fit_and_keeps_none_of_it() {
        let mut spool = Spool::new();
        let big = format!("{{\"t\":\"error\",\"pad\":\"{}\"}}", "x".repeat(MAX_ERROR_BYTES));

        assert!(!spool.push(vec![big], vec![outgoing(1)], 0.0));
        assert!(spool.is_empty());
    }

    #[test]
    fn drops_the_oldest_outgoing_records_to_make_room() {
        let mut spool = Spool::new();
        let line = outgoing(1024 * 1024);

        for _ in 0..17 {
            assert!(spool.push(vec![], vec![line.clone()], 0.0));
        }

        assert!(spool.size() <= MAX_OUTGOING_BYTES);
        assert_eq!(spool.pull_dropped(), 2);
        assert_eq!(spool.pull_dropped(), 0);
    }

    #[test]
    fn takes_errors_first_within_the_batch_limit() {
        let mut spool = Spool::new();

        spool.push(vec![], vec![outgoing(10)], 5.0);
        spool.push(vec![error(1), error(2)], vec![], 7.0);

        let batch = spool.take().expect("a batch");

        assert_eq!(batch.lines[0], error(1));
        assert_eq!(batch.lines[1], error(2));
        assert_eq!(batch.lines.len(), 3);
        assert_eq!(batch.created_at, 5.0);
        assert!(spool.is_empty());
    }

    #[test]
    fn splits_at_the_batch_limit_but_sends_an_oversized_record_alone() {
        let mut spool = Spool::new();
        let half = outgoing(MAX_BATCH_BYTES / 2);

        spool.push(vec![], vec![half.clone(), half.clone(), half], 0.0);

        assert_eq!(spool.take().expect("first").lines.len(), 1);
        assert_eq!(spool.take().expect("second").lines.len(), 1);
        assert_eq!(spool.take().expect("third").lines.len(), 1);
        assert!(spool.take().is_none());

        spool.push(vec![], vec![outgoing(MAX_BATCH_BYTES * 2)], 0.0);
        assert_eq!(spool.take().expect("oversized").lines.len(), 1);
    }
}
