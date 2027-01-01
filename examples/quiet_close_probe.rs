//! Drive the production host worker against the disposable server from
//! quiet-close-private.py: the "If a program is running" check sees a fresh shell as idle and a
//! program in front as busy, and a silent close held for 600 s comes back with Undo close.
use anyhow::{Context, Result, ensure};
use rex_tui::{
    connection::{
        Command, Connection, HostCommand, HostConnection, HostModel, HumanClose,
        MAX_UNDO_CLOSE_SECS,
        quiet_close::{Closing, quiet},
    },
    layout::shell_layout,
};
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

fn shell(term: &Connection, text: &str) -> Result<()> {
    term.commands.try_send(Command::Paste(text.into()))?;
    term.commands.try_send(Command::Key(json!({
        "key":"enter","mods":"","text":"","action":"press","composing":false
    })))?;
    Ok(())
}

fn output(host: &HostConnection, term: &Connection, expected: &str) -> Result<()> {
    wait(host, expected, |_| {
        let terminal = term.model.lock().unwrap();
        let frame = terminal.frame.as_ref()?;
        frame
            .cells
            .iter()
            .any(|row| {
                row.iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .contains(expected)
            })
            .then_some(())
    })
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(args.len() == 2, "private Unix endpoint required");
    let path = Path::new(
        args[1]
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
                .is_some_and(|n| n.starts_with("rex-quiet-close-")),
        "only the fixture's private socket is accepted"
    );
    let host = HostConnection::spawn(
        args[1].clone(),
        None,
        Some(rex_tui::connection::NewSession {
            label: Some("quiet".into()),
            shell: Some("/bin/sh".into()),
            ..Default::default()
        }),
        None,
        true,
        None,
    );
    let (sid, anchor) = wait(&host, "session", |m| {
        m.connected.then_some(())?;
        Some((m.selected.clone()?, m.focused()?.to_owned()))
    })?;
    let revision = host.model.lock().unwrap().protocol.api_revision;
    println!("negotiated API {revision:?}");
    host.commands.send(HostCommand::Request {
        method: "session.new_split".into(),
        payload: json!({"session_id":sid,"anchor_id":anchor,"direction":"horizontal",
            "side":"after","layout":shell_layout(Some("/bin/sh"), None),"focus":true}),
    })?;
    let split = wait(&host, "new split", |m| {
        m.focused().filter(|b| *b != anchor).map(str::to_owned)
    })?;
    let blocks = [split.clone()];
    let pane = Closing::Panes {
        session: &sid,
        blocks: &blocks,
    };

    let started = Instant::now();
    wait(&host, "a fresh shell reads as idle", |m| {
        (quiet(m, pane) && quiet(m, Closing::Session(&sid))).then_some(())
    })?;
    println!(
        "fresh split and whole session read idle after {} ms",
        started.elapsed().as_millis()
    );

    let term = wait(&host, "live split", |m| {
        let term = m.terminals.get(&split)?;
        term.model.lock().unwrap().connected.then(|| term.clone())
    })?;
    shell(&term, "sleep 3; echo slept")?;
    wait(&host, "a program in front reads as busy", |m| {
        (!quiet(m, pane) && !quiet(m, Closing::Session(&sid))).then_some(())
    })?;
    println!("sleep in front: the pane and the session ask");
    output(&host, &term, "slept")?;
    wait(&host, "the shell is back in front", |m| {
        quiet(m, pane).then_some(())
    })?;
    println!("sleep ended: the pane reads idle again");

    shell(&term, "quiet_held=alive; echo ready-$quiet_held")?;
    output(&host, &term, "ready-alive")?;
    wait(&host, "idle before closing", |m| {
        quiet(m, pane).then_some(())
    })?;
    host.commands.send(HostCommand::Close {
        kind: HumanClose::Pane,
        payload: json!({"session_id":sid,"block_id":split}),
        epoch: None,
        undo_for_secs: Some(MAX_UNDO_CLOSE_SECS),
    })?;
    wait(&host, "pane closed without error", |m| {
        let gone = m.views.get(&sid).is_some_and(|v| {
            v.windows
                .iter()
                .flat_map(|w| &w.layers)
                .flat_map(|l| &l.blocks)
                .all(|b| b.block_id.as_deref() != Some(&split))
        });
        (m.connected && m.notice.is_none() && gone).then_some(())
    })?;
    println!("closed with undoable_for_secs {MAX_UNDO_CLOSE_SECS}, accepted");
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands.send(HostCommand::UndoClose { epoch })?;
    let restored = wait(&host, "restored split", |m| {
        let term = m.terminals.get(&split)?;
        term.model.lock().unwrap().connected.then(|| term.clone())
    })?;
    shell(&restored, "echo back-$quiet_held")?;
    output(&host, &restored, "back-alive")?;
    println!("Undo close restored the same live shell");

    drop(host);
    ensure!(
        rex_tui::connection::wait_for_hosts(Duration::from_secs(3)),
        "worker did not stop"
    );
    Ok(())
}
