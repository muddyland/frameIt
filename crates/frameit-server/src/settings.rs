//! `GET/PATCH /api/settings`, `POST /api/settings/now-playing-token`.
//!
//! PATCH ports the legacy `update_settings` validation field by field: the
//! fields that clamped still clamp (an upgrade mustn't start rejecting values
//! the UI has always been allowed to send), the rest answer 400 naming the
//! field. Two changes: the whole body is validated before anything is written
//! (legacy committed nothing on an error either, but only by rollback), and a
//! body that isn't a JSON object is a 400 rather than silently "no changes".
//! Unknown keys are ignored, so the UI can send back what GET returned.

use axum::{Json, extract::State};
use serde_json::{Map, Value, json};
use sqlx::AssertSqlSafe;

use crate::auth::Admin;
use crate::config::hex;
use crate::error::{ApiError, ApiJson, ApiResult};
use crate::session::credential_hash;
use crate::state::AppState;

#[derive(sqlx::FromRow)]
struct SettingsRow {
    default_title_above: Option<String>,
    default_title_below: Option<String>,
    default_interval_seconds: i64,
    default_rotation: i64,
    default_content_mode: String,
    default_pinned_type: Option<String>,
    default_pinned_id: Option<i64>,
    pool_order: String,
    trailer_weight_percent: Option<i64>,
    dashboard_refresh_seconds: i64,
    signal_poll_seconds: i64,
    log_retention_days: Option<i64>,
    default_title_above_options: Option<String>,
    default_title_below_options: Option<String>,
    now_playing_token_hash: Option<String>,
    now_playing_stale_seconds: i64,
}

const COLUMNS: &str = "default_title_above, default_title_below, default_interval_seconds, \
default_rotation, default_content_mode, default_pinned_type, default_pinned_id, pool_order, \
trailer_weight_percent, dashboard_refresh_seconds, signal_poll_seconds, log_retention_days, \
default_title_above_options, default_title_below_options, now_playing_token_hash, \
now_playing_stale_seconds";

impl SettingsRow {
    /// The legacy `Settings.to_dict()` minus the dropped strict-mode switches.
    fn to_json(&self) -> Value {
        json!({
            "default_title_above": self.default_title_above.clone().unwrap_or_default(),
            "default_title_below": self.default_title_below.clone().unwrap_or_default(),
            "default_interval_seconds": self.default_interval_seconds,
            "default_rotation": self.default_rotation,
            "default_content_mode": self.default_content_mode,
            "default_pinned_type": self.default_pinned_type.clone().unwrap_or_default(),
            "default_pinned_id": self.default_pinned_id,
            "pool_order": self.pool_order,
            "trailer_weight_percent": self.trailer_weight_percent,
            "dashboard_refresh_seconds": self.dashboard_refresh_seconds,
            "signal_poll_seconds": self.signal_poll_seconds,
            "log_retention_days": self.log_retention_days,
            "default_title_above_options": self.default_title_above_options.clone().unwrap_or_default(),
            "default_title_below_options": self.default_title_below_options.clone().unwrap_or_default(),
            // Only whether a token exists, never the value (or its hash).
            "now_playing_token_set": self.now_playing_token_hash.is_some(),
            "now_playing_stale_seconds": self.now_playing_stale_seconds,
        })
    }
}

pub async fn get(_admin: Admin, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let row: SettingsRow = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM settings WHERE id = 1"
    )))
    .fetch_one(&state.db.read)
    .await?;
    Ok(Json(row.to_json()))
}

/// A validated column value.
#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Null,
    Int(i64),
    Text(String),
}

