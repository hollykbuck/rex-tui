//! Live worker probe for scripts/api-compat-private.py.
//! Exercises down-negotiation, creation keys and the API 32-41 wire changes against a private
//! disposable server.
use anyhow::{Context, Result, bail, ensure};
use rex_rune::{
    connection::{HostCommand, HostConnection, HostModel, wait_for_hosts},
    layout, transport,
};
use rexrs::api::{BlockMethod, terminal};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn private_endpoint(raw: &str) -> Result<String> {
    let path = raw.strip_prefix("unix://").unwrap_or(raw);
    let path = PathBuf::from(path)
        .canonicalize()
        .context("private socket must exist")?;
    let endpoint = format!("unix://{}", path.display());
    ensure!(
        endpoint != transport::local_endpoint()
            && path.file_name().is_some_and(|n| n == "rex.sock")
            && path
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rex-api-compat-")),
        "refusing anything outside a private rex-api-compat-*/rex.sock fixture"
    );
    Ok(endpoint)
}

fn wait<T>(host: &HostConnection, what: &str, read: impl Fn(&HostModel) -> Option<T>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(value) = read(&host.model.lock().expect("host model")) {
            return Ok(value);
        }
        ensure!(Instant::now() < deadline, "timed out waiting for {what}");
        let _ = host.wake.recv_timeout(Duration::from_millis(25));
    }
}

fn frame_text(frame: &rex_rune::terminal::Frame) -> String {
    let total = usize::from(frame.rows) * usize::from(frame.cols);
    if total == 0 {
        return String::new();
    }
    frame.selected_text(0, total - 1)
}

async fn destroy_fixture_session(control: &mut transport::Client, session: &Value) -> Result<()> {
    let args = json!({"session_id": session});
    control.call_raw("session.attach", args.clone()).await?;
    control.call_raw("session.destroy", args).await?;
    Ok(())
}

async fn verify_creation(endpoint: &str, revision: u32) -> Result<()> {
    let mut control =
        transport::control_with_max_revision(endpoint, None, "private creation fixture", revision)
            .await?;
    ensure!(control.welcome().api_revision == revision);
    let supported = revision >= 26;
    let layout = layout::shell_layout(None, None);
    // Use the same key across methods and change the body on the repeat. A cached
    // response is selected by principal, method and key, irrespective of the body.
    let key = format!("compat-{revision}-{}", "é".repeat(59));
    ensure!(key.len() == 128);
    let create = json!({"idempotency_key": key, "initial_windows": [{"layout": layout}]});
    let first = control.call_raw("session.create", create.clone()).await?;
    let session = first["session_id"].as_str().context("created session ID")?;
    let anchor = first["initial_windows"][0]["block_ids"][0]
        .as_str()
        .context("created anchor ID")?;
    let mut repeat = create;
    repeat["label"] = json!("second body");
    let mut second_client =
        transport::control_with_max_revision(endpoint, None, "private creation replay", revision)
            .await?;
    let second = second_client.call_raw("session.create", repeat).await?;
    ensure!(
        (first == second) == supported,
        "session.create replay mismatch"
    );
    second_client.close().await?;
    if !supported {
        destroy_fixture_session(&mut control, &second["session_id"]).await?;
    }
    control
        .call_raw("session.attach", json!({"session_id": session}))
        .await?;

    for (method, mut args) in [
        ("session.new_window", json!({"layout": layout})),
        (
            "session.new_split",
            json!({
                "direction": "horizontal", "side": "after", "anchor_id": anchor, "layout": layout
            }),
        ),
        (
            "session.new_layer",
            json!({
                "bounds": {"x": 0.2, "y": 0.2, "w": 0.5, "h": 0.5}, "layout": layout
            }),
        ),
        (
            "session.new_block",
            json!({"flavor": "com.superlogical.terminal.shell"}),
        ),
    ] {
        args["session_id"] = json!(session);
        args["idempotency_key"] = json!(key);
        let first = control.call_raw(method, args.clone()).await?;
        let second = control.call_raw(method, args).await?;
        ensure!((first == second) == supported, "{method} replay mismatch");
    }

    if supported {
        for bad in [json!(format!("{key}x")), json!(42)] {
            let result = control
                .call_raw("session.create", json!({"idempotency_key": bad}))
                .await;
            ensure!(
                matches!(
                    result,
                    Err(rexrs::Error::Api(rexrs::ApiError::BadRequest { .. }))
                ),
                "expected bad_request for an invalid creation key"
            );
        }
        for unset in [Value::Null, json!("")] {
            let args = json!({"idempotency_key": unset});
            let first = control.call_raw("session.create", args.clone()).await?;
            let second = control.call_raw("session.create", args).await?;
            ensure!(first != second, "an empty creation key deduplicated calls");
            for created in [first, second] {
                destroy_fixture_session(&mut control, &created["session_id"]).await?;
            }
        }
    }
    control
        .call_raw("session.destroy", json!({"session_id": session}))
        .await?;
    control.close().await?;
    Ok(())
}

