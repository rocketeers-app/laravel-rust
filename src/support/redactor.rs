//! Strips credentials out of a report before it leaves the process: a port of `Rocketeers\Redactor`
//! from `rocketeers-app/rocketeers-api-client`. Keys are matched as a substring, lower-cased with dashes
//! normalised to underscores; credentials without a key are matched by shape. The PHP patterns use
//! lookbehinds, which the `regex` crate lacks, so each keeps its prefix in a group instead. `\s`/`\S`
//! are spelled out as ASCII classes, the way PCRE reads them without the `u` flag.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

pub const REDACTED: &str = "[redacted]";

pub const SENSITIVE_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "authorization",
    "credential",
    "api_key",
    "apikey",
    "access_key",
    "private_key",
    "ssh_key",
    "signature",
    "session",
    "cookie",
    "credit_card",
    "card_number",
    "cvv",
    "ssn",
];

/// Only applied to data taken off the request, where `code` is an OAuth authorization code and `key`
/// an API key. Elsewhere those names mean an HTTP status or an array key.
pub const SENSITIVE_REQUEST_KEYS: &[&str] = &["code", "key", "state"];

/// Report fields carrying request data, whose keys are matched against both lists.
pub const REQUEST_FIELDS: &[&str] = &["querystring", "inputs", "headers", "cookies", "sessions"];

const NON_SPACE: &str = r"[^\t\n\x0B\x0C\r ]";

static SECRET_PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        (
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----".to_owned(),
            "",
        ),
        (r"(?i)(Authorization: Bearer )[A-Za-z0-9|._\-]+".to_owned(), "$1"),
        (r"(?i)(Authorization: Basic )[A-Za-z0-9+/=]+".to_owned(), "$1"),
        (format!(r#"(MYSQL_PWD=)(?:'[^']*'|"[^"]*"|{NON_SPACE}+)"#), "$1"),
        (format!(r#"(--password=)(?:"[^"]*"|'[^']*'|{NON_SPACE}+)"#), "$1"),
        (format!(r#"(sshpass -p )(?:'[^']*'|"[^"]*"|{NON_SPACE}+)"#), "$1"),
        (r"(?i)(IDENTIFIED BY )'(?:[^']|'')*'".to_owned(), "$1"),
    ]
    .into_iter()
    .map(|(pattern, prefix)| (Regex::new(&pattern).expect("valid secret pattern"), prefix))
    .collect()
});

static PRIVATE_KEY_BEGIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").expect("valid key pattern"));

static PRIVATE_KEY_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----END [A-Z ]*PRIVATE KEY-----").expect("valid key pattern"));

/// A credential named in a URL query string, wherever that URL turns up.
static QUERY_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)([?&][^=&\t\n\x0B\x0C\r #]*(?:password|passwd|secret|token|signature|api[_-]?key|credential|code|key)[^=&\t\n\x0B\x0C\r #]*=)[^&\t\n\x0B\x0C\r #]*",
    )
    .expect("valid query pattern")
});

#[derive(Debug, Clone)]
pub struct Redactor {
    keys: Vec<String>,
    request_keys: Vec<String>,
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new(std::iter::empty::<String>())
    }
}

impl Redactor {
    /// `additional_keys` are extra key fragments to treat as sensitive; the built-in list is never replaced.
    pub fn new<I, S>(additional_keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut keys: Vec<String> = SENSITIVE_KEYS.iter().map(|key| (*key).to_owned()).collect();

        for key in additional_keys {
            let key = key.as_ref().to_ascii_lowercase();

            if !keys.contains(&key) {
                keys.push(key);
            }
        }

        let mut request_keys = keys.clone();
        request_keys.extend(SENSITIVE_REQUEST_KEYS.iter().map(|key| (*key).to_owned()));

        Self { keys, request_keys }
    }

    /// The report's own field names are never matched: `code` is the HTTP status and `cookies` the
    /// whole cookie jar, so matching those would blank out the report itself.
    pub fn redact_payload(&self, payload: &Map<String, Value>) -> Map<String, Value> {
        payload
            .iter()
            .map(|(field, value)| {
                let redacted = match value {
                    Value::Object(_) | Value::Array(_) if REQUEST_FIELDS.contains(&field.as_str()) => {
                        self.redact_request_data(value)
                    }
                    Value::Array(frames) if field == "trace" => Value::Array(self.redact_trace(frames)),
                    Value::Object(frames) if field == "trace" => {
                        Value::Array(self.redact_trace(&frames.values().cloned().collect::<Vec<_>>()))
                    }
                    _ => self.redact(value),
                };

                (field.clone(), redacted)
            })
            .collect()
    }

    pub fn redact_trace(&self, trace: &[Value]) -> Vec<Value> {
        trace
            .iter()
            .map(|frame| match frame {
                Value::Object(fields)
                    if matches!(fields.get("code_snippet"), Some(Value::Object(_) | Value::Array(_))) =>
                {
                    let mut rest = fields.clone();
                    let snippet = rest.shift_remove("code_snippet").unwrap_or(Value::Null);
                    let Value::Object(mut redacted) = self.redact_array(&Value::Object(rest)) else {
                        unreachable!("redacting an object returns an object");
                    };

                    redacted.insert("code_snippet".to_owned(), self.redact_code_snippet(&snippet));

                    Value::Object(redacted)
                }
                _ => self.redact(frame),
            })
            .collect()
    }