pub(crate) type Validator = fn(&Map<String, Value>, &'static str) -> Result<Field, ApiError>;

/// (JSON key = column name, validator). The column names here are the only
/// ones that can reach the UPDATE statement.
const FIELDS: &[(&str, Validator)] = &[
    ("default_title_above", |b, k| text_or_null(b, k, 255)),
    ("default_title_below", |b, k| text_or_null(b, k, 255)),
    ("default_interval_seconds", |b, k| {
        want_int(b, k, Some(10), Some(86_400), false, true)
    }),
    ("default_rotation", |b, k| {
        int_choice(b, k, &[0, 90, 180, 270])
    }),
    ("default_content_mode", |b, k| {
        str_choice(b, k, &["pool", "pinned"], false)
    }),
    ("default_pinned_type", |b, k| {
        str_choice(b, k, &["poster", "trailer"], true)
    }),
    ("default_pinned_id", |b, k| {
        want_int(b, k, Some(1), None, true, false)
    }),
    ("pool_order", |b, k| {
        str_choice(b, k, &["random", "sequential"], false)
    }),
    ("trailer_weight_percent", |b, k| {
        want_int(b, k, Some(0), Some(100), true, false)
    }),
    ("dashboard_refresh_seconds", |b, k| {
        want_int(b, k, Some(5), Some(3600), false, true)
    }),
    ("signal_poll_seconds", |b, k| {
        want_int(b, k, Some(1), Some(60), false, true)
    }),
    ("log_retention_days", |b, k| {
        want_int(b, k, Some(1), Some(3650), true, true)
    }),
    ("default_title_above_options", |b, k| {
        text_or_null(b, k, 4000)
    }),
    ("default_title_below_options", |b, k| {
        text_or_null(b, k, 4000)
    }),
    ("now_playing_stale_seconds", |b, k| {
        want_int(b, k, Some(10), Some(3600), false, true)
    }),
];

/// Validates every known key in `body`; the changes to write, in order.
pub fn validate(body: &Map<String, Value>) -> Result<Vec<(&'static str, Field)>, ApiError> {
    validate_fields(FIELDS, body)
}

/// [`validate`] for any table of fields.
pub(crate) fn validate_fields(
    fields: &[(&'static str, Validator)],
    body: &Map<String, Value>,
) -> Result<Vec<(&'static str, Field)>, ApiError> {
    fields
        .iter()
        .filter(|(k, _)| body.contains_key(*k))
        .map(|(k, f)| f(body, k).map(|v| (*k, v)))
        .collect()
}

pub async fn patch(
    _admin: Admin,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Json<Value>> {
    let Value::Object(body) = body else {
        return Err(ApiError::bad_request("body must be a JSON object"));
    };
    let changes = validate(&body)?;
    let row: SettingsRow = if changes.is_empty() {
        sqlx::query_as(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM settings WHERE id = 1"
        )))
        .fetch_one(&state.db.read)
        .await?
    } else {
        let sets: Vec<String> = changes.iter().map(|(c, _)| format!("{c} = ?")).collect();
        let sql = format!(
            "UPDATE settings SET {} WHERE id = 1 RETURNING {COLUMNS}",
            sets.join(", ")
        );
        let mut q = sqlx::query_as::<_, SettingsRow>(AssertSqlSafe(sql));
        for (_, v) in changes {
            q = match v {
                Field::Null => q.bind(None::<i64>),
                Field::Int(i) => q.bind(i),
                Field::Text(s) => q.bind(s),
            };
        }
        q.fetch_one(&state.db.write).await?
    };
    Ok(Json(row.to_json()))
}

/// Mints a new webhook token and returns it exactly once; only its sha256 is
/// kept, and the old token stops working at once. Same format as legacy
/// (`secrets.token_hex(32)`), so the HA integration's field accepts it.
pub async fn regenerate_now_playing_token(
    _admin: Admin,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(ApiError::internal)?;
    let token = hex(&raw);
    sqlx::query("UPDATE settings SET now_playing_token_hash = ? WHERE id = 1")
        .bind(credential_hash(&token))
        .execute(&state.db.write)
        .await?;
    tracing::info!("[security] now-playing token regenerated");
    Ok(Json(json!({ "token": token })))
}

// ── Ports of the legacy want_* coercions ───────────────────────────────────

fn bad(msg: String) -> ApiError {
    ApiError::bad_request(msg)
}

/// `want_str(...) or None`: null is "", not text is a 400, then trimmed and
/// length-checked in characters; empty is stored as NULL.
pub(crate) fn text_or_null(
    body: &Map<String, Value>,
    key: &str,
    max_len: usize,
) -> Result<Field, ApiError> {
    let s = match body.get(key) {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.trim(),
        Some(_) => return Err(bad(format!("'{key}' must be text"))),
    };
    if s.chars().count() > max_len {
        return Err(bad(format!("'{key}' must be at most {max_len} characters")));
    }
    Ok(if s.is_empty() {
        Field::Null
    } else {
        Field::Text(s.to_owned())
    })
}

/// Python's `int()` on what JSON can carry: integers, floats (truncated
/// toward zero), and strings of an optionally signed decimal integer. Huge
/// values saturate, which the clamping fields then clamp exactly as Python's
/// arbitrary-precision ints did.
fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|_| i64::MAX))
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        Value::String(s) => {
            let t = s.trim();
            let (neg, digits) = match t.as_bytes().first() {
                Some(b'-') => (true, &t[1..]),
                Some(b'+') => (false, &t[1..]),
                _ => (false, t),
            };
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some(match digits.parse::<i64>() {
                Ok(n) if neg => -n,
                Ok(n) => n,
                Err(_) if neg => i64::MIN,
                Err(_) => i64::MAX,
            })
        }
        _ => None,
    }
}

pub(crate) fn want_int(
    body: &Map<String, Value>,
    key: &str,
    min: Option<i64>,
    max: Option<i64>,
    allow_none: bool,
    clamp: bool,
) -> Result<Field, ApiError> {
    let v = body.get(key).unwrap_or(&Value::Null);
    if v.is_null() || v.as_str() == Some("") {
        return if allow_none {
            Ok(Field::Null)
        } else {
            Err(bad(format!("'{key}' is required")))
        };
    }
    // bool is an int subclass in Python, rejected explicitly there too.
    let Some(mut n) = (!v.is_boolean()).then(|| py_int(v)).flatten() else {
        return Err(bad(format!("'{key}' must be a number")));
    };
    if let Some(lo) = min
        && n < lo
    {
        if !clamp {
            return Err(bad(format!("'{key}' must be at least {lo}")));
        }
        n = lo;
    }
    if let Some(hi) = max
        && n > hi
    {
        if !clamp {
            return Err(bad(format!("'{key}' must be at most {hi}")));
        }
        n = hi;
    }
    Ok(Field::Int(n))
}