/// A session with one terminal running `command`, attached on this connection.
async fn command_session(
    control: &mut transport::Client,
    label: &str,
    command: &[&str],
) -> Result<(String, String)> {
    let created = control
        .call_raw(
            "session.create",
            json!({"label": label, "initial_windows": [{"layout": {"block": {
                "flavor": "com.superlogical.terminal.shell",
                "options": {"shell": "none", "command": command},
            }}}]}),
        )
        .await?;
    let session = created["session_id"]
        .as_str()
        .context("created session ID")?
        .to_owned();
    let block = created["initial_windows"][0]["block_ids"][0]
        .as_str()
        .context("created block ID")?
        .to_owned();
    control
        .call_raw("session.attach", json!({"session_id": session}))
        .await?;
    Ok((session, block))
}

async fn undo_close(control: &mut transport::Client) -> Result<bool> {
    match control.call_raw("client.undo_close", json!({})).await {
        Ok(_) => Ok(true),
        Err(rexrs::Error::Api(rexrs::ApiError::NotFound { .. })) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

async fn format_text(
    control: &mut transport::Client,
    session: &str,
    block: &str,
    area: Option<terminal::Area>,
) -> Result<String> {
    let mut format = terminal::Format::new().trim(true);
    if let Some(area) = area {
        format = format.area(area);
    }
    Ok(control.call(format.on(session, block)).await?.content)
}

/// The block_closed payload for `block`, waiting for it if it has not arrived yet.
async fn block_closed(control: &mut transport::Client, block: &str) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let event = tokio::time::timeout_at(deadline, control.next_event())
            .await
            .context("timed out waiting for block_closed")??;
        if event.name == "block_closed" && event.payload["block_id"] == block {
            return Ok(event.payload);
        }
    }
}

