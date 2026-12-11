//! Turns an error into the frames the Rocketeers error page shows, in the shape PHP's `StackTrace`
//! writes: the throw site first, each frame with its function, the code around its line and whether it
//! lies in the application. A Rust error carries its location (`file:line`), or a panic's in its
//! message; a full backtrace only exists when the app runs with `RUST_LIB_BACKTRACE`/`RUST_BACKTRACE`.
//! Code snippets come from the release's own source files, which a deploy keeps next to `bin/app`.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

pub const SNIPPET_RADIUS: usize = 14;
pub const MAX_LINE_LENGTH: usize = 250;
pub const MAX_BYTES: usize = 524_288;
pub const MAX_FRAMES: usize = 50;

static PANIC_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^panic at (.+?):(\d+):\d+: ").expect("valid panic pattern"));

static BACKTRACE_AT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*at (.+?):(\d+)(?::\d+)?$").expect("valid backtrace pattern"));

static BACKTRACE_FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\d+: (.+)$").expect("valid backtrace pattern"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub file: Option<String>,
    pub line: Option<u32>,
    pub function: Option<String>,
}

/// Where the error was raised: its location, or a panic's location parsed from its message.
pub fn origin(error: &laravel::Error) -> Option<(String, u32)> {
    if let Some(location) = error.location() {
        return Some((location.file().to_owned(), location.line()));
    }

    let message = error.to_string();
    let captures = PANIC_LOCATION.captures(&message)?;

    Some((captures[1].to_owned(), captures[2].parse().ok()?))
}

/// The frames to report: the origin first, then a captured backtrace's frames.
pub fn frames(error: &laravel::Error) -> Vec<Frame> {
    let mut frames = Vec::new();

    if let Some((file, line)) = origin(error) {
        frames.push(Frame {
            file: Some(file),
            line: Some(line),
            function: None,
        });
    }

    if let Some(backtrace) = error.backtrace()
        && backtrace.status() == std::backtrace::BacktraceStatus::Captured
    {
        frames.extend(parse_backtrace(&backtrace.to_string()));
    }

    frames.dedup_by(|later, earlier| later.file == earlier.file && later.line == earlier.line);
    frames.truncate(MAX_FRAMES);

    frames
}

/// Reads `std::backtrace::Backtrace`'s display form: `N: function` lines, each followed by an
/// optional `at file:line:column` line.
pub fn parse_backtrace(text: &str) -> Vec<Frame> {
    let mut frames: Vec<Frame> = Vec::new();

    for line in text.lines() {
        if let Some(captures) = BACKTRACE_FUNCTION.captures(line) {
            frames.push(Frame {
                file: None,
                line: None,
                function: Some(captures[1].trim().to_owned()),
            });
        } else if let Some(captures) = BACKTRACE_AT.captures(line)
            && let Some(frame) = frames.last_mut()
            && frame.file.is_none()
        {
            frame.file = Some(captures[1].to_owned());
            frame.line = captures[2].parse().ok();
        }
    }

    frames.retain(|frame| frame.file.is_some());

    frames
}

/// The frames as report JSON, with code snippets for application frames read from `base_path`.
pub fn to_json(frames: &[Frame], base_path: &Path) -> Value {
    let mut budget = MAX_BYTES;
    let base = std::fs::canonicalize(base_path).unwrap_or_else(|_| base_path.to_path_buf());

    let frames = frames
        .iter()
        .map(|frame| {
            let relative = frame.file.as_deref().map(|file| relative(file, &base));
            let application = relative.as_deref().is_some_and(is_application_file);
            let snippet = match (&relative, frame.line, application) {
                (Some(file), Some(line), true) => snippet(&base.join(file), line, &mut budget),
                _ => None,
            };

            json!({
                "file": relative,
                "line": frame.line,
                "class": null,
                "function": frame.function,
                "type": null,
                "application_frame": application,
                "code_snippet": snippet,
            })
        })
        .collect();

    Value::Array(frames)
}

fn relative(file: &str, base: &Path) -> String {
    let path = PathBuf::from(file);

    path.strip_prefix(base)
        .map(|stripped| stripped.to_string_lossy().into_owned())
        .unwrap_or_else(|_| file.to_owned())
}

/// A frame of the app itself rather than of a dependency or the standard library.
fn is_application_file(file: &str) -> bool {
    !file.starts_with('/')
        && !file.starts_with("/rustc/")
        && !file.contains(".cargo/registry")
        && !file.contains(".cargo/git")
        && !file.starts_with("library/")
}

fn snippet(file: &Path, line: u32, budget: &mut usize) -> Option<Value> {
    let source = std::fs::read_to_string(file).ok()?;
    let line = line as usize;
    let first = line.saturating_sub(SNIPPET_RADIUS).max(1);
    let mut lines = Map::new();

    for (index, text) in source.lines().enumerate().skip(first - 1).take(SNIPPET_RADIUS * 2 + 1) {
        let text: String = text.chars().take(MAX_LINE_LENGTH).collect();

        if text.len() > *budget {
            break;
        }

        *budget -= text.len();
        lines.insert((index + 1).to_string(), Value::String(text));
    }

    (!lines.is_empty()).then_some(Value::Object(lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_std_backtrace() {
        let text = "   0: app::http::handlers::orders::show\n             at ./src/http/handlers/orders.rs:42:31\n   1: core::ops::function::FnOnce::call_once\n             at /rustc/abc/library/core/src/ops/function.rs:250:5\n   2: no_location\n";

        assert_eq!(
            parse_backtrace(text),
            vec![
                Frame {
                    file: Some("./src/http/handlers/orders.rs".to_owned()),
                    line: Some(42),
                    function: Some("app::http::handlers::orders::show".to_owned()),
                },
                Frame {
                    file: Some("/rustc/abc/library/core/src/ops/function.rs".to_owned()),
                    line: Some(250),
                    function: Some("core::ops::function::FnOnce::call_once".to_owned()),
                },
            ]
        );
    }

    #[test]
    fn tells_application_files_from_dependencies() {
        assert!(is_application_file("src/http/handlers/orders.rs"));
        assert!(!is_application_file("/home/rocketeer/.cargo/registry/src/x/lib.rs"));
        assert!(!is_application_file("/rustc/abc/library/core/src/ops/function.rs"));
    }

    #[test]
    fn reads_a_snippet_around_the_line_within_the_budget() {
        let directory = std::env::temp_dir().join(format!("rocketeers-trace-{}", crate::support::uuid::v4()));
        std::fs::create_dir_all(directory.join("src")).expect("directory");
        let source: String = (1..=40).map(|line| format!("line {line}\n")).collect();
        std::fs::write(directory.join("src/lib.rs"), source).expect("source");

        let frames = [Frame {
            file: Some("src/lib.rs".to_owned()),
            line: Some(20),
            function: None,
        }];
        let json = to_json(&frames, &directory);
        let snippet = json[0]["code_snippet"].as_object().expect("snippet");

        assert_eq!(snippet.len(), 29);
        assert_eq!(snippet["20"], "line 20");
        assert_eq!(snippet.keys().next().map(String::as_str), Some("6"));
        assert_eq!(json[0]["application_frame"], true);

        std::fs::remove_dir_all(directory).ok();
    }
}
