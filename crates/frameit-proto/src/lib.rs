//! The agent <-> server protocol (Contract 1 in dev-projects/frameit#1).
//!
//! One crate shared by both sides so the message and method types, and the
//! checks on them, can't drift: the server validates a request before it
//! forwards it, and the agent validates it again before it runs anything,
//! with the same code. Contract changes land here first.
//!
//! The wire format is JSON text frames tagged by `type`. A `request` carries
//! its method name and params untyped ([`Request`]); [`Call::parse`] turns them
//! into a typed, validated [`Call`]. Keeping the two steps apart is what lets
//! the agent answer `unknown_method` or `bad_params` for the right request id
//! instead of failing to parse the whole frame.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// The protocol version both sides speak (`hello.protocol`, `enroll.protocol`).
pub const PROTOCOL: u32 = 1;

/// WebSocket close code for a rejected agent credential.
pub const CLOSE_CREDENTIAL_REJECTED: u16 = 4401;

/// WebSocket close code for a connection that a newer one from the same
/// agent has replaced.
pub const CLOSE_REPLACED: u16 = 4409;

/// The largest agent binary an `agent.update` may announce or download.
pub const MAX_AGENT_SIZE: u64 = 32 * 1024 * 1024;

/// The services `system.service_restart` may touch. Matches the sudoers rules.
pub const SERVICES: [ServiceName; 2] = [ServiceName::FrameitAgent, ServiceName::FrameitUi];

// ── Messages ────────────────────────────────────────────────────────────────

/// Agent -> server frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    Hello(Hello),
    Heartbeat(Heartbeat),
    Stream(StreamFrame),
    Response(Response),
    /// Any `type` this version doesn't know. The contract says to ignore it.
    #[serde(other, skip_serializing)]
    Unknown,
}

/// Server -> agent frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome(Welcome),
    Request(Request),
    Cancel(Cancel),
    /// Any `type` this version doesn't know. The contract says to ignore it.
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub agent_id: Uuid,
    pub version: String,
    pub arch: Arch,
    pub hostname: String,
    pub os: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub frame_id: i64,
    pub kiosk_url: String,
    pub heartbeat_seconds: u64,
}

