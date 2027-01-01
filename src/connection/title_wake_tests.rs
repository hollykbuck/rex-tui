use super::*;

fn view(active: &str) -> session::ViewResponse {
    session::ViewResponse {
        active_window_id: Some(active.into()),
        windows: ["front", "back"]
            .map(|id| session::Window {
                window_id: Some(id.into()),
                layers: vec![session::Layer {
                    blocks: vec![session::LayerBlock {
                        block_id: Some(id.into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            })
            .into(),
        ..Default::default()
    }
}

fn title(block: &str, text: &str, pid: u64) -> rexrs::Event {
    // Each report comes after the last: a server never sends a seq twice.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(10);
    rexrs::Event {
        name: "block_event".into(),
        seq: SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        session_id: Some(SESSION.into()),
        payload: json!({"block_id":block,"creator_name":activity::TERMINAL,
            "name":"title_changed","payload":{"title":text,"owner":{"pid":pid}}}),
    }
}

#[tokio::test]
async fn title_events_store_immediately_and_only_wake_when_due() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (client, _socket) = tokio::join!(transport::control(&endpoint, None), async {
        let mut ws = accept(&listener, "rex.control.v1").await;
        welcome(&mut ws, 10).await;
        ws
    });
    let mut control = client.unwrap();
    tokio::time::pause();
    // Count every attempted wake, even when the consumer hasn't taken the previous one.
    let (sender, wakes) = flume::unbounded();
    let shared = Shared {
        dial: Default::default(),
        wake: title_wake::HostWake::new(sender),
        model: Arc::new(Mutex::new(HostModel {
            selected: Some(SESSION.into()),
            views: HashMap::from([(SESSION.into(), view("front"))]),
            visible: true,
            ..Default::default()
        })),
    };
    let mut state = ControlState::default();
    let mut sweep = status_sweep::Reader::default();
    let mut workers = HashMap::new();
    macro_rules! event {
        ($ev:expr) => {
            handle_event(
                $ev,
                &mut control,
                &shared,
                &mut workers,
                &mut state,
                &mut sweep,
                &keymap::Declared::default(),
                &mut Default::default(),
                &mut Default::default(),
            )
            .await
            .unwrap()
        };
    }
    let count = || wakes.drain().count();
    for (block, interval) in [("back", 2000), ("front", 250)] {
        tokio::time::advance(Duration::from_secs(5)).await;
        event!(title(block, " \t", 1));
        assert_eq!(count(), 0, "clearing a missing title");
        event!(title(block, "first", 1));
        assert_eq!(count(), 1, "first after quiet");
        event!(title(block, " first ", 1));
        tokio::time::advance(Duration::from_secs(5)).await;
        shared.wake.flush_due();
        assert_eq!(count(), 0, "same parsed title neither wakes nor schedules");
        event!(title(block, "first", 2));
        assert_eq!(count(), 1, "owner change matters to generated titles");
        for text in ["second", "third", "last"] {
            event!(title(block, text, 2));
            assert_eq!(shared.model.lock().unwrap().title(block), Some(text));
        }
        let mut other = title("offscreen", "another session", 3);
        other.session_id = Some("elsewhere".into());
        event!(other);
        tokio::time::advance(Duration::from_millis(interval - 1)).await;
        shared.wake.flush_due();
        assert_eq!(count(), 0, "{block} burst");
        tokio::time::advance(Duration::from_millis(1)).await;
        shared.wake.flush_due();
        assert_eq!(count(), 1, "{block} deadline");
        assert_eq!(shared.model.lock().unwrap().title(block), Some("last"));
        tokio::time::advance(Duration::from_secs(5)).await;
        shared.wake.flush_due();
        assert_eq!(count(), 0, "idle");
    }

    // A host switch, a new active window, and a bell each deliver a waiting title.
    shared.update(|m| m.visible = false);
    count();
    for (i, text) in ["show host", "show tab", "bell"].into_iter().enumerate() {
        let block = if i == 0 { "front" } else { "back" };
        event!(title(block, "starting", 2));
        assert_eq!(count(), 1);
        event!(title(block, text, 2));
        if i == 0 {
            tokio::time::advance(Duration::from_millis(250)).await;
            shared.wake.flush_due();
        }
        assert_eq!(count(), 0);
        match i {
            0 => apply_visibility(
                Visible::Selected,
                &endpoint,
                &shared,
                &flume::unbounded().0,
                &mut workers,
                &mut state,
            ),
            1 => replace_view(&shared, &mut state, &mut sweep, SESSION, view("back")),
            _ => {
                let mut bell = title("back", "", 0);
                bell.payload["name"] = json!("bell");
                event!(bell);
            }
        }
        assert_eq!(count(), 1);
        assert_eq!(shared.model.lock().unwrap().title(block), Some(text));
        tokio::time::advance(Duration::from_secs(5)).await;
        shared.wake.flush_due();
        assert_eq!(count(), 0, "no trailing wake after {text}");
    }

    event!(title("back", "before disconnect", 2));
    event!(title("back", "pending", 2));
    assert_eq!(count(), 1);
    shared.status("Disconnected", false);
    shared.status("Connected", true);
    assert_eq!(count(), 2);
    event!(title("back", "new connection", 2));
    assert_eq!(count(), 1, "new connection gets its own first wake");
    tokio::time::advance(Duration::from_secs(5)).await;
    shared.wake.flush_due();
    assert_eq!(count(), 0);
}

#[tokio::test]
async fn host_loop_delivers_the_final_hidden_title_without_another_event() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    let mut ws = accept(&listener, "rex.control.v1").await;
    welcome(&mut ws, 10).await;
    let request = recv(&mut ws).await;
    reply(&mut ws, &request, 1, json!(boot())).await;
    // Fence startup wakes before sending titles. Navigating to the already-selected
    // session with no target window completes locally in the host loop.
    host.commands
        .send(HostCommand::Navigate {
            id: 1,
            session: SESSION.into(),
            window: None,
            deadline: Instant::now() + Duration::from_secs(8),
        })
        .unwrap();
    until(&host, |m| m.navigation_result == Some((1, true))).await;
    host.wake.drain().for_each(drop);
    for (seq, text) in [(2, "first"), (3, "last")] {
        let ev = title("background", text, 1);
        send(
            &mut ws,
            json!({"type":"event","seq":seq,"payload":{"type":"session_event",
            "payload":{"session_id":SESSION,"event":{"type":ev.name,"payload":ev.payload}}}}),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                host.wake.recv_async().await.unwrap();
                if host.model.lock().unwrap().title("background") == Some(text) {
                    break;
                }
            }
        })
        .await
        .expect("a wake must deliver the title even if the spinner stops");
    }
    drop(host);
    assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
}

fn wake_counter() -> (Shared, flume::Receiver<()>) {
    // Count every attempted wake, even when the consumer hasn't taken the previous one.
    let (sender, wakes) = flume::unbounded();
    let shared = Shared {
        dial: Default::default(),
        wake: title_wake::HostWake::new(sender),
        model: Default::default(),
    };
    (shared, wakes)
}

#[test]
fn a_repeated_progress_report_does_not_wake_the_host() {
    use activity::{BlockEvent::Progress, TerminalProgress::*};
    let (shared, wakes) = wake_counter();
    let count = || wakes.drain().count();
    let report = |progress| shared.block_event(SESSION, "front".into(), Progress(progress));
    let shown = || shared.model.lock().unwrap().progress.get("front").copied();

    report(None);
    assert_eq!(count(), 0, "removing a report that was never made");
    report(Some(Indeterminate));
    assert_eq!((count(), shown()), (1, Some(Indeterminate)));
    // A program's keep-alive: the same report, many times a second.
    for _ in 0..50 {
        report(Some(Indeterminate));
    }
    assert_eq!((count(), shown()), (0, Some(Indeterminate)));

    report(Some(Set(Some(40))));
    assert_eq!((count(), shown()), (1, Some(Set(Some(40)))));
    report(Some(Set(Some(40))));
    assert_eq!(count(), 0, "the same percentage again");
    report(Some(Set(Some(41))));
    assert_eq!((count(), shown()), (1, Some(Set(Some(41)))));
    report(Some(Paused(Some(41))));
    assert_eq!((count(), shown()), (1, Some(Paused(Some(41)))));

    report(None);
    assert_eq!((count(), shown()), (1, None));
    report(None);
    assert_eq!(count(), 0, "already removed");

    // Another pane reporting the same thing is still news.
    shared.block_event(SESSION, "back".into(), Progress(Some(Indeterminate)));
    report(Some(Indeterminate));
    assert_eq!(count(), 2);
}

#[test]
fn repeated_process_reports_do_not_wake_the_host() {
    use activity::BlockEvent::Process;
    use titles::Place;

    let (shared, wakes) = wake_counter();
    let count = || wakes.drain().count();
    let send = |event| shared.block_event(SESSION, "front".into(), event);
    let make = |name: Option<&str>,
                executable: Option<&str>,
                script: Option<&str>,
                pids: &[u64],
                cwd: Option<&str>,
                home: Option<&str>,
                shell: Option<u64>| Process {
        name: name.map(str::to_owned),
        executable: executable.map(str::to_owned),
        script: script.map(str::to_owned),
        pids: pids.to_vec(),
        place: Place {
            cwd: cwd.map(str::to_owned),
            home: home.map(str::to_owned),
            shell,
        },
    };

    // An empty report for an unknown pane changes nothing.
    send(make(None, None, None, &[], None, None, None));
    assert_eq!(count(), 0);
    assert!(shared.model.lock().unwrap().places.is_empty());

    send(make(
        Some("serve.py"),
        Some("python3"),
        Some("/home/u/serve.py"),
        &[20, 10],
        Some("/home/u/app"),
        Some("/home/u"),
        Some(10),
    ));
    assert_eq!(count(), 1);

    // Exact repeat wakes nothing.
    send(make(
        Some("serve.py"),
        Some("python3"),
        Some("/home/u/serve.py"),
        &[20, 10],
        Some("/home/u/app"),
        Some("/home/u"),
        Some(10),
    ));
    assert_eq!(count(), 0);

    // Events from older servers omit `home`; keeping the stored home is also a no-op.
    send(make(
        Some("serve.py"),
        Some("python3"),
        Some("/home/u/serve.py"),
        &[20, 10],
        Some("/home/u/app"),
        None,
        Some(10),
    ));
    assert_eq!(count(), 0);
    assert_eq!(
        shared.model.lock().unwrap().places["front"].home.as_deref(),
        Some("/home/u")
    );

    // Every individual field change still wakes.
    send(make(
        Some("serve.py"),
        Some("python3"),
        Some("/home/u/serve.py"),
        &[20, 10],
        Some("/home/u/other"),
        None,
        Some(10),
    ));
    assert_eq!(count(), 1, "cwd change");
    send(make(
        Some("serve.py"),
        Some("python3.13"),
        Some("/home/u/serve.py"),
        &[20, 10],
        Some("/home/u/other"),
        None,
        Some(10),
    ));
    assert_eq!(count(), 1, "executable change");
    send(make(
        Some("serve.py"),
        Some("python3.13"),
        Some("/home/u/v2/serve.py"),
        &[20, 10],
        Some("/home/u/other"),
        None,
        Some(10),
    ));
    assert_eq!(count(), 1, "script change");
    send(make(
        Some("serve.py"),
        Some("python3.13"),
        Some("/home/u/v2/serve.py"),
        &[21, 20, 10],
        Some("/home/u/other"),
        None,
        Some(10),
    ));
    assert_eq!(count(), 1, "foreground pid chain change");
    send(make(
        Some("zsh"),
        Some("zsh"),
        None,
        &[10],
        Some("/home/u/other"),
        None,
        Some(10),
    ));
    assert_eq!(count(), 1, "program change");

    // Clearing fields once wakes; repeating the cleared state does not.
    send(make(None, None, None, &[], None, None, None));
    assert_eq!(count(), 1);
    send(make(None, None, None, &[], None, None, None));
    assert_eq!(count(), 0);
}

#[test]
fn repeated_status_reports_and_absent_removals_do_not_wake_the_host() {
    use activity::{
        BlockEvent::{StatusChanged, StatusRemoved},
        BlockedKind, ProgramState, StatusRecord,
        time::Age,
    };
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    let (shared, wakes) = wake_counter();
    let count = || wakes.drain().count();
    let now = Instant::now();
    let wall = UNIX_EPOCH + Duration::from_secs(7200);
    let reported_age = |ts: &str| Age::read_back(ts, now, wall);
    let working =
        |msg: Option<&str>, progress: Option<u8>, age: Option<Age>, live: bool| StatusRecord {
            state: ProgramState::Working,
            msg: msg.map(str::to_owned),
            progress,
            live,
            age,
            ..Default::default()
        };

    // Removing from an empty pane does not wake.
    shared.block_event(
        SESSION,
        "front".into(),
        StatusRemoved {
            ids: vec!["".into()],
        },
    );
    assert_eq!(count(), 0);

    // A read-back record followed by an identical live report must wake so `live` turns true.
    let read_back = working(
        Some("building"),
        Some(10),
        reported_age("1970-01-01T01:59:00Z"),
        false,
    );
    shared
        .model
        .lock()
        .unwrap()
        .activity
        .insert("front".into(), [("".into(), read_back.clone())].into());
    shared.block_event(
        SESSION,
        "front".into(),
        StatusChanged {
            id: "".into(),
            record: working(
                Some("building"),
                Some(10),
                reported_age("1970-01-01T01:59:30Z"),
                true,
            ),
        },
    );
    assert_eq!(count(), 1, "read-back -> live transition must wake");
    let kept_age = shared.model.lock().unwrap().activity["front"][""].age;
    assert_eq!(kept_age, read_back.age, "original age is kept");

    // Repeating the same live report (even with a newer `updated_at`) does not wake.
    for _ in 0..10 {
        shared.block_event(
            SESSION,
            "front".into(),
            StatusChanged {
                id: "".into(),
                record: working(
                    Some("building"),
                    Some(10),
                    reported_age("1970-01-01T02:00:00Z"),
                    true,
                ),
            },
        );
    }
    assert_eq!(count(), 0);
    assert_eq!(
        shared.model.lock().unwrap().activity["front"][""].age,
        kept_age
    );

    // Updating progress, message, or state still wakes.
    shared.block_event(
        SESSION,
        "front".into(),
        StatusChanged {
            id: "".into(),
            record: working(Some("building"), Some(25), None, true),
        },
    );
    assert_eq!(count(), 1, "progress change");
    shared.block_event(
        SESSION,
        "front".into(),
        StatusChanged {
            id: "".into(),
            record: working(Some("linking"), Some(25), None, true),
        },
    );
    assert_eq!(count(), 1, "message change");
    shared.block_event(
        SESSION,
        "front".into(),
        StatusChanged {
            id: "".into(),
            record: StatusRecord {
                state: ProgramState::Blocked,
                kind: Some(BlockedKind::Question),
                live: true,
                ..Default::default()
            },
        },
    );
    assert_eq!(count(), 1, "state transition");

    // First report without an age, repeated without an age (no wake), then given an age (wakes).
    let ageless = StatusRecord {
        state: ProgramState::Working,
        live: true,
        ..Default::default()
    };
    shared.block_event(
        SESSION,
        "other".into(),
        StatusChanged {
            id: "".into(),
            record: ageless.clone(),
        },
    );
    assert_eq!(count(), 1);
    shared.block_event(
        SESSION,
        "other".into(),
        StatusChanged {
            id: "".into(),
            record: ageless,
        },
    );
    assert_eq!(count(), 0);
    shared.block_event(
        SESSION,
        "other".into(),
        StatusChanged {
            id: "".into(),
            record: StatusRecord {
                state: ProgramState::Working,
                live: true,
                age: Age::read_back(
                    "1970-01-01T02:00:00Z",
                    Instant::now(),
                    SystemTime::UNIX_EPOCH + Duration::from_secs(7200),
                ),
                ..Default::default()
            },
        },
    );
    assert_eq!(count(), 1, "newly supplied report age");

    // Removing a missing record id on an active pane does not wake; removing the real one does.
    shared.block_event(
        SESSION,
        "front".into(),
        StatusRemoved {
            ids: vec!["absent".into()],
        },
    );
    assert_eq!(count(), 0);
    shared.block_event(
        SESSION,
        "front".into(),
        StatusRemoved {
            ids: vec!["".into()],
        },
    );
    assert_eq!(count(), 1);
    shared.block_event(
        SESSION,
        "front".into(),
        StatusRemoved {
            ids: vec!["".into()],
        },
    );
    assert_eq!(count(), 0, "already removed");
}

#[test]
fn repeated_bells_and_notifications_always_wake_the_host() {
    use activity::BlockEvent::{Bell, Notification};

    let (shared, wakes) = wake_counter();
    let count = || wakes.drain().count();

    // Every bell is edge-triggered and must wake up to the queue cap.
    for _ in 0..3 {
        shared.block_event(SESSION, "front".into(), Bell);
    }
    assert_eq!(count(), 3);
    assert_eq!(shared.model.lock().unwrap().bells.len(), 3);

    // Every desktop notification is edge-triggered even with identical title and body.
    for _ in 0..3 {
        shared.block_event(
            SESSION,
            "front".into(),
            Notification {
                title: "Build".into(),
                body: "Done".into(),
            },
        );
    }
    assert_eq!(count(), 3);
    assert_eq!(shared.model.lock().unwrap().notices.len(), 3);

    // Once the 32-item cap is reached, dropped extras do not wake.
    for _ in 3..32 {
        shared.block_event(SESSION, "front".into(), Bell);
        shared.block_event(
            SESSION,
            "front".into(),
            Notification {
                title: "Build".into(),
                body: "Done".into(),
            },
        );
    }
    assert_eq!(count(), 58);
    shared.block_event(SESSION, "front".into(), Bell);
    shared.block_event(
        SESSION,
        "front".into(),
        Notification {
            title: "Build".into(),
            body: "Done".into(),
        },
    );
    assert_eq!(count(), 0);
}
