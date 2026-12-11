//! Asserts the shared vectors in `tests/vectors`, generated from the PHP implementation by
//! `tests/vectors/generate.php`. The PHP packages assert the same files, which keeps the two equal.

use std::time::Duration;

use rocketeers::Redactor;
use rocketeers::agent::backoff::Backoff;
use rocketeers::ingest::frame::{self, Parsed};
use rocketeers::support::{path_mask, signature, time, uuid};
use serde_json::Value;

fn vectors(name: &str) -> Value {
    let path = format!("{}/tests/vectors/{name}.json", env!("CARGO_MANIFEST_DIR"));

    serde_json::from_str(&std::fs::read_to_string(&path).expect("vector file")).expect("valid json")
}

fn str_of(value: &Value) -> &str {
    value.as_str().expect("a string")
}

#[test]
fn path_mask_matches_php() {
    let vectors = vectors("path_mask");

    assert_eq!(str_of(&vectors["mask"]), path_mask::MASK);

    for case in vectors["cases"].as_array().expect("cases") {
        assert_eq!(
            path_mask::mask(str_of(&case["path"])),
            str_of(&case["expected"]),
            "{case}"
        );
    }
}

#[test]
fn uuid_validation_matches_php() {
    for case in vectors("uuid")["cases"].as_array().expect("cases") {
        assert_eq!(
            uuid::is_valid(str_of(&case["value"])),
            case["valid"].as_bool().expect("bool"),
            "{case}"
        );
    }
}

#[test]
fn ingest_keys_match_php() {
    for case in vectors("ingest_key")["cases"].as_array().expect("cases") {
        assert_eq!(signature::ingest_key(str_of(&case["token"])), str_of(&case["key"]));
    }
}

#[test]
fn frames_match_php() {
    let vectors = vectors("frame");
    let key = signature::ingest_key(str_of(&vectors["token"]));

    assert_eq!(key, str_of(&vectors["key"]));
    assert_eq!(vectors["max_bytes"].as_u64(), Some(frame::MAX_BYTES as u64));

    for case in vectors["encode"].as_array().expect("encode") {
        let body = match case.get("repeat") {
            Some(repeat) => str_of(repeat).repeat(case["count"].as_u64().expect("count") as usize),
            None => str_of(&case["body"]).to_owned(),
        };
        let encoded = frame::encode(&key, body.as_bytes());

        if let Some(length) = case.get("expected_length") {
            assert_eq!(encoded.map(|frame| frame.len() as u64), length.as_u64());
        } else {
            assert_eq!(
                encoded.map(|frame| String::from_utf8(frame).expect("utf8")),
                case["expected"].as_str().map(str::to_owned)
            );
        }
    }

    for case in vectors["parse"].as_array().expect("parse") {
        let expected = case["expected"].as_array().expect("pair");
        let parsed = frame::parse(str_of(&case["buffer"]).as_bytes(), &key);
        let (state, payload) = match &parsed {
            Parsed::Incomplete => ("incomplete", None),
            Parsed::Complete(body) => ("complete", Some(String::from_utf8(body.clone()).expect("utf8"))),
            Parsed::Rejected(reply) => ("rejected", Some((*reply).to_owned())),
        };

        assert_eq!(state, str_of(&expected[0]), "{}", case["name"]);
        assert_eq!(payload, expected[1].as_str().map(str::to_owned), "{}", case["name"]);
    }
}

#[test]
fn horizon_signatures_match_php() {
    let vectors = vectors("horizon_signature");

    assert_eq!(str_of(&vectors["path"]), signature::STATS_PATH);
    assert_eq!(str_of(&vectors["purpose"]), signature::STATS_PURPOSE);

    for case in vectors["sign"].as_array().expect("sign") {
        assert_eq!(
            signature::sign_stats(case["expires"].as_i64().expect("expires"), str_of(&case["secret"])),
            str_of(&case["signature"])
        );
    }

    let now = time::unix_seconds(std::time::SystemTime::now());

    for case in vectors["verify"].as_array().expect("verify") {
        let valid = signature::verify_stats(
            case["signature"].as_str(),
            case["expires"].as_str(),
            case["secret"].as_str(),
            now,
        );

        assert_eq!(valid, case["valid"].as_bool().expect("bool"), "{case}");
    }
}

#[test]
fn backoff_matches_php() {
    let vectors = vectors("backoff");

    for case in vectors["delay"].as_array().expect("delay") {
        let random = case["random"].as_f64().expect("random");
        let backoff = Backoff::new(move || random);

        assert_eq!(
            backoff.delay(
                case["failures"].as_i64().expect("failures"),
                case["retry_after"].as_i64()
            ),
            case["delay"].as_f64().expect("delay"),
            "{case}"
        );
    }

    for case in vectors["retry_after"].as_array().expect("retry_after") {
        assert_eq!(
            Backoff::retry_after(case["header"].as_str()),
            case["seconds"].as_i64(),
            "{case}"
        );
    }
}

#[test]
fn outgoing_record_fields_match_php() {
    let vectors = vectors("outgoing_record");

    for case in vectors["timestamp"].as_array().expect("timestamp") {
        assert_eq!(
            time::iso_millis_from_float(case["time"].as_f64().expect("time")),
            str_of(&case["expected"])
        );
    }

    for case in vectors["duration_ms"].as_array().expect("duration") {
        let nanos = case["nanos"].as_u64().expect("nanos");

        assert_eq!(
            time::duration_ms(Duration::from_nanos(nanos)),
            case["expected"].as_f64().expect("expected"),
            "{case}"
        );
    }

    for case in vectors["port"].as_array().expect("port") {
        let port = case["port"].as_u64().map(|port| port as u16);

        assert_eq!(
            rocketeers::support::time::significant_port(str_of(&case["scheme"]), port).map(u64::from),
            case["expected"].as_u64(),
            "{case}"
        );
    }
}

#[test]
fn redaction_matches_php() {
    let vectors = vectors("redactor");

    assert_eq!(str_of(&vectors["redacted"]), rocketeers::support::redactor::REDACTED);

    for (index, case) in vectors["cases"].as_array().expect("cases").iter().enumerate() {
        let extra: Vec<String> = case["extra_keys"]
            .as_array()
            .expect("keys")
            .iter()
            .map(|key| str_of(key).to_owned())
            .collect();
        let redactor = Redactor::new(extra);
        let input = &case["input"];

        let actual = match str_of(&case["op"]) {
            "array" => redactor.redact_array(input),
            "request" => redactor.redact_request_data(input),
            "string" => Value::String(redactor.redact_string(str_of(input))),
            "code" => Value::String(redactor.redact_code(str_of(input))),
            "code_snippet" => redactor.redact_code_snippet(input),
            "trace" => Value::Array(redactor.redact_trace(input.as_array().expect("frames"))),
            "payload" => Value::Object(redactor.redact_payload(input.as_object().expect("payload"))),
            other => panic!("unknown op {other}"),
        };

        if str_of(&case["compare"]) == "json" {
            let actual: Value = serde_json::from_str(str_of(&actual)).expect("json output");
            let expected: Value = serde_json::from_str(str_of(&case["expected"])).expect("json expected");

            assert_eq!(actual, expected, "case {index}");
        } else {
            assert_eq!(actual, case["expected"], "case {index}: {}", case["op"]);
        }
    }
}