impl Welcome {
    /// The kiosk URL ends up as one line in a file the kiosk script hands to
    /// Chromium, so it must be one http(s) URL with no control characters (a
    /// newline would smuggle a second line into the file). The heartbeat must
    /// be sane: 0 would spin the agent.
    pub fn validate(&self) -> Result<(), ParamError> {
        if self.kiosk_url.is_empty() || self.kiosk_url.len() > 4096 {
            return Err(ParamError::new("kiosk_url must be 1-4096 bytes"));
        }
        if self
            .kiosk_url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(ParamError::new(
                "kiosk_url must not contain whitespace or control characters",
            ));
        }
        let url = url::Url::parse(&self.kiosk_url)
            .map_err(|_| ParamError::new("kiosk_url is not a URL"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err(ParamError::new("kiosk_url must be an http(s) URL"));
        }
        if !(1..=3600).contains(&self.heartbeat_seconds) {
            return Err(ParamError::new("heartbeat_seconds must be 1-3600"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Heartbeat {
    pub uptime_seconds: u64,
}

/// One line of output from a streaming method, newline included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamFrame {
    pub id: Uuid,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cancel {
    pub id: Uuid,
}

/// A request as it is on the wire: the method and params are not interpreted
/// until [`Call::parse`], so a bad method or bad params still get a response
/// for this id.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: Uuid,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl Request {
    /// A request with a fresh id for an already validated call.
    pub fn new(call: &Call) -> Self {
        Self {
            id: Uuid::new_v4(),
            method: call.method().as_str().to_owned(),
            params: call.to_params(),
        }
    }
}

// Params may hold a Wi-Fi passphrase: never print them.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("id", &self.id)
            .field("method", &self.method)
            .field("params", &"<redacted>")
            .finish()
    }
}

/// `{"ok": true, "result": ...}` or `{"ok": false, "error": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: Uuid,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

impl Response {
    pub fn success<T: Serialize>(id: Uuid, result: &T) -> Self {
        // Serialising the plain result structs below can't fail (no maps with
        // non-string keys); a failure would be a bug, reported as such.
        match serde_json::to_value(result) {
            Ok(v) => Self {
                id,
                ok: true,
                result: Some(v),
                error: None,
            },
            Err(e) => Self::failure(id, ErrorCode::Failed, format!("cannot encode result: {e}")),
        }
    }

    pub fn failure(id: Uuid, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(ErrorBody {
                code,
                message: message.into(),
            }),
        }
    }

    /// The result, or the error. A frame that says `ok` without a result, or
    /// fails without an error body, is reported as `failed`.
    pub fn into_result(self) -> Result<Value, ErrorBody> {
        match (self.ok, self.result, self.error) {
            (true, Some(v), _) => Ok(v),
            (false, _, Some(e)) => Err(e),
            _ => Err(ErrorBody {
                code: ErrorCode::Failed,
                message: "malformed response".into(),
            }),
        }
    }

    /// The result decoded as method `P`'s result type.
    pub fn into_typed<P: Params>(self) -> Result<P::Result, ErrorBody> {
        let v = self.into_result()?;
        serde_json::from_value(v).map_err(|e| ErrorBody {
            code: ErrorCode::Failed,
            message: format!("unexpected result shape: {e}"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadParams,
    UnknownMethod,
    Failed,
    Timeout,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    Amd64,
    Arm64,
    Arm,
}

impl Arch {
    pub const ALL: [Arch; 3] = [Arch::Amd64, Arch::Arm64, Arch::Arm];

    pub fn as_str(self) -> &'static str {
        match self {
            Arch::Amd64 => "amd64",
            Arch::Arm64 => "arm64",
            Arch::Arm => "arm",
        }
    }

    /// The key in the release manifest's `files`.
    pub fn platform(self) -> &'static str {
        match self {
            Arch::Amd64 => "linux/amd64",
            Arch::Arm64 => "linux/arm64",
            Arch::Arm => "linux/arm",
        }
    }
}

// ── Enroll and auth ─────────────────────────────────────────────────────────

/// `POST /api/agents/enroll` body.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollRequest {
    pub token: String,
    pub hostname: String,
    pub arch: Arch,
    pub version: String,
}

impl EnrollRequest {
    pub fn validate(&self) -> Result<(), ParamError> {
        if !is_hex(&self.token, 64) {
            return Err(ParamError::new("token must be 64 hex characters"));
        }
        check_text("hostname", &self.hostname, 1, 255)?;
        check_version(&self.version)
    }
}

impl fmt::Debug for EnrollRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollRequest")
            .field("token", &"<redacted>")
            .field("hostname", &self.hostname)
            .field("arch", &self.arch)
            .field("version", &self.version)
            .finish()
    }
}

/// `200` answer to an enroll.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct EnrollResponse {
    pub agent_id: Uuid,
    pub frame_id: i64,
    pub secret: String,
    pub protocol: u32,
}

impl EnrollResponse {
    /// The secret goes into an `Authorization` header and a file, so the agent
    /// checks its shape before storing it.
    pub fn validate(&self) -> Result<(), ParamError> {
        if !is_secret(&self.secret) {
            return Err(ParamError::new("secret must be 43 base64url characters"));
        }
        if self.protocol != PROTOCOL {
            return Err(ParamError::new(format!(
                "server speaks protocol {}, this agent speaks {PROTOCOL}",
                self.protocol
            )));
        }
        if self.frame_id <= 0 {
            return Err(ParamError::new("frame_id must be positive"));
        }
        Ok(())
    }
}

impl fmt::Debug for EnrollResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollResponse")
            .field("agent_id", &self.agent_id)
            .field("frame_id", &self.frame_id)
            .field("secret", &"<redacted>")
            .field("protocol", &self.protocol)
            .finish()
    }
}

/// The `{"detail": ...}` body of an HTTP error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub detail: String,
}

/// `<agent_id>.<secret>`, the bearer value on `GET /api/agents/ws`.
pub fn agent_bearer(agent_id: &Uuid, secret: &str) -> String {
    format!("{}.{secret}", agent_id.hyphenated())
}

