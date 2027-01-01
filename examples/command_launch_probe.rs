//! Drive a command launch (#311) through the production host worker against the disposable
//! private server: `<unix endpoint> <rex-tui arguments…>`.
//! The arguments are parsed as Rex TUI parses its own; the probe prints the session the
//! launch created and selected, and how many sessions there are before and after a reconnect.
use anyhow::{Context, Result, ensure};
use rex_tui::connection::{HostCommand, HostConnection, HostModel, Options};
use serde_json::json;
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn wait<T>(
    host: &HostConnection,
    what: &str,
    check: impl Fn(&HostModel) -> Option<T>,
) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        {
            let model = host.model.lock().unwrap();
            if let Some(value) = check(&model) {
                return Ok(value);
            }
            ensure!(
                Instant::now() < deadline,
                "{what}: {}; notice: {:?}",
                model.status,
                model.notice
            );
        }
        let _ = host.wake.recv_timeout(Duration::from_millis(20));
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let endpoint = args.next().context("private Unix endpoint required")?;
    let path = Path::new(
        endpoint
            .strip_prefix("unix://")
            .context("private Unix endpoint required")?,
    );
    ensure!(
        path.is_absolute()
            && path.file_name().is_some_and(|n| n == "rex.sock")
            && path
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rex-command-launch-")),
        "only the fixture's private socket is accepted"
    );
    let options = Options::try_from_arguments(std::iter::once("rex-tui".to_owned()).chain(args))
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let new = options
        .new_session(None)
        .context("the arguments create no session")?;
    let host = HostConnection::spawn(endpoint, None, Some(new), None, true, None);
    let (session, label, epoch, before) = wait(&host, "created session", |m| {
        m.connected.then_some(())?;
        let id = m.selected.clone()?;
        let label = m
            .sessions
            .iter()
            .find(|s| s.session_id == id)?
            .label
            .clone();
        Some((id, label, m.connection_epoch, m.sessions.len()))
    })?;
    host.commands.send(HostCommand::Reconnect)?;
    let (after, revision) = wait(&host, "reconnect", |m| {
        (m.connected && m.connection_epoch > epoch)
            .then_some((m.sessions.len(), m.protocol.api_revision))
    })?;
    println!(
        "{}",
        json!({"session_id": session, "label": label, "sessions_before_reconnect": before,
            "sessions_after_reconnect": after, "api_revision": revision})
    );
    drop(host);
    Ok(())
}