pub(crate) fn int_choice(
    body: &Map<String, Value>,
    key: &str,
    choices: &[i64],
) -> Result<Field, ApiError> {
    match body.get(key).and_then(Value::as_i64) {
        Some(n) if choices.contains(&n) => Ok(Field::Int(n)),
        _ => {
            let list: Vec<String> = choices.iter().map(i64::to_string).collect();
            Err(bad(format!("'{key}' must be one of: {}", list.join(", "))))
        }
    }
}

pub(crate) fn str_choice(
    body: &Map<String, Value>,
    key: &str,
    choices: &[&str],
    allow_empty: bool,
) -> Result<Field, ApiError> {
    match body.get(key) {
        None | Some(Value::Null) if allow_empty => Ok(Field::Null),
        Some(Value::String(s)) if s.is_empty() && allow_empty => Ok(Field::Null),
        Some(Value::String(s)) if choices.contains(&s.as_str()) => Ok(Field::Text(s.clone())),
        _ => Err(bad(format!(
            "'{key}' must be one of: {}",
            choices.join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(body: Value) -> Result<Vec<(&'static str, Field)>, String> {
        validate(body.as_object().unwrap()).map_err(|e| e.detail.into_owned())
    }

    #[test]
    fn python_int_coercion() {
        let n = |x: Value| py_int(&x);
        assert_eq!(n(json!(5)), Some(5));
        assert_eq!(n(json!(5.9)), Some(5));
        assert_eq!(n(json!(-0.5)), Some(0));
        assert_eq!(n(json!(" 42 ")), Some(42));
        assert_eq!(n(json!("+7")), Some(7));
        assert_eq!(n(json!("-7")), Some(-7));
        assert_eq!(n(json!("5.0")), None);
        assert_eq!(n(json!("fast")), None);
        assert_eq!(n(json!("")), None);
        assert_eq!(n(json!("99999999999999999999")), Some(i64::MAX));
        assert_eq!(n(json!(18446744073709551615u64)), Some(i64::MAX));
        assert_eq!(n(json!([1])), None);
    }

    #[test]
    fn clamping_fields_clamp_and_strict_ones_reject() {
        assert_eq!(
            v(json!({"signal_poll_seconds": 0})).unwrap(),
            vec![("signal_poll_seconds", Field::Int(1))]
        );
        assert_eq!(
            v(json!({"default_interval_seconds": "99999999999999999999"})).unwrap(),
            vec![("default_interval_seconds", Field::Int(86_400))]
        );
        assert_eq!(
            v(json!({"log_retention_days": null})).unwrap(),
            vec![("log_retention_days", Field::Null)]
        );
        assert!(
            v(json!({"trailer_weight_percent": 500}))
                .unwrap_err()
                .contains("at most 100")
        );
        assert!(
            v(json!({"default_pinned_id": 0}))
                .unwrap_err()
                .contains("at least 1")
        );
        assert!(
            v(json!({"signal_poll_seconds": true}))
                .unwrap_err()
                .contains("number")
        );
        assert!(
            v(json!({"signal_poll_seconds": null}))
                .unwrap_err()
                .contains("required")
        );
    }

    #[test]
    fn choices_and_text() {
        assert!(v(json!({"default_rotation": 45})).is_err());
        assert!(v(json!({"default_rotation": "90"})).is_err());
        assert_eq!(
            v(json!({"default_rotation": 270})).unwrap(),
            vec![("default_rotation", Field::Int(270))]
        );
        assert_eq!(
            v(json!({"default_pinned_type": ""})).unwrap(),
            vec![("default_pinned_type", Field::Null)]
        );
        assert!(v(json!({"default_content_mode": ""})).is_err());
        assert_eq!(
            v(json!({"default_title_above": "  In Cinemas "})).unwrap(),
            vec![("default_title_above", Field::Text("In Cinemas".into()))]
        );
        assert_eq!(
            v(json!({"default_title_above": null})).unwrap(),
            vec![("default_title_above", Field::Null)]
        );
        assert!(
            v(json!({"default_title_above": 42}))
                .unwrap_err()
                .contains("text")
        );
        assert!(v(json!({"default_title_above": "é".repeat(256)})).is_err());
        assert!(v(json!({"default_title_above": "é".repeat(255)})).is_ok());
    }

    #[test]
    fn one_bad_field_rejects_the_whole_patch() {
        assert!(v(json!({"default_title_above": "ok", "trailer_weight_percent": "lots"})).is_err());
        assert_eq!(
            v(json!({"unknown": 1, "now_playing_token_set": true})).unwrap(),
            vec![]
        );
    }
}
