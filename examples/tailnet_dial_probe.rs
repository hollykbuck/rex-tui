//! Live probe for tailnet dialing (#432): runs this client's own
//! `/api/tailnet/dial` request, answer classification and fallback against a private,
//! disposable Rex server. It never enables Tailscale and refuses any socket outside the
//! script's private `rex-tailnet-dial-*` folder.
//!
//! Usage: `tailnet_dial_probe <unix endpoint> <status|unsaved|saved|old-protocol|fallback>`.
//! Prints one JSON line.
use anyhow::{Context, Result, bail, ensure};
use rex_tui::transport::{
    self, RelayBoard, TailnetRelay, TailnetTarget,
    tailnet::{self, DialError},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SAVED: &str = "https://studio.tail1234.ts.net";
const UNSAVED: &str = "https://elsewhere.tail1234.ts.net";

fn private_socket(raw: &str) -> Result<(String, PathBuf)> {
    let path = raw.strip_prefix("unix://").unwrap_or(raw);
    let path = PathBuf::from(path)
        .canonicalize()
        .context("private socket must exist")?;
    let endpoint = format!("unix://{}", path.display());
    ensure!(
        endpoint != rex_tui::platform::local::default_socket_endpoint()
            && endpoint != transport::local_endpoint()
            && path.file_name().is_some_and(|n| n == "rex.sock")
            && path
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rex-tailnet-dial-")),
        "refusing anything outside a private rex-tailnet-dial-*/rex.sock fixture"
    );
    Ok((endpoint, path))
}

fn outcome(result: Result<impl Sized, DialError>) -> Value {
    match result {
        Ok(_) => json!({"upgraded": true}),
        Err(error) => json!({
            "falls_back": error.falls_back(),
            "kind": match &error {
                DialError::Unavailable(_) => "unavailable",
                DialError::NotInHostList { .. } => "not_in_host_list",
                DialError::Failed(_) => "failed",
            },
            "message": error.to_string(),
        }),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (endpoint, socket) = private_socket(&args.next().context("endpoint")?)?;
    let phase = args.next().context("phase")?;
    let control = transport::control(&endpoint, None).await?;
    let revision = control.welcome().api_revision;
    ensure!(
        revision >= tailnet::MIN_API_REVISION,
        "API {revision} has no tailnet dial"
    );
    let relay = |api_revision| TailnetRelay {
        socket_path: socket.clone(),
        api_revision,
        epoch: 1,
    };
    let target = |endpoint| TailnetTarget::parse(endpoint).expect("a tailnet target");
    let result = match phase.as_str() {
        "status" => {
            let mut control = control;
            let status = control.call_raw("server.status", json!({})).await?;
            json!({"api_revision": revision, "tailscale": status["tailscale"]})
        }
        "unsaved" => outcome(tailnet::dial(&relay(revision), &target(UNSAVED)).await),
        "saved" => outcome(tailnet::dial(&relay(revision), &target(SAVED)).await),
        // A server that names the route `rex.bytes.v1` (API 34+) refuses the older name.
        "old-protocol" => outcome(tailnet::dial(&relay(33), &target(SAVED)).await),
        "fallback" => {
            // As a saved host's worker dials: the relay answers 409 while Tailscale is off,
            // so the machine's own network is tried next, and that fails here.
            let board = RelayBoard::default();
            board.publish(Some(relay(revision)));
            let error = transport::socket_via(
                &board.context(true),
                SAVED,
                "/api/control",
                "rex.control.v1",
            )
            .await
            .err()
            .context("nothing answers that name directly")?;
            let text = format!("{error:#}");
            json!({"fell_back": !text.contains("this computer's Rex server")})
        }
        other => bail!("unknown phase {other}"),
    };
    println!("{result}");
    Ok(())
}
