//! Timestamps and durations in the exact shapes the PHP package writes them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// `Y-m-d\TH:i:s.v\Z` in UTC, milliseconds truncated, as `RecordOutgoingRequests::timestamp` writes it.
pub fn iso_millis(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();

    format_unix_millis(since.as_secs() as i64, since.subsec_millis())
}

/// The same format for a Unix timestamp with fractional seconds, truncating rather than rounding.
pub fn iso_millis_from_float(time: f64) -> String {
    let mut seconds = time.floor() as i64;
    let mut micros = ((time - time.floor()) * 1_000_000.0).round() as u64;

    if micros >= 1_000_000 {
        seconds += 1;
        micros -= 1_000_000;
    }

    format_unix_millis(seconds, (micros / 1000) as u32)
}

/// `Y-m-d H:i:s` in UTC, for human-readable lines such as the test error's message.
pub fn iso_seconds(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let (date, clock) = civil(seconds);

    format!("{date} {clock}")
}

/// A moment as PHP's `json_encode` writes a `DateTimeImmutable` in UTC, which Ship's error intake reads.
pub fn php_datetime(time: SystemTime) -> serde_json::Value {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (date, clock) = civil(since.as_secs() as i64);

    serde_json::json!({
        "date": format!("{date} {clock}.{:06}", since.subsec_micros()),
        "timezone_type": 3,
        "timezone": "UTC",
    })
}

/// A duration in milliseconds rounded half away from zero to two decimals, computed on whole
/// nanoseconds so it agrees with PHP's decimal `round()` where binary floats would not (2.675 → 2.68).
pub fn duration_ms(elapsed: Duration) -> f64 {
    let hundredths = (elapsed.as_nanos() + 5_000) / 10_000;

    hundredths as f64 / 100.0
}

/// The port to report: none for a scheme's default port, as `RecordOutgoingRequests::port` does.
pub fn significant_port(scheme: &str, port: Option<u16>) -> Option<u16> {
    match (scheme, port) {
        (_, None) | ("http", Some(80)) | ("https", Some(443)) => None,
        (_, port) => port,
    }
}

pub fn unix_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or_default()
}

fn format_unix_millis(seconds: i64, millis: u32) -> String {
    let (date, clock) = civil(seconds);

    format!("{date}T{clock}.{millis:03}Z")
}

fn civil(seconds: i64) -> (String, String) {
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);

    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{:02}:{:02}:{:02}", of_day / 3600, (of_day % 3600) / 60, of_day % 60),
    )
}

/// Howard Hinnant's days-to-civil algorithm for the proleptic Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;

    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_dates() {
        assert_eq!(iso_millis(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso_millis(UNIX_EPOCH + Duration::from_millis(951_782_400_123)),
            "2000-02-29T00:00:00.123Z"
        );
        assert_eq!(
            iso_seconds(UNIX_EPOCH + Duration::from_secs(4_102_444_799)),
            "2099-12-31 23:59:59"
        );
    }
}