/// Splits a bearer value from [`agent_bearer`]. `None` unless both halves have
/// the right shape, so the server can refuse before it touches the database.
pub fn parse_agent_bearer(value: &str) -> Option<(Uuid, &str)> {
    let (id, secret) = value.split_once('.')?;
    let id = Uuid::try_parse(id).ok()?;
    is_secret(secret).then_some((id, secret))
}

/// 43 base64url characters: 32 random bytes without padding.
pub fn is_secret(s: &str) -> bool {
    s.len() == 43
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// ── Release manifest ────────────────────────────────────────────────────────

/// `GET /api/agents/releases/manifest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    /// Keyed by [`Arch::platform`].
    pub files: BTreeMap<String, ReleaseFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseFile {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

// ── Methods ─────────────────────────────────────────────────────────────────

/// Every method either side will ever send or run. The server never forwards
/// a name that isn't here, and the agent answers `unknown_method` to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Method {
    #[serde(rename = "system.info")]
    SystemInfo,
    #[serde(rename = "system.reboot")]
    SystemReboot,
    #[serde(rename = "system.services")]
    SystemServices,
    #[serde(rename = "system.service_restart")]
    SystemServiceRestart,
    #[serde(rename = "apt.update")]
    AptUpdate,
    #[serde(rename = "apt.upgrade")]
    AptUpgrade,
    #[serde(rename = "network.status")]
    NetworkStatus,
    #[serde(rename = "wifi.scan")]
    WifiScan,
    #[serde(rename = "wifi.connect")]
    WifiConnect,
    #[serde(rename = "display.status")]
    DisplayStatus,
    #[serde(rename = "display.set")]
    DisplaySet,
    #[serde(rename = "kiosk.reload")]
    KioskReload,
    #[serde(rename = "agent.update")]
    AgentUpdate,
}

impl Method {
    pub const ALL: [Method; 13] = [
        Method::SystemInfo,
        Method::SystemReboot,
        Method::SystemServices,
        Method::SystemServiceRestart,
        Method::AptUpdate,
        Method::AptUpgrade,
        Method::NetworkStatus,
        Method::WifiScan,
        Method::WifiConnect,
        Method::DisplayStatus,
        Method::DisplaySet,
        Method::KioskReload,
        Method::AgentUpdate,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Method::SystemInfo => "system.info",
            Method::SystemReboot => "system.reboot",
            Method::SystemServices => "system.services",
            Method::SystemServiceRestart => "system.service_restart",
            Method::AptUpdate => "apt.update",
            Method::AptUpgrade => "apt.upgrade",
            Method::NetworkStatus => "network.status",
            Method::WifiScan => "wifi.scan",
            Method::WifiConnect => "wifi.connect",
            Method::DisplayStatus => "display.status",
            Method::DisplaySet => "display.set",
            Method::KioskReload => "kiosk.reload",
            Method::AgentUpdate => "agent.update",
        }
    }

    pub fn from_name(name: &str) -> Option<Method> {
        Method::ALL.into_iter().find(|m| m.as_str() == name)
    }

    /// Methods that send `stream` frames before their response.
    pub fn is_streaming(self) -> bool {
        matches!(self, Method::AptUpdate | Method::AptUpgrade)
    }

    /// The `apt.*` methods, of which an agent runs at most one at a time.
    pub fn is_apt(self) -> bool {
        matches!(self, Method::AptUpdate | Method::AptUpgrade)
    }

    /// How long the server waits for the response.
    pub fn server_timeout(self) -> Duration {
        if self.is_streaming() {
            Duration::from_secs(2 * 60 * 60)
        } else if self == Method::WifiConnect {
            Duration::from_secs(60)
        } else {
            Duration::from_secs(30)
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A params type, with the method it belongs to and that method's result type.
pub trait Params: Serialize + DeserializeOwned + fmt::Debug {
    const METHOD: Method;
    type Result: Serialize + DeserializeOwned + fmt::Debug + PartialEq;

    /// Checks beyond the types. Runs on the server before forwarding and on
    /// the agent before anything executes.
    fn validate(&self) -> Result<(), ParamError> {
        Ok(())
    }
}

/// Params that failed validation. The message never quotes the value: it may
/// be a Wi-Fi passphrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamError(pub String);

impl ParamError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for ParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParamError {}

/// Params structs for methods that take none: `{}`, `null` or no `params`.
macro_rules! no_params {
    ($($name:ident => $method:ident, $result:ty;)*) => {$(
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {}

        impl Params for $name {
            const METHOD: Method = Method::$method;
            type Result = $result;
        }
    )*};
}

no_params! {
    SystemInfoParams => SystemInfo, SystemInfoResult;
    SystemRebootParams => SystemReboot, MessageResult;
    SystemServicesParams => SystemServices, ServicesResult;
    AptUpdateParams => AptUpdate, AptResult;
    AptUpgradeParams => AptUpgrade, AptResult;
    NetworkStatusParams => NetworkStatus, NetworkStatusResult;
    WifiScanParams => WifiScan, WifiScanResult;
    DisplayStatusParams => DisplayStatus, DisplayResult;
    KioskReloadParams => KioskReload, KioskReloadResult;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServiceName {
    #[serde(rename = "frameit-agent")]
    FrameitAgent,
    #[serde(rename = "frameit-ui")]
    FrameitUi,
}

impl ServiceName {
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceName::FrameitAgent => "frameit-agent",
            ServiceName::FrameitUi => "frameit-ui",
        }
    }
}

/// `system.service_restart`. The service is an enum, so a name outside the
/// allowlist fails to deserialize: there is no string to smuggle through.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceRestartParams {
    pub name: ServiceName,
}

impl Params for ServiceRestartParams {
    const METHOD: Method = Method::SystemServiceRestart;
    type Result = ServiceRestartResult;

    fn validate(&self) -> Result<(), ParamError> {
        if SERVICES.contains(&self.name) {
            Ok(())
        } else {
            Err(ParamError::new("unknown service"))
        }
    }
}

/// `wifi.connect`. The passphrase goes to the helper on stdin, never on argv.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WifiConnectParams {
    pub ssid: String,
    #[serde(default)]
    pub psk: String,
}

