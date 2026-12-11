//! The `outgoing_request` record, field for field as `Rocketeers\Laravel\Ingest\RecordOutgoingRequests`
//! writes it, so Ship ingests records from both packages the same way.

use std::time::{Duration, SystemTime};

use serde_json::json;

use crate::support::{path_mask, time};

/// One attempt of an outgoing request, as the client's `http_client` span describes it.
#[derive(Debug, Clone, Default)]
pub struct Attempt {
    pub method: String,
    /// Scheme, host and path, without credentials, query or fragment; only the origin when the client
    /// was told to redact its URLs.
    pub url: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub status: Option<u16>,
}

pub struct Execution<'a> {
    pub trace_id: &'a str,
    pub kind: &'a str,
    pub name: Option<&'a str>,
}

pub fn line(attempt: &Attempt, started_at: SystemTime, duration: Duration, execution: &Execution<'_>) -> String {
    let (scheme, authority, path) = split(&attempt.url);
    let host = attempt
        .host
        .clone()
        .unwrap_or_else(|| host_of(authority).to_owned())
        .to_ascii_lowercase();
    let scheme = scheme.to_ascii_lowercase();
    let path = match path {
        Some(path) => path_mask::mask(path),
        None => format!("/{}", path_mask::MASK),
    };

    json!({
        "t": "outgoing_request",
        "v": 1,
        "trace_id": execution.trace_id,
        "timestamp": time::iso_millis(started_at),
        "method": attempt.method.to_ascii_uppercase(),
        "scheme": scheme,
        "host": host,
        "port": time::significant_port(&scheme, attempt.port),
        "path": path,
        "status": attempt.status,
        "duration_ms": time::duration_ms(duration),
        "request_size": null,
        "response_size": null,
        "error": attempt.status.is_none().then_some("other"),
        "execution_type": execution.kind,
        "execution_name": execution.name,
    })
    .to_string()
}

/// Scheme, authority and path of a URL; the path is `None` for an origin-only URL.
fn split(url: &str) -> (&str, &str, Option<&str>) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];

    match rest.find('/') {
        Some(slash) => (scheme, &rest[..slash], Some(&rest[slash..])),
        None => (scheme, rest, None),
    }
}

fn host_of(authority: &str) -> &str {
    let authority = &authority[authority.rfind('@').map_or(0, |at| at + 1)..];

    if let Some(end) = authority.strip_prefix('[').and_then(|rest| rest.find(']')) {
        return &authority[1..=end];
    }

    authority.split(':').next().unwrap_or(authority)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(attempt: Attempt) -> serde_json::Value {
        let execution = Execution {
            trace_id: "trace",
            kind: "request",
            name: Some("orders/{order}"),
        };
        let started = SystemTime::UNIX_EPOCH + Duration::from_millis(1_765_380_000_123);

        serde_json::from_str(&line(&attempt, started, Duration::from_micros(12_345), &execution)).expect("json")
    }

    #[test]
    fn writes_the_php_record() {
        let record = record(Attempt {
            method: "post".to_owned(),
            url: "HTTPS://API.Example.com/bot123:secret/send".to_owned(),
            host: Some("API.Example.com".to_owned()),
            port: Some(443),
            status: Some(201),
        });

        assert_eq!(
            record,
            json!({
                "t": "outgoing_request", "v": 1, "trace_id": "trace", "timestamp": "2025-12-10T15:20:00.123Z",
                "method": "POST", "scheme": "https", "host": "api.example.com", "port": null,
                "path": "/bot*****/send", "status": 201, "duration_ms": 12.35, "request_size": null,
                "response_size": null, "error": null, "execution_type": "request", "execution_name": "orders/{order}",
            })
        );
        assert_eq!(
            serde_json::to_string(&record).expect("json").find("\"t\""),
            Some(1),
            "the type comes first, as the agent's classification expects"
        );
    }

    #[test]
    fn keeps_a_custom_port_masks_a_redacted_path_and_names_a_failed_attempt() {
        let record = record(Attempt {
            method: "GET".to_owned(),
            url: "http://[::1]:8080".to_owned(),
            host: None,
            port: Some(8080),
            status: None,
        });

        assert_eq!(record["host"], "::1");
        assert_eq!(record["port"], 8080);
        assert_eq!(record["path"], "/*****");
        assert_eq!(record["status"], serde_json::Value::Null);
        assert_eq!(record["error"], "other");
    }
}