/// The wire changes since API 31, checked at each negotiated revision.
async fn verify_wire_changes(endpoint: &str, revision: u32) -> Result<()> {
    let mut control =
        transport::control_with_max_revision(endpoint, None, "private wire fixture", revision)
            .await?;
    ensure!(control.welcome().api_revision == revision);
    // An older server (snapshot 2870 and before) does not know the newer methods at all.
    let server_max = control.welcome().api_server_revision;

    // 39: policy may be absent even on a supported server. Both replies must agree.
    let boot = control
        .call(
            rexrs::api::session::Bootstrap::new("session").attach_session_ids(Vec::<String>::new()),
        )
        .await?;
    // 32: outbound is part of the Tailscale status, left out while built-in Tailscale is off.
    let status = control.call(rexrs::api::server::Status::new()).await?;
    ensure!(
        boot.server_status.device_policy.is_some() == status.device_policy.is_some()
            && (revision >= 39 || status.device_policy.is_none()),
        "API {revision}: inconsistent device policy in bootstrap and status"
    );
    ensure!(
        status
            .tailscale
            .as_ref()
            .is_none_or(|t| t.outbound.is_none()),
        "API {revision}: outbound reported while Tailscale is off"
    );

    // 33: `undoable_for_secs` replaces `undoable`, which a revision 33 server ignores.
    let (sid, block) = command_session(&mut control, "compat-undo", &["sleep", "60"]).await?;
    let legacy = json!({"session_id": sid, "block_id": block, "undoable": true});
    control.call_raw("block.close", legacy).await?;
    let undone = undo_close(&mut control).await?;
    ensure!(
        undone == (20..33).contains(&revision),
        "API {revision}: `undoable: true` undo was {undone}"
    );
    // Closing the last block leaves an empty session. Retire each case before
    // the next pin so the matrix fits the server's 64-session limit.
    control.call(rexrs::api::session::Destroy::new(sid)).await?;
    if revision >= 33 {
        let (sid, block) = command_session(&mut control, "compat-ttl", &["sleep", "60"]).await?;
        let short = json!({"session_id": sid, "block_id": block, "undoable_for_secs": 1});
        control.call_raw("block.close", short).await?;
        tokio::time::sleep(Duration::from_millis(2200)).await;
        ensure!(
            !undo_close(&mut control).await?,
            "API {revision}: a one-second hold was still undoable"
        );
        control.call(rexrs::api::session::Destroy::new(sid)).await?;
        let (sid, block) = command_session(&mut control, "compat-held", &["sleep", "60"]).await?;
        let held = json!({"session_id": sid, "block_id": block, "undoable_for_secs": 60});
        control.call_raw("block.close", held).await?;
        ensure!(
            undo_close(&mut control).await?,
            "API {revision}: `undoable_for_secs: 60` could not be undone"
        );
        control.call(rexrs::api::session::Destroy::new(sid)).await?;
    }

    // 35: terminal input; 37: partial format.
    let (sid, block) = command_session(
        &mut control,
        "compat-terminal",
        &[
            "sh",
            "-c",
            "printf 'one\\ntwo\\nthree\\n'; read line; echo got-$line; sleep 60",
        ],
    )
    .await?;
    // A terminal is deliberately the wrong creator. At 40 the status request reaches
    // that check, without creating an audio block or ever opening an audio stream. Later
    // servers (above 41) check the creator before the revision, so there older revisions
    // may get either answer.
    if server_max >= 40 {
        let result = control
            .call(rexrs::api::audio::Status::new().on(&sid, &block))
            .await;
        let expected: &[&str] = if revision < 40 && server_max > 41 {
            &["revision_too_low", "conflict"]
        } else if revision < 40 {
            &["revision_too_low"]
        } else {
            &["conflict"]
        };
        ensure!(
            matches!(result, Err(rexrs::Error::Api(ref error)) if expected.contains(&error.code())),
            "API {revision}: expected audio.status to return {expected:?}, got {result:?}"
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !format_text(&mut control, &sid, &block, None)
        .await?
        .contains("three")
    {
        ensure!(
            Instant::now() < deadline,
            "API {revision}: no fixture output"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let input = terminal::Input::new([
        terminal::Part::new().paste("API35"),
        terminal::Part::new().key("enter"),
    ]);
    let wrote = control.call(input.on(&sid, &block)).await;
    if revision >= 35 {
        ensure!(
            wrote?.bytes_written > 0,
            "API {revision}: input wrote nothing"
        );
    } else if server_max > 41 && wrote.is_ok() {
        // Later servers take the input at older revisions too: it was typed once above.
    } else {
        let refused = match &wrote {
            Err(rexrs::Error::Api(rexrs::ApiError::RevisionTooLow { .. })) => server_max >= 35,
            Err(rexrs::Error::Api(rexrs::ApiError::MethodNotFound { .. })) => server_max < 35,
            _ => false,
        };
        ensure!(
            refused,
            "API {revision} on a server up to {server_max}: unexpected input reply {wrote:?}"
        );
        let write = terminal::Write::new("API35\r");
        control.call(write.on(&sid, &block)).await?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !format_text(&mut control, &sid, &block, None)
        .await?
        .contains("got-API35")
    {
        ensure!(
            Instant::now() < deadline,
            "API {revision}: no terminal output"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let top_rows = terminal::Area::new()
        .from(json!({"tag": "active", "x": 0, "y": 0}))
        .to(json!({"tag": "active", "x": 0, "y": 1}));
    let row = format_text(&mut control, &sid, &block, Some(top_rows)).await?;
    // Servers before 37, and connections pinned below it, ignore the area.
    let area_honored = revision >= 37 && server_max >= 37;
    ensure!(
        row.contains("one") && area_honored != row.contains("three"),
        "API {revision} on a server up to {server_max}: format area returned {row:?}"
    );

    // 36: layer IDs on placed blocks, and why a block closed.
    let blocks = control
        .call(rexrs::api::session::ListBlocks::new(&sid))
        .await?
        .blocks;
    let placed = blocks
        .iter()
        .find(|b| b.block_id.as_deref() == Some(block.as_str()))
        .context("terminal block listed")?;
    ensure!(
        placed.layer_id.is_some() == (revision >= 36),
        "API {revision}: layer_id {:?}",
        placed.layer_id
    );
    let described = control
        .call_raw(
            "session.describe_block",
            json!({"session_id": sid, "block_id": block}),
        )
        .await?;
    ensure!(
        described["block"]["layer_id"].is_string() == (revision >= 36),
        "API {revision}: describe_block layer_id {}",
        described["block"]["layer_id"]
    );
    control.drain_events().for_each(drop);
    // The program waits for a line, sent only once this connection is attached.
    let (exit_sid, exiting) =
        command_session(&mut control, "compat-exit", &["sh", "-c", "read go"]).await?;
    let release = terminal::Write::new("go\r");
    control.call(release.on(&exit_sid, &exiting)).await?;
    let closed = block_closed(&mut control, &exiting).await?;
    if revision >= 36 {
        ensure!(
            closed["reason"] == "exit"
                && closed["creator_name"] == "com.superlogical.terminal"
                && closed["flavor"] == "com.superlogical.terminal.shell",
            "API {revision}: block_closed {closed}"
        );
    } else {
        ensure!(
            ["reason", "creator_name", "flavor", "label"]
                .iter()
                .all(|member| closed.get(member).is_none()),
            "API {revision}: block_closed leaked newer members {closed}"
        );
    }
    let close = json!({"session_id": sid, "block_id": block});
    control.call_raw("block.close", close).await?;
    let closed = block_closed(&mut control, &block).await?;
    let reason = closed.get("reason");
    ensure!(
        if revision >= 36 {
            reason == Some(&json!("request"))
        } else {
            reason.is_none()
        },
        "API {revision}: requested close {closed}"
    );
    for session in [sid, exit_sid] {
        control
            .call(rexrs::api::session::Destroy::new(session))
            .await?;
    }
    control.close().await?;
    Ok(())
}

fn pane_count(model: &HostModel, sid: &str) -> usize {
    model
        .views
        .get(sid)
        .and_then(|v| v.windows.first())
        .map_or(0, |w| w.layers.iter().map(|l| l.blocks.len()).sum())
}

fn verify_common(model: &HostModel, pinned_rev: u32) -> Result<()> {
    ensure!(
        model.protocol.api_revision == Some(pinned_rev),
        "expected negotiated API Some({pinned_rev}), got {:?}",
        model.protocol.api_revision
    );
    ensure!(
        model
            .server_info
            .api_revisions
            .is_some_and(|(min, max)| min == 0 && max >= pinned_rev),
        "expected server_info.api_revisions with min == 0 and max >= {pinned_rev}, got {:?}",
        model.server_info.api_revisions
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let raw_endpoint = args.next().context("private Unix endpoint required")?;
    let endpoint = private_endpoint(&raw_endpoint)?;
    let pinned_rev: u32 = args
        .next()
        .context("pinned API revision required")?
        .parse()
        .context("pinned API revision must be an integer")?;
    let mode = args.next().context("mode required")?;
    ensure!(args.next().is_none(), "unexpected extra arguments");

    let host = HostConnection::spawn_with_max_revision(
        endpoint.clone(),
        None,
        None,
        None,
        true,
        None,
        pinned_rev,
    );
    let (epoch, sid, block_id, initial_panes) = wait(&host, "ready session and terminals", |m| {
        if !m.connected {
            return None;
        }
        let sid = m.selected.as_ref()?;
        let count = pane_count(m, sid);
        if count == 0 || m.terminals.len() < count {
            return None;
        }
        if !m.terminals.values().all(|t| {
            let tm = t.model.lock().expect("terminal model");
            tm.connected && tm.frame.is_some()
        }) {
            return None;
        }
        let focused = m.focused()?.to_owned();
        Some((m.connection_epoch, sid.clone(), focused, count))
    })?;

    {
        let model = host.model.lock().expect("host model");
        verify_common(&model, pinned_rev)?;
    }

    match mode.as_str() {
        "rev0" => {
            ensure!(pinned_rev == 0, "rev0 mode requires pinned_rev == 0");
            {
                let model = host.model.lock().expect("host model");
                ensure!(
                    model.protocol.bundled_tickets_used == 0
                        && model.protocol.data_connect_requests >= 1,
                    "rev 0 should use data.connect: bundled={}, data_connect={}",
                    model.protocol.bundled_tickets_used,
                    model.protocol.data_connect_requests
                );
            }
            // Verify live output streaming over the terminal data channel on API 0.
            host.commands.send(HostCommand::Request {
                method: "com.superlogical.terminal.write".into(),
                payload: json!({
                    "session_id": sid,
                    "block_id": block_id,
                    "args": {"data": "echo API0_LIVE_OK\n"}
                }),
            })?;
            wait(&host, "live terminal output on API 0", |m| {
                let pane = m.terminals.get(&block_id)?;
                let tm = pane.model.lock().expect("terminal model");
                let frame = tm.frame.as_ref()?;
                frame_text(frame).contains("API0_LIVE_OK").then_some(())
            })?;

            // Verify session.new_split via HostCommand::NewTerminal translates anchor_id -> anchor_block_id.
            host.commands.send(HostCommand::NewTerminal {
                method: "session.new_split".into(),
                payload: json!({
                    "session_id": sid,
                    "anchor_id": block_id,
                    "direction": "horizontal",
                    "side": "after",
                    "layout": layout::shell_layout(None, None),
                    "focus": true,
                }),
                cwd_from: block_id.clone(),
            })?;
            wait(&host, "rev 0 NewTerminal split pane", |m| {
                let count = pane_count(m, &sid);
                (count == initial_panes + 1
                    && m.terminals.len() >= count
                    && m.terminals
                        .values()
                        .all(|t| t.model.lock().expect("terminal model").connected))
                .then_some(())
            })?;

            // Verify session.new_split via HostCommand::Request also translates anchor_id -> anchor_block_id.
            host.commands.send(HostCommand::Request {
                method: "session.new_split".into(),
                payload: json!({
                    "session_id": sid,
                    "anchor_id": block_id,
                    "direction": "vertical",
                    "side": "after",
                    "layout": layout::shell_layout(None, None),
                    "focus": true,
                }),
            })?;
            wait(&host, "rev 0 Request split pane", |m| {
                let count = pane_count(m, &sid);
                (count == initial_panes + 2
                    && m.terminals.len() >= count
                    && m.terminals
                        .values()
                        .all(|t| t.model.lock().expect("terminal model").connected))
                .then_some(())
            })?;

            // Verify StopServer is refused locally on API 0 without stopping the server.
            host.commands.send(HostCommand::StopServer { epoch })?;
            wait(&host, "rev 0 local StopServer refusal", |m| {
                let notice = m.notice.as_deref()?;
                (notice.contains("API revision 4")
                    && notice.contains("revision 0")
                    && m.server_stop_result.as_deref() == Some(notice))
                .then_some(())
            })?;
            host.commands.send(HostCommand::Request {
                method: "session.set_label".into(),
                payload: json!({"session_id": sid, "label": "compat-rev0-alive"}),
            })?;
            wait(&host, "rev 0 server still alive after refused stop", |m| {
                m.sessions
                    .iter()
                    .any(|s| s.session_id == sid && s.label == "compat-rev0-alive")
                    .then_some(())
            })?;
        }
        "rev1" => {
            ensure!(pinned_rev == 1, "rev1 mode requires pinned_rev == 1");
            {
                let model = host.model.lock().expect("host model");
                ensure!(
                    model.protocol.bundled_tickets_used == 0
                        && model.protocol.data_connect_requests >= 1,
                    "rev 1 should use data.connect: bundled={}, data_connect={}",
                    model.protocol.bundled_tickets_used,
                    model.protocol.data_connect_requests
                );
            }
            host.commands.send(HostCommand::NewTerminal {
                method: "session.new_split".into(),
                payload: json!({
                    "session_id": sid,
                    "anchor_id": block_id,
                    "direction": "horizontal",
                    "side": "after",
                    "layout": layout::shell_layout(None, None),
                    "focus": true,
                }),
                cwd_from: block_id.clone(),
            })?;
            wait(&host, "rev 1 split pane via anchor_id", |m| {
                let count = pane_count(m, &sid);
                (count == initial_panes + 1
                    && m.terminals.len() >= count
                    && m.terminals
                        .values()
                        .all(|t| t.model.lock().expect("terminal model").connected))
                .then_some(())
            })?;
        }
        "rev3" => {
            ensure!(pinned_rev == 3, "rev3 mode requires pinned_rev == 3");
            {
                let model = host.model.lock().expect("host model");
                ensure!(
                    model.protocol.bundled_tickets_used == 0
                        && model.protocol.data_connect_requests >= 1,
                    "rev 3 should use data.connect"
                );
            }
            host.commands.send(HostCommand::StopServer { epoch })?;
            wait(&host, "rev 3 local StopServer refusal", |m| {
                let notice = m.notice.as_deref()?;
                (notice.contains("API revision 4")
                    && notice.contains("revision 3")
                    && m.server_stop_result.as_deref() == Some(notice))
                .then_some(())
            })?;
            host.commands.send(HostCommand::Request {
                method: "session.set_label".into(),
                payload: json!({"session_id": sid, "label": "compat-rev3-alive"}),
            })?;
            wait(&host, "rev 3 server still alive after refused stop", |m| {
                m.sessions
                    .iter()
                    .any(|s| s.session_id == sid && s.label == "compat-rev3-alive")
                    .then_some(())
            })?;
        }
        "rev7" => {
            ensure!(pinned_rev == 7, "rev7 mode requires pinned_rev == 7");
            let model = host.model.lock().expect("host model");
            ensure!(
                model.protocol.bundled_tickets_used == 0
                    && model.protocol.data_connect_requests >= 1,
                "rev 7 should omit data_tickets and use data.connect: bundled={}, data_connect={}",
                model.protocol.bundled_tickets_used,
                model.protocol.data_connect_requests
            );
        }
        "bundled" => {
            ensure!(pinned_rev >= 8, "bundled mode requires pinned_rev >= 8");
            let model = host.model.lock().expect("host model");
            ensure!(
                model.protocol.bundled_tickets_used >= 1
                    && model.protocol.data_connect_requests == 0,
                "rev {pinned_rev} should use bundled tickets: bundled={}, data_connect={}",
                model.protocol.bundled_tickets_used,
                model.protocol.data_connect_requests
            );
        }
        "stop" => {
            ensure!(pinned_rev == 4, "stop mode requires pinned_rev == 4");
            {
                let model = host.model.lock().expect("host model");
                ensure!(
                    model.protocol.bundled_tickets_used == 0
                        && model.protocol.data_connect_requests >= 1,
                    "rev 4 should use data.connect"
                );
            }
            host.commands.send(HostCommand::StopServer { epoch })?;
            wait(&host, "rev 4 StopServer accepted", |m| {
                m.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("Server stop accepted"))
                    .then_some(())
            })?;
        }
        other => bail!("unknown mode: {other}"),
    }

    let summary = {
        let m = host.model.lock().expect("host model");
        json!({
            "mode": mode,
            "api_revision": m.protocol.api_revision,
            "api_revisions": m.server_info.api_revisions,
            "bootstrap_requests": m.protocol.bootstrap_requests,
            "bundled_tickets_used": m.protocol.bundled_tickets_used,
            "data_connect_requests": m.protocol.data_connect_requests,
            "panes": pane_count(&m, &sid),
        })
    };
    drop(host);
    ensure!(
        wait_for_hosts(Duration::from_secs(3)),
        "host worker did not stop cleanly"
    );
    if mode == "bundled" && pinned_rev >= 24 {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                verify_creation(&endpoint, pinned_rev).await?;
                verify_wire_changes(&endpoint, pinned_rev).await
            })?;
    }
    println!("{summary}");
    Ok(())
}