    /// Redacts each line by shape, then blanks out every line of a private key block, including one
    /// the snippet only shows the end of.
    pub fn redact_code_snippet(&self, snippet: &Value) -> Value {
        let mut lines: Vec<(Option<String>, Value)> = match snippet {
            Value::Object(lines) => lines
                .iter()
                .map(|(number, line)| (Some(number.clone()), line.clone()))
                .collect(),
            Value::Array(lines) => lines.iter().map(|line| (None, line.clone())).collect(),
            other => return other.clone(),
        };

        for (_, line) in &mut lines {
            if let Value::String(text) = line {
                *text = self.redact_code(text);
            }
        }

        let mut inside_key = starts_inside_private_key(&lines);

        for (_, line) in &mut lines {
            let Value::String(text) = line else {
                continue;
            };

            let indentation: String = text
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r'))
                .collect();

            if inside_key && let Some(end) = PRIVATE_KEY_END.find(text) {
                *text = format!("{indentation}{REDACTED}{}", &text[end.end()..]);
                inside_key = false;
            } else if inside_key {
                *text = format!("{indentation}{REDACTED}");
            } else if let Some(begin) = PRIVATE_KEY_BEGIN.find(text) {
                *text = format!("{}{REDACTED}", &text[..begin.start()]);
                inside_key = true;
            }
        }

        match snippet {
            Value::Object(_) => Value::Object(
                lines
                    .into_iter()
                    .map(|(number, line)| (number.unwrap_or_default(), line))
                    .collect(),
            ),
            _ => Value::Array(lines.into_iter().map(|(_, line)| line).collect()),
        }
    }

    pub fn redact_code(&self, line: &str) -> String {
        replace_secret_patterns(line)
    }

    pub fn redact_array(&self, data: &Value) -> Value {
        self.redact_keyed(data, &self.keys)
    }

    pub fn redact_request_data(&self, data: &Value) -> Value {
        self.redact_keyed(data, &self.request_keys)
    }

    pub fn redact(&self, value: &Value) -> Value {
        match value {
            Value::Object(_) | Value::Array(_) => self.redact_array(value),
            Value::String(text) => Value::String(self.redact_string(text)),
            other => other.clone(),
        }
    }

    /// A queued job's raw body and a logged response body are JSON, and the credential inside is
    /// named by a key no pattern can see, so JSON is decoded and walked rather than matched as text.
    pub fn redact_string(&self, value: &str) -> String {
        if let Some(decoded) = decode_json(value)
            && let Ok(encoded) = serde_json::to_string(&self.redact_array(&decoded))
        {
            return encoded;
        }

        let value = replace_secret_patterns(value);

        QUERY_PATTERN
            .replace_all(&value, format!("${{1}}{REDACTED}"))
            .into_owned()
    }

    fn redact_keyed(&self, data: &Value, keys: &[String]) -> Value {
        match data {
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| {
                        let redacted = if is_sensitive_key(key, keys) {
                            Value::String(REDACTED.to_owned())
                        } else if matches!(value, Value::Object(_) | Value::Array(_)) {
                            self.redact_keyed(value, keys)
                        } else {
                            self.redact(value)
                        };

                        (key.clone(), redacted)
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|value| {
                        if matches!(value, Value::Object(_) | Value::Array(_)) {
                            self.redact_keyed(value, keys)
                        } else {
                            self.redact(value)
                        }
                    })
                    .collect(),
            ),
            other => self.redact(other),
        }
    }
}

fn replace_secret_patterns(value: &str) -> String {
    let mut value = value.to_owned();

    for (pattern, prefix) in SECRET_PATTERNS.iter() {
        if pattern.is_match(&value) {
            value = pattern.replace_all(&value, format!("{prefix}{REDACTED}")).into_owned();
        }
    }

    value
}

fn starts_inside_private_key(lines: &[(Option<String>, Value)]) -> bool {
    for (_, line) in lines {
        let Value::String(text) = line else {
            continue;
        };

        if PRIVATE_KEY_BEGIN.is_match(text) {
            return false;
        }

        if PRIVATE_KEY_END.is_match(text) {
            return true;
        }
    }

    false
}

fn decode_json(value: &str) -> Option<Value> {
    let trimmed = value.trim_start_matches([' ', '\t', '\n', '\r', '\0', '\x0B']);

    if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
        return None;
    }

    serde_json::from_str::<Value>(value)
        .ok()
        .filter(|decoded| matches!(decoded, Value::Object(_) | Value::Array(_)))
}

fn is_sensitive_key(key: &str, keys: &[String]) -> bool {
    if key.parse::<i64>().is_ok() {
        return false;
    }

    let normalized = key.to_ascii_lowercase().replace('-', "_");

    keys.iter().any(|sensitive| normalized.contains(sensitive.as_str()))
}
