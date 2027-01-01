//! Wire additions in Rex 1.0.2-preview.3. API 41 changes the speaker stream, not status.
use rexrs::api::{audio, server, session, terminal};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn round_trip<T: DeserializeOwned + Serialize>(value: &Value) {
    let decoded: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(&serde_json::to_value(decoded).unwrap(), value);
}

#[test]
fn trusted_record_can_include_the_resolved_program() {
    round_trip::<terminal::ProgramResumeRecordsResponse>(&json!({"records": [{
        "owner": {"pid": 42, "name": "demo"}, "reported_at": "2026-12-10T20:45:06Z",
        "program": "demo", "trusted": true, "rule": "demo",
        "command": ["demo"], "program_path": "/opt/bin/demo"
    }]}));
}

#[test]
fn policy_is_optional_in_both_status_replies() {
    let mut status = json!({
        "pid": 42, "instance_id": "fixture", "host_id": "fixture-host",
        "started_at": "2026-12-10T20:45:06Z", "exit_empty": false,
        "session_count": 0, "config": {"generation": 1, "hash": ""}
    });
    round_trip::<server::StatusResponse>(&status);
    round_trip::<session::ServerStatus>(&status);
    status["device_policy"] = json!({
        "managed": true, "managed_by": "Example",
        "remote_access": {"allowed": true}, "anonymous": {"allowed": true},
        "tailscale": {"allowed": false, "cause": "future_reason"},
        "pairing": {"allowed": false, "cause": "key", "key": "allow_pairing"},
        "websocket_origins": {"any": true},
        "stores": [{"kind": "file", "state": "valid"}]
    });
    round_trip::<server::StatusResponse>(&status);
    round_trip::<session::ServerStatus>(&status);
}

#[test]
fn audio_status_preserves_unknown_backends_and_problems() {
    round_trip::<audio::StatusResponse>(&json!({
        "flavor": "speaker", "backend": "future", "ready": false, "listening": false,
        "source": {"client_id": "client:fixture", "streaming": false},
        "problems": [{"code": "future", "message": "Unavailable"}]
    }));
}
