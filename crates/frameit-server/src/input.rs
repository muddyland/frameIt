//! Reading fields of a JSON body the way the legacy `want_*` helpers did: a
//! wrong type is a 400 naming the field, never a guess.

use serde_json::{Map, Value};

use crate::error::{ApiError, ApiResult};

/// Longest title, as in legacy.
pub const MAX_TITLE: usize = 255;

pub fn object(body: Value) -> ApiResult<Map<String, Value>> {
    match body {
        Value::Object(m) => Ok(m),
        _ => Err(ApiError::bad_request("body must be a JSON object")),
    }
}

/// Trims `s` and checks its length in characters.
pub fn limited(key: &str, s: &str, max_len: usize) -> ApiResult<String> {
    let s = s.trim();
    if s.chars().count() > max_len {
        return Err(ApiError::bad_request(format!(
            "'{key}' must be at most {max_len} characters"
        )));
    }
    Ok(s.to_owned())
}

/// `None` when the field is null or missing; an empty string stays one.
pub fn opt_text(body: &Map<String, Value>, key: &str, max_len: usize) -> ApiResult<Option<String>> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => limited(key, s, max_len).map(Some),
        Some(_) => Err(ApiError::bad_request(format!("'{key}' must be text"))),
    }
}

pub fn required_text(body: &Map<String, Value>, key: &str, max_len: usize) -> ApiResult<String> {
    opt_text(body, key, max_len)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad_request(format!("'{key}' is required")))
}

/// Port of `want_bool`: also takes numbers and the usual words.
pub fn flag(body: &Map<String, Value>, key: &str) -> ApiResult<bool> {
    match body.get(key) {
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::String(s)) => Ok(matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )),
        Some(Value::Number(n)) => Ok(n.as_f64() != Some(0.0)),
        _ => Err(ApiError::bad_request(format!(
            "'{key}' must be true or false"
        ))),
    }
}