impl fmt::Debug for WifiConnectParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WifiConnectParams")
            .field("ssid", &self.ssid)
            .field("psk", &"<redacted>")
            .finish()
    }
}

impl Params for WifiConnectParams {
    const METHOD: Method = Method::WifiConnect;
    type Result = WifiConnectResult;

    /// SSID 1-32 printable characters, and at most 32 bytes because 802.11
    /// can't carry more; PSK 0-63 printable characters (0 = open network).
    /// Printable excludes control characters, so neither can carry a newline
    /// into the helper's one-line stdin.
    fn validate(&self) -> Result<(), ParamError> {
        check_text("ssid", &self.ssid, 1, 32)?;
        if self.ssid.len() > 32 {
            return Err(ParamError::new("ssid must be at most 32 bytes"));
        }
        check_text("psk", &self.psk, 0, 63)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplaySetParams {
    pub on: bool,
}

impl Params for DisplaySetParams {
    const METHOD: Method = Method::DisplaySet;
    type Result = DisplayResult;
}

/// `agent.update`: where to fetch the new binary and what it must hash to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentUpdateParams {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

impl Params for AgentUpdateParams {
    const METHOD: Method = Method::AgentUpdate;
    type Result = MessageResult;

    /// The URL must be a path (`/api/...`): no scheme, no `//host`, so the
    /// agent only ever downloads from the server it enrolled with. The agent
    /// checks the joined URL's origin again before fetching.
    fn validate(&self) -> Result<(), ParamError> {
        check_version(&self.version)?;
        if !is_update_path(&self.url) {
            return Err(ParamError::new(
                "url must be an absolute path on the server",
            ));
        }
        if !is_hex(&self.sha256, 64) {
            return Err(ParamError::new("sha256 must be 64 hex characters"));
        }
        if self.size == 0 || self.size > MAX_AGENT_SIZE {
            return Err(ParamError::new(format!(
                "size must be 1-{MAX_AGENT_SIZE} bytes"
            )));
        }
        Ok(())
    }
}

// ── Results ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemInfoResult {
    pub hostname: String,
    pub uptime_seconds: u64,
    pub cpu_percent: f64,
    pub ram_percent: f64,
    pub disk_percent: f64,
    /// °C, or `null` when the board has no thermal zone.
    pub cpu_temp: Option<f64>,
    pub version: String,
    pub arch: Arch,
    pub os: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageResult {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServicesResult {
    #[serde(rename = "frameit-agent")]
    pub frameit_agent: bool,
    #[serde(rename = "frameit-ui")]
    pub frameit_ui: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceRestartResult {
    pub ok: bool,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AptResult {
    /// The process's exit code; 128 + signal if a signal ended it.
    pub exit_code: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkStatusResult {
    pub hostname: String,
    pub interfaces: Vec<Interface>,
    pub ssid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Interface {
    pub name: String,
    pub ip: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WifiScanResult {
    pub networks: Vec<WifiNetwork>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WifiNetwork {
    pub ssid: String,
    /// 0-100, as nmcli reports it.
    pub signal: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WifiConnectResult {
    pub ok: bool,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayResult {
    pub on: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KioskReloadResult {
    pub ok: bool,
}

// ── Calls ───────────────────────────────────────────────────────────────────

/// A typed, validated request body.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    SystemInfo(SystemInfoParams),
    SystemReboot(SystemRebootParams),
    SystemServices(SystemServicesParams),
    SystemServiceRestart(ServiceRestartParams),
    AptUpdate(AptUpdateParams),
    AptUpgrade(AptUpgradeParams),
    NetworkStatus(NetworkStatusParams),
    WifiScan(WifiScanParams),
    WifiConnect(WifiConnectParams),
    DisplayStatus(DisplayStatusParams),
    DisplaySet(DisplaySetParams),
    KioskReload(KioskReloadParams),
    AgentUpdate(AgentUpdateParams),
}

/// Why a method name and params didn't make a [`Call`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    UnknownMethod,
    BadParams(String),
}

impl CallError {
    pub fn code(&self) -> ErrorCode {
        match self {
            CallError::UnknownMethod => ErrorCode::UnknownMethod,
            CallError::BadParams(_) => ErrorCode::BadParams,
        }
    }

    pub fn message(&self) -> String {
        match self {
            CallError::UnknownMethod => "unknown method".into(),
            CallError::BadParams(m) => m.clone(),
        }
    }
}

fn typed<P: Params>(params: Value) -> Result<P, CallError> {
    // A missing `params` arrives as null; methods without params take `{}`.
    let params = if params.is_null() {
        Value::Object(Default::default())
    } else {
        params
    };
    let p: P =
        serde_json::from_value(params).map_err(|e| CallError::BadParams(param_error_text(&e)))?;
    p.validate().map_err(|e| CallError::BadParams(e.0))?;
    Ok(p)
}

/// serde_json quotes offending values in some messages ("invalid type:
/// string ..."). Params may hold a passphrase, so only the kind of error and
/// the field are kept.
fn param_error_text(e: &serde_json::Error) -> String {
    let msg = e.to_string();
    if msg.starts_with("unknown field")
        || msg.starts_with("missing field")
        || msg.starts_with("unknown variant")
    {
        // These name the field or the expected variants, not the value.
        msg.split(", expected").next().unwrap_or(&msg).to_owned()
    } else {
        "params have the wrong shape".to_owned()
    }
}

impl Call {
    /// The method name and params from a request, typed and validated.
    pub fn parse(method: &str, params: Value) -> Result<Call, CallError> {
        let m = Method::from_name(method).ok_or(CallError::UnknownMethod)?;
        Ok(match m {
            Method::SystemInfo => Call::SystemInfo(typed(params)?),
            Method::SystemReboot => Call::SystemReboot(typed(params)?),
            Method::SystemServices => Call::SystemServices(typed(params)?),
            Method::SystemServiceRestart => Call::SystemServiceRestart(typed(params)?),
            Method::AptUpdate => Call::AptUpdate(typed(params)?),
            Method::AptUpgrade => Call::AptUpgrade(typed(params)?),
            Method::NetworkStatus => Call::NetworkStatus(typed(params)?),
            Method::WifiScan => Call::WifiScan(typed(params)?),
            Method::WifiConnect => Call::WifiConnect(typed(params)?),
            Method::DisplayStatus => Call::DisplayStatus(typed(params)?),
            Method::DisplaySet => Call::DisplaySet(typed(params)?),
            Method::KioskReload => Call::KioskReload(typed(params)?),
            Method::AgentUpdate => Call::AgentUpdate(typed(params)?),
        })
    }

    pub fn method(&self) -> Method {
        match self {
            Call::SystemInfo(_) => Method::SystemInfo,
            Call::SystemReboot(_) => Method::SystemReboot,
            Call::SystemServices(_) => Method::SystemServices,
            Call::SystemServiceRestart(_) => Method::SystemServiceRestart,
            Call::AptUpdate(_) => Method::AptUpdate,
            Call::AptUpgrade(_) => Method::AptUpgrade,
            Call::NetworkStatus(_) => Method::NetworkStatus,
            Call::WifiScan(_) => Method::WifiScan,
            Call::WifiConnect(_) => Method::WifiConnect,
            Call::DisplayStatus(_) => Method::DisplayStatus,
            Call::DisplaySet(_) => Method::DisplaySet,
            Call::KioskReload(_) => Method::KioskReload,
            Call::AgentUpdate(_) => Method::AgentUpdate,
        }
    }

    pub fn validate(&self) -> Result<(), ParamError> {
        match self {
            Call::SystemInfo(p) => p.validate(),
            Call::SystemReboot(p) => p.validate(),
            Call::SystemServices(p) => p.validate(),
            Call::SystemServiceRestart(p) => p.validate(),
            Call::AptUpdate(p) => p.validate(),
            Call::AptUpgrade(p) => p.validate(),
            Call::NetworkStatus(p) => p.validate(),
            Call::WifiScan(p) => p.validate(),
            Call::WifiConnect(p) => p.validate(),
            Call::DisplayStatus(p) => p.validate(),
            Call::DisplaySet(p) => p.validate(),
            Call::KioskReload(p) => p.validate(),
            Call::AgentUpdate(p) => p.validate(),
        }
    }

    /// The params as they go on the wire.
    pub fn to_params(&self) -> Value {
        let v = match self {
            Call::SystemInfo(p) => serde_json::to_value(p),
            Call::SystemReboot(p) => serde_json::to_value(p),
            Call::SystemServices(p) => serde_json::to_value(p),
            Call::SystemServiceRestart(p) => serde_json::to_value(p),
            Call::AptUpdate(p) => serde_json::to_value(p),
            Call::AptUpgrade(p) => serde_json::to_value(p),
            Call::NetworkStatus(p) => serde_json::to_value(p),
            Call::WifiScan(p) => serde_json::to_value(p),
            Call::WifiConnect(p) => serde_json::to_value(p),
            Call::DisplayStatus(p) => serde_json::to_value(p),
            Call::DisplaySet(p) => serde_json::to_value(p),
            Call::KioskReload(p) => serde_json::to_value(p),
            Call::AgentUpdate(p) => serde_json::to_value(p),
        };
        // Plain structs of strings, bools and integers always serialise.
        v.unwrap_or(Value::Null)
    }
}

// ── Shared checks ───────────────────────────────────────────────────────────

/// Printable, close to Python's `str.isprintable` (which the legacy agent
/// used): no control characters and no invisible formatting, bidi-override
/// or line/paragraph separator characters. Ordinary spaces are allowed (SSIDs
/// have them).
pub fn is_printable(c: char) -> bool {
    !c.is_control()
        && !matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

fn check_text(field: &str, value: &str, min: usize, max: usize) -> Result<(), ParamError> {
    let n = value.chars().count();
    if n < min || n > max {
        return Err(ParamError::new(format!(
            "{field} must be {min}-{max} characters"
        )));
    }
    if !value.chars().all(is_printable) {
        return Err(ParamError::new(format!(
            "{field} must be printable characters only"
        )));
    }
    Ok(())
}

/// Versions look like `2.0.0-dev+abc1234`.
fn check_version(v: &str) -> Result<(), ParamError> {
    let ok = !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(ParamError::new(
            "version must be 1-64 characters of [0-9A-Za-z.+-]",
        ))
    }
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// An origin-relative path: starts with exactly one `/` (`//host` would name
/// another origin), no backslash (some parsers treat it as `/`), no `..`
/// segment, and only URL-safe printable ASCII. No query or fragment.
fn is_update_path(p: &str) -> bool {
    p.len() <= 512
        && p.starts_with('/')
        && !p.starts_with("//")
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_' | b'~'))
        && !p.split('/').any(|seg| seg == ".." || seg == ".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn method_names_round_trip() {
        for m in Method::ALL {
            assert_eq!(Method::from_name(m.as_str()), Some(m));
            assert_eq!(serde_json::to_value(m).unwrap(), json!(m.as_str()));
        }
        assert_eq!(Method::from_name("system.shell"), None);
    }

    #[test]
    fn timeouts_follow_the_contract() {
        assert_eq!(Method::SystemInfo.server_timeout(), Duration::from_secs(30));
        assert_eq!(
            Method::WifiConnect.server_timeout(),
            Duration::from_secs(60)
        );
        assert_eq!(
            Method::AptUpgrade.server_timeout(),
            Duration::from_secs(7200)
        );
    }

    #[test]
    fn unknown_method_and_bad_params() {
        assert_eq!(
            Call::parse("nope", json!({})),
            Err(CallError::UnknownMethod)
        );
        assert!(matches!(
            Call::parse("system.service_restart", json!({"name": "ssh"})),
            Err(CallError::BadParams(_))
        ));
        assert!(matches!(
            Call::parse("system.info", json!({"extra": 1})),
            Err(CallError::BadParams(_))
        ));
        assert!(Call::parse("system.info", Value::Null).is_ok());
        assert!(Call::parse("system.info", json!({})).is_ok());
    }

    #[test]
    fn wifi_limits() {
        let ok = |ssid: &str, psk: &str| {
            Call::parse("wifi.connect", json!({"ssid": ssid, "psk": psk})).is_ok()
        };
        assert!(ok("Home", ""));
        assert!(ok(&"s".repeat(32), &"p".repeat(63)));
        assert!(ok("Café 5G", "pässwörd"));
        assert!(!ok("", "x"));
        assert!(!ok(&"s".repeat(33), ""));
        assert!(!ok(&"é".repeat(17), ""), "34 bytes");
        assert!(!ok("Home", &"p".repeat(64)));
        assert!(!ok("Ho\nme", ""));
        assert!(!ok("Home", "pass\nword"));
        assert!(!ok("Home", "pass\u{0}"));
        assert!(!ok("Home\u{202E}", ""));
        // psk may be left out for an open network.
        assert!(Call::parse("wifi.connect", json!({"ssid": "Cafe"})).is_ok());
    }

    #[test]
    fn bad_params_never_echo_the_psk() {
        let secret = "hunter2-very-secret";
        for params in [
            json!({"ssid": "x", "psk": secret, "extra": secret}),
            json!({"ssid": secret.repeat(3), "psk": secret}),
            json!({"ssid": 7, "psk": secret}),
            json!({"psk": secret}),
        ] {
            let Err(CallError::BadParams(msg)) = Call::parse("wifi.connect", params) else {
                panic!("expected bad params");
            };
            assert!(!msg.contains("hunter2"), "{msg}");
        }
        let p = WifiConnectParams {
            ssid: "x".into(),
            psk: secret.into(),
        };
        assert!(!format!("{p:?}").contains("hunter2"));
        let r = Request::new(&Call::WifiConnect(p));
        assert!(!format!("{r:?}").contains("hunter2"));
    }

    #[test]
    fn update_url_must_be_a_path() {
        let p = |url: &str, size: u64| AgentUpdateParams {
            version: "2.0.0+abc1234".into(),
            url: url.into(),
            sha256: "a".repeat(64),
            size,
        };
        assert!(p("/api/agents/releases/linux/arm", 1).validate().is_ok());
        for bad in [
            "https://evil.example/x",
            "//evil.example/x",
            "/\\evil.example/x",
            "api/agents",
            "/api/../../x",
            "/api/x?y=1",
            "/api/x#y",
            "/api/x y",
            "",
        ] {
            assert!(p(bad, 1).validate().is_err(), "{bad}");
        }
        assert!(p("/x", MAX_AGENT_SIZE).validate().is_ok());
        assert!(p("/x", MAX_AGENT_SIZE + 1).validate().is_err());
        assert!(p("/x", 0).validate().is_err());
        let mut q = p("/x", 1);
        q.sha256 = "g".repeat(64);
        assert!(q.validate().is_err());
        q.sha256 = "a".repeat(64);
        q.version = "1.0; rm -rf".into();
        assert!(q.validate().is_err());
    }

    #[test]
    fn bearer_round_trip() {
        let id = Uuid::new_v4();
        let secret = "A".repeat(43);
        let b = agent_bearer(&id, &secret);
        assert_eq!(parse_agent_bearer(&b), Some((id, secret.as_str())));
        assert_eq!(parse_agent_bearer(&format!("{id}.short")), None);
        assert_eq!(parse_agent_bearer("not-a-uuid.AAAA"), None);
        assert_eq!(
            parse_agent_bearer(&format!("{id}.{}", "A=".repeat(21))),
            None
        );
    }

    #[test]
    fn welcome_checks() {
        let w = |url: &str, hb: u64| Welcome {
            frame_id: 1,
            kiosk_url: url.into(),
            heartbeat_seconds: hb,
        };
        assert!(
            w("https://frames.example/kiosk/?frame=1#t=abc", 30)
                .validate()
                .is_ok()
        );
        assert!(
            w("https://frames.example/k\nhttps://evil", 30)
                .validate()
                .is_err()
        );
        assert!(w("file:///etc/passwd", 30).validate().is_err());
        assert!(w("javascript:alert(1)", 30).validate().is_err());
        assert!(w("https://frames.example/", 0).validate().is_err());
    }

    #[test]
    fn unknown_types_are_tolerated() {
        let m: ServerMessage = serde_json::from_str(r#"{"type":"surprise","x":1}"#).unwrap();
        assert_eq!(m, ServerMessage::Unknown);
        let m: AgentMessage = serde_json::from_str(r#"{"type":"surprise"}"#).unwrap();
        assert_eq!(m, AgentMessage::Unknown);
        // A known type with a broken body is an error, not Unknown.
        assert!(serde_json::from_str::<ServerMessage>(r#"{"type":"cancel"}"#).is_err());
    }

    #[test]
    fn response_helpers() {
        let id = Uuid::new_v4();
        let ok = Response::success(id, &DisplayResult { on: true });
        assert_eq!(
            ok.clone().into_typed::<DisplaySetParams>().unwrap(),
            DisplayResult { on: true }
        );
        let err = Response::failure(id, ErrorCode::Busy, "apt is running");
        assert_eq!(err.into_result().unwrap_err().code, ErrorCode::Busy);
        let malformed = Response {
            id,
            ok: true,
            result: None,
            error: None,
        };
        assert_eq!(malformed.into_result().unwrap_err().code, ErrorCode::Failed);
    }

    #[test]
    fn enroll_checks() {
        let mut r = EnrollResponse {
            agent_id: Uuid::new_v4(),
            frame_id: 7,
            secret: "A".repeat(43),
            protocol: 1,
        };
        assert!(r.validate().is_ok());
        r.secret = "A\r\nX-Evil: 1".into();
        assert!(r.validate().is_err());
        assert!(!format!("{r:?}").contains("Evil"));
        r.secret = "A".repeat(43);
        r.protocol = 2;
        assert!(r.validate().is_err());
        let q = EnrollRequest {
            token: "ab".repeat(32),
            hostname: "pi".into(),
            arch: Arch::Arm,
            version: "2.0.0+abc".into(),
        };
        assert!(q.validate().is_ok());
        assert!(!format!("{q:?}").contains("abab"));
    }
}
