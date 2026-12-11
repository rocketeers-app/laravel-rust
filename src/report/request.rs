//! The request data of a report. Error reporters in Laravel for Rust receive only the error, so the
//! package's middleware keeps a clone of the request's parts in the execution, and the report reads
//! them back through a rebuilt `Request`: the client's IP behind trusted proxies, decrypted cookies,
//! the session and the logged-in user all work as they did for the handler. The body is never read:
//! that would parse every upload and enforce input limits on requests that never asked for it.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use laravel::axum::body::Body;
use laravel::axum::http;
use laravel::http::Request;
use serde_json::{Map, Value};

pub const USER_TIMEOUT: Duration = Duration::from_millis(500);

/// The logged-in user's id, email and name, looked up for a report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct User {
    pub id: Option<Value>,
    pub email: Option<String>,
    pub name: Option<String>,
}

pub type UserFuture = Pin<Box<dyn Future<Output = Option<User>> + Send>>;

pub type UserResolver = Arc<dyn Fn(Request) -> UserFuture + Send + Sync>;

/// A resolver for the app's user type: its id through `Authenticatable`, its `email` and `name`
/// through its serialized form, so any user model works without implementing anything.
pub fn resolver<U>() -> UserResolver
where
    U: laravel::auth::Authenticatable + serde::Serialize,
{
    Arc::new(|request: Request| {
        Box::pin(async move {
            let user = request.user::<U>().await.ok().flatten()?;
            let serialized = serde_json::to_value(&user).unwrap_or(Value::Null);
            let text = |key: &str| serialized.get(key).and_then(Value::as_str).map(str::to_owned);

            Some(User {
                id: serde_json::to_value(user.auth_id()).ok(),
                email: text("email"),
                name: text("name"),
            })
        })
    })
}

pub fn rebuild(parts: &http::request::Parts) -> Request {
    Request::from_http(http::Request::from_parts(parts.clone(), Body::empty()))
}

/// The report fields that describe the request, keyed as `RocketeersLoggerHandler` writes them.
pub async fn fields(parts: &http::request::Parts, user: Option<&UserResolver>) -> Map<String, Value> {
    let request = rebuild(parts);
    let mut fields = Map::new();

    fields.insert("method".into(), Value::String(parts.method.as_str().to_owned()));
    fields.insert("url".into(), Value::String(request.full_url()));
    fields.insert("querystring".into(), non_empty(query(parts.uri.query())));
    fields.insert("referrer".into(), header(parts, http::header::REFERER));
    fields.insert("headers".into(), Value::Object(headers(&parts.headers)));
    fields.insert("cookies".into(), Value::Object(cookies(&request)));
    fields.insert("files".into(), Value::Array(Vec::new()));
    fields.insert("inputs".into(), non_empty(query(parts.uri.query())));
    fields.insert(
        "sessions".into(),
        request
            .session()
            .map(|session| Value::Object(session.all()))
            .unwrap_or(Value::Null),
    );
    fields.insert("user_agent".into(), header(parts, http::header::USER_AGENT));
    fields.insert("ip_address".into(), Value::String(request.ip().to_string()));

    let user = match user {
        Some(resolve) => laravel::task::timeout(USER_TIMEOUT, resolve(rebuild(parts)))
            .await
            .ok()
            .flatten(),
        None => None,
    }
    .unwrap_or_default();

    fields.insert("user_id".into(), user.id.unwrap_or(Value::Null));
    fields.insert("user_email".into(), user.email.map_or(Value::Null, Value::String));
    fields.insert("user_name".into(), user.name.map_or(Value::Null, Value::String));

    fields
}

fn header(parts: &http::request::Parts, name: http::header::HeaderName) -> Value {
    parts
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map_or(Value::Null, |value| Value::String(value.to_owned()))
}

fn headers(headers: &http::HeaderMap) -> Map<String, Value> {
    let mut all = Map::new();

    for name in headers.keys() {
        let values = headers
            .get_all(name)
            .iter()
            .map(|value| Value::String(String::from_utf8_lossy(value.as_bytes()).into_owned()))
            .collect();

        all.insert(name.as_str().to_owned(), Value::Array(values));
    }

    all
}

fn cookies(request: &Request) -> Map<String, Value> {
    let names: Vec<String> = request
        .header(http::header::COOKIE)
        .unwrap_or_default()
        .split(';')
        .filter_map(|pair| pair.split_once('=').map(|(name, _)| name.trim().to_owned()))
        .filter(|name| !name.is_empty())
        .collect();

    names
        .into_iter()
        .map(|name| {
            let value = request.cookie(&name).map_or(Value::Null, Value::String);

            (name, value)
        })
        .collect()
}

/// A flat query string map; repeated keys keep their last value, as PHP's parsing does.
pub fn query(query: Option<&str>) -> Map<String, Value> {
    query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));

            (decode(key), Value::String(decode(value)))
        })
        .filter(|(key, _)| !key.is_empty())
        .collect()
}

fn non_empty(map: Map<String, Value>) -> Value {
    if map.is_empty() {
        Value::Null
    } else {
        Value::Object(map)
    }
}

fn decode(component: &str) -> String {
    let bytes = component.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' if index + 2 < bytes.len() => {
                match u8::from_str_radix(std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("zz"), 16) {
                    Ok(byte) => {
                        decoded.push(byte);
                        index += 2;
                    }
                    Err(_) => decoded.push(b'%'),
                }
            }
            byte => decoded.push(byte),
        }

        index += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_query_string_like_php() {
        let parsed = query(Some(
            "code=abc%2F1&page=2&name=Taylor+Otwell&page=3&flag&=x&bad=%zz&end=%2",
        ));

        assert_eq!(parsed["code"], "abc/1");
        assert_eq!(parsed["page"], "3");
        assert_eq!(parsed["name"], "Taylor Otwell");
        assert_eq!(parsed["flag"], "");
        assert_eq!(parsed["bad"], "%zz");
        assert_eq!(parsed["end"], "%2");
        assert!(!parsed.contains_key(""));
    }
}
