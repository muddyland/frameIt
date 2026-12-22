//! Round-trips every JSON fixture through the protocol types. The fixtures
//! are the contract on disk: the agent's and the server's (#5) tests read the
//! same files, so a change to a message shows up on both sides.
//!
//! - `agent-*.json`: agent -> server frames ([`AgentMessage`]);
//!   `agent-response-<method>.json` also decodes as that method's result type.
//! - `server-*.json`: server -> agent frames ([`ServerMessage`]);
//!   `server-request-<method>.json` also parses into a valid [`Call`].
//! - `http-*.json`: the enroll and release-manifest bodies.
//! - `invalid-<code>-<case>.json`: requests both sides must refuse with `<code>`.

use std::fs;
use std::path::PathBuf;

use frameit_proto::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn fixtures() -> Vec<(String, Value)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut out: Vec<(String, Value)> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            let v = serde_json::from_slice(&fs::read(&p).unwrap())
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            (name, v)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Decodes as `T`, encodes again, and checks nothing was lost or added.
fn round_trip<T: Serialize + DeserializeOwned>(name: &str, v: &Value) -> T {
    let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(
        &serde_json::to_value(&t).unwrap(),
        v,
        "{name} does not round-trip"
    );
    t
}

fn result_round_trip<P: Params>(name: &str, v: &Value) {
    let r: P::Result = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(
        &serde_json::to_value(&r).unwrap(),
        v,
        "{name}: result does not round-trip"
    );
}

fn check_result(name: &str, method: Method, v: &Value) {
    match method {
        Method::SystemInfo => result_round_trip::<SystemInfoParams>(name, v),
        Method::SystemReboot => result_round_trip::<SystemRebootParams>(name, v),
        Method::SystemServices => result_round_trip::<SystemServicesParams>(name, v),
        Method::SystemServiceRestart => result_round_trip::<ServiceRestartParams>(name, v),
        Method::AptUpdate => result_round_trip::<AptUpdateParams>(name, v),
        Method::AptUpgrade => result_round_trip::<AptUpgradeParams>(name, v),
        Method::NetworkStatus => result_round_trip::<NetworkStatusParams>(name, v),
        Method::WifiScan => result_round_trip::<WifiScanParams>(name, v),
        Method::WifiConnect => result_round_trip::<WifiConnectParams>(name, v),
        Method::DisplayStatus => result_round_trip::<DisplayStatusParams>(name, v),
        Method::DisplaySet => result_round_trip::<DisplaySetParams>(name, v),
        Method::KioskReload => result_round_trip::<KioskReloadParams>(name, v),
        Method::AgentUpdate => result_round_trip::<AgentUpdateParams>(name, v),
    }
}

#[test]
fn every_fixture_round_trips() {
    let all = fixtures();
    let mut requests = Vec::new();
    let mut responses = Vec::new();
    for (name, v) in &all {
        if let Some(method) = name.strip_prefix("server-request-") {
            let ServerMessage::Request(r) = round_trip::<ServerMessage>(name, v) else {
                panic!("{name}: not a request")
            };
            assert_eq!(r.method, method, "{name}: file name and method differ");
            let call = Call::parse(&r.method, r.params.clone())
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(
                call.to_params(),
                r.params,
                "{name}: params don't survive the typed form"
            );
            requests.push(call.method());
        } else if let Some(method) = name
            .strip_prefix("agent-response-")
            .filter(|m| *m != "error")
        {
            let AgentMessage::Response(r) = round_trip::<AgentMessage>(name, v) else {
                panic!("{name}: not a response")
            };
            let m = Method::from_name(method).unwrap_or_else(|| panic!("{name}: no such method"));
            check_result(
                name,
                m,
                r.result.as_ref().expect("ok responses carry a result"),
            );
            responses.push(m);
        } else if name.starts_with("agent-") {
            let m = round_trip::<AgentMessage>(name, v);
            assert_ne!(m, AgentMessage::Unknown, "{name}");
        } else if name.starts_with("server-") {
            let m = round_trip::<ServerMessage>(name, v);
            assert_ne!(m, ServerMessage::Unknown, "{name}");
            if let ServerMessage::Welcome(w) = m {
                w.validate().unwrap();
            }
        } else if name == "http-enroll-request" {
            round_trip::<EnrollRequest>(name, v).validate().unwrap();
        } else if name == "http-enroll-response" {
            round_trip::<EnrollResponse>(name, v).validate().unwrap();
        } else if name == "http-enroll-401" {
            round_trip::<ErrorDetail>(name, v);
        } else if name == "http-manifest" {
            let m = round_trip::<ReleaseManifest>(name, v);
            for a in Arch::ALL {
                let f = &m.files[a.platform()];
                let p = AgentUpdateParams {
                    version: m.version.clone(),
                    url: f.url.clone(),
                    sha256: f.sha256.clone(),
                    size: f.size,
                };
                p.validate()
                    .unwrap_or_else(|e| panic!("{name}: {}: {e}", a.platform()));
            }
        } else if !name.starts_with("invalid-") {
            panic!("{name}: unknown fixture kind");
        }
    }
    // Every method has a request and a response fixture.
    for m in Method::ALL {
        assert!(requests.contains(&m), "no server-request-{m}.json");
        assert!(responses.contains(&m), "no agent-response-{m}.json");
    }
}

#[test]
fn invalid_requests_are_refused_with_the_named_code() {
    let mut n = 0;
    for (name, v) in fixtures() {
        let Some(rest) = name.strip_prefix("invalid-") else {
            continue;
        };
        let ServerMessage::Request(r) = round_trip::<ServerMessage>(&name, &v) else {
            panic!("{name}: not a request")
        };
        let err = Call::parse(&r.method, r.params).expect_err(&name);
        let code = serde_json::to_value(err.code()).unwrap();
        assert!(
            rest.starts_with(code.as_str().unwrap()),
            "{name}: refused with {code}"
        );
        // A refusal never quotes the value back (it may be a passphrase).
        for secret in ["pass\u{7}word", "evil.example"] {
            assert!(!err.message().contains(secret), "{name}: {}", err.message());
        }
        n += 1;
    }
    assert!(n >= 10, "only {n} invalid fixtures");
}

#[test]
fn unknown_message_types_are_tolerated() {
    let v = serde_json::json!({"type": "from-the-future", "anything": [1, 2]});
    assert_eq!(
        serde_json::from_value::<ServerMessage>(v.clone()).unwrap(),
        ServerMessage::Unknown
    );
    assert_eq!(
        serde_json::from_value::<AgentMessage>(v).unwrap(),
        AgentMessage::Unknown
    );
}
