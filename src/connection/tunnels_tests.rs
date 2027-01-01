//! Native `rex forward` tests against a mock Rex control/data socket and real loopback
//! sockets.
use super::*;
use crate::connection::tunnels::{TunnelEndpoint, TunnelRequest, TunnelRole, TunnelState};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rexrs::api::session;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const DATA_PROTOCOL: &str = "rex.data.bytes.v1";
const TICKET: &str = "AAAAAAAAAAAAAAAAAAAAAA";
const TUNNEL_BLOCK: &str = "block:00000000-0000-0000-0000-000000000077";

fn tunnel_boot() -> session::BootstrapResponse {
    session::BootstrapResponse {
        client_id: "client:test".into(),
        attach_all: session::AttachAllResponse {
            sessions: vec![session::Session {
                session_id: SESSION.into(),
                label: "work".into(),
            }],
        },
        selected_session: Some(session::SelectedSession {
            session: session::Session {
                session_id: SESSION.into(),
                label: "work".into(),
            },
            view: session::ViewResponse {
                session_id: Some(SESSION.into()),
                label: Some("work".into()),
                revision: 1,
                ..Default::default()
            },
        }),
        ..Default::default()
    }
}

async fn bootstrap_control(ws: &mut WebSocketStream<TcpStream>, revision: u32) {
    welcome(ws, revision).await;
    let req = recv(ws).await;
    assert_eq!(req["method"], "session.bootstrap");
    send(
        ws,
        json!({"type":"response","id":req["id"],"seq":1,"payload":tunnel_boot()}),
    )
    .await;
}

async fn tunnel_info_reply(ws: &mut WebSocketStream<TcpStream>, request: &Value, info: Value) {
    reply(ws, request, 2, info).await;
}

async fn data_handshake(ws: &mut WebSocketStream<TcpStream>) {
    let hello = ws.next().await.unwrap().unwrap().into_data();
    assert_eq!(hello[0], 1);
    assert_eq!(
        &hello[1..],
        URL_SAFE_NO_PAD.decode(TICKET).unwrap().as_slice()
    );
    let mut welcome = vec![0u8; 32];
    welcome[0] = 0x81;
    welcome[24] = 1;
    ws.send(Message::Binary(welcome.into())).await.unwrap();
}

#[tokio::test]
async fn dial_forward_creates_a_detached_block_and_relays_loopback_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        assert_eq!(create["method"], "session.new_block");
        assert_eq!(create["payload"]["session_id"], SESSION);
        assert_eq!(create["payload"]["flavor"], "com.superlogical.tunnel.dial");
        let options = &create["payload"]["options"];
        assert_eq!(options["host"], "127.0.0.1");
        assert_eq!(options["port"], 9000);
        let client_address = options["client_address"].as_str().unwrap();
        assert!(client_address.starts_with("127.0.0.1:"));
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        assert_eq!(info["method"], "com.superlogical.tunnel.info");
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({
                "flavor":"dial", "target":"127.0.0.1:9000",
                "client_address":client_address, "connections":0
            }),
        )
        .await;

        // A local connection asks the control connection for a ticket.
        let connect = recv(&mut ws).await;
        assert_eq!(connect["method"], "data.connect");
        assert_eq!(connect["payload"]["session_id"], SESSION);
        assert_eq!(connect["payload"]["block_id"], TUNNEL_BLOCK);
        assert_eq!(connect["payload"]["subprotocol"], DATA_PROTOCOL);
        let data_ref = connect["payload"]["data_ref_id"].as_str().unwrap();
        assert!(data_ref.starts_with("conn:"));
        reply(&mut ws, &connect, 3, json!({"ticket": TICKET})).await;

        let mut data = accept(&listener, DATA_PROTOCOL).await;
        data_handshake(&mut data).await;
        // Echo a message back, then end that direction with an empty binary message.
        let got = data.next().await.unwrap().unwrap().into_data();
        assert_eq!(&got[..], b"ping");
        data.send(Message::Binary(b"pong".to_vec().into()))
            .await
            .unwrap();
        data.send(Message::Binary(Vec::new().into())).await.unwrap();
        data.send(Message::Close(Some(
            tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: 1000.into(),
                reason: "".into(),
            },
        )))
        .await
        .unwrap();
        let mut close_reply = ws.next().await;
        let _ = &mut close_reply;
        let _ = (client_address, data_ref);
    });

    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::Local {
                session: SESSION.into(),
                listen: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 0,
                },
                target: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 9000,
                },
            },
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.state == TunnelState::Active)
    })
    .await;
    let local = host.model.lock().unwrap().tunnels[0]
        .local_address
        .clone()
        .unwrap();
    let mut local_client = tokio::net::TcpStream::connect(&local).await.unwrap();
    local_client.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    local_client.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"pong");
    let mut eof = [0u8; 1];
    assert_eq!(local_client.read(&mut eof).await.unwrap(), 0);
    // The view is the parsed info merged with the local listener.
    let view = host.model.lock().unwrap().tunnels[0].clone();
    assert_eq!(view.role, TunnelRole::Local);
    assert_eq!(view.listen_display(), local);
    assert!(view.managed);
    assert_eq!(view.target.as_deref(), Some("127.0.0.1:9000"));
    drop(local_client);
    drop(host);
    server.await.unwrap();

    // The local listener is gone once the host connection went away.
    assert!(tokio::net::TcpStream::connect(&local).await.is_err());
}

#[tokio::test]
async fn remote_forward_answers_only_its_owner_and_relays_to_local_target() {
    // A local TCP echo target on this machine.
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = echo.local_addr().unwrap();
    let echo_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = echo.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        assert_eq!(create["method"], "session.new_block");
        assert_eq!(
            create["payload"]["flavor"],
            "com.superlogical.tunnel.listen"
        );
        let options = &create["payload"]["options"];
        let port = echo_addr.port();
        assert_eq!(options["client_target"], json!(format!("127.0.0.1:{port}")));
        let answer = create["payload"]["options"]["address"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(answer, "127.0.0.1");
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        assert_eq!(info["method"], "com.superlogical.tunnel.info");
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({
                "flavor":"listen", "address":"127.0.0.1:45678",
                "client_target":format!("127.0.0.1:{port}"), "connections":0,
                "last_owner":"client:test"
            }),
        )
        .await;

        // Another client's event must not be answered.
        send(
            &mut ws,
            json!({"type":"event","seq":2,"payload":{"type":"session_event","payload":{
                "session_id":SESSION,"event":{"type":"block_event","payload":{
                    "creator_name":"com.superlogical.tunnel","name":"connection_requested",
                    "block_id":TUNNEL_BLOCK,
                    "payload":{"ref":"conn:other","peer":"127.0.0.1:5000","client":"client:other"}
                }}
            }}}),
        )
        .await;
        // Our connection request arrives.
        send(
            &mut ws,
            json!({"type":"event","seq":3,"payload":{"type":"session_event","payload":{
                "session_id":SESSION,"event":{"type":"block_event","payload":{
                    "creator_name":"com.superlogical.tunnel","name":"connection_requested",
                    "block_id":TUNNEL_BLOCK,
                    "payload":{"ref":"conn:ours","peer":"127.0.0.1:5001","client":"client:test"}
                }}
            }}}),
        )
        .await;
        let connect = recv(&mut ws).await;
        assert_eq!(connect["method"], "data.connect");
        assert_eq!(connect["payload"]["data_ref_id"], "conn:ours");
        assert_eq!(connect["payload"]["session_id"], SESSION);
        assert_eq!(connect["payload"]["block_id"], TUNNEL_BLOCK);
        assert_eq!(connect["payload"]["subprotocol"], DATA_PROTOCOL);
        reply(&mut ws, &connect, 4, json!({"ticket": TICKET})).await;

        let mut data = accept(&listener, DATA_PROTOCOL).await;
        data_handshake(&mut data).await;
        data.send(Message::Binary(b"hello remote".to_vec().into()))
            .await
            .unwrap();
        let mut got = Vec::new();
        while got.len() < 12 {
            let frame = data.next().await.unwrap().unwrap();
            if let Message::Binary(bytes) = frame {
                if bytes.is_empty() {
                    break;
                }
                got.extend_from_slice(&bytes);
            }
        }
        assert_eq!(&got, b"hello remote");
        data.send(Message::Binary(b"from remote".to_vec().into()))
            .await
            .unwrap();
        // Server->client half-close.
        data.send(Message::Binary(Vec::new().into())).await.unwrap();
        // Local echo target sees EOF and closes; client then closes the data stream.
        data.send(Message::Close(Some(
            tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: 1000.into(),
                reason: "".into(),
            },
        )))
        .await
        .unwrap();
        // Wait for the client's close.
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(msg)) = data.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        })
        .await;
        let _ = done_tx.send(());
        let _ = finish_rx.await;
    });

    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::Remote {
                session: SESSION.into(),
                listen: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 0,
                },
                target: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: echo_addr.port(),
                },
            },
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.managed)
    })
    .await;
    let view = host.model.lock().unwrap().tunnels[0].clone();
    assert_eq!(view.role, TunnelRole::Remote);
    assert_eq!(view.listen_display(), "127.0.0.1:45678");
    assert_eq!(
        view.connect_display(),
        format!("127.0.0.1:{}", echo_addr.port())
    );
    assert_eq!(view.last_owner.as_deref(), Some("client:test"));
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .expect("server finished relay")
        .unwrap();
    let _ = finish_tx.send(());
    drop(host);
    server.await.unwrap();
    echo_task.abort();
}

#[test]
fn validation_gates_revisions_and_rejects_unsafe_paths() {
    let local = TunnelRequest::Local {
        session: SESSION.into(),
        listen: TunnelEndpoint::Tcp {
            host: "127.0.0.1".into(),
            port: 0,
        },
        target: TunnelEndpoint::Unix {
            path: "relative.sock".into(),
        },
    };
    assert!(local.validate(31).is_err());
    assert!(local.validate(28).unwrap_err().contains("absolute"));
    let ok = TunnelRequest::Local {
        session: SESSION.into(),
        listen: TunnelEndpoint::Tcp {
            host: "127.0.0.1".into(),
            port: 0,
        },
        target: TunnelEndpoint::Unix {
            path: "/run/app.sock".into(),
        },
    };
    assert!(ok.validate(31).is_ok());
    assert!(ok.validate(27).unwrap_err().contains("API 28"));
    let agent = TunnelRequest::SshAgent {
        session: SESSION.into(),
        agent: "/tmp/agent.sock".into(),
    };
    #[cfg(unix)]
    assert!(agent.validate(31).is_ok());
    #[cfg(not(unix))]
    assert!(agent.validate(31).unwrap_err().contains("not supported"));
    assert!(agent.validate(28).unwrap_err().contains("API 29"));
    assert!(agent.validate(13).unwrap_err().contains("API 14"));
    assert!(
        TunnelRequest::Remote {
            session: SESSION.into(),
            listen: TunnelEndpoint::Unix {
                path: "/tmp/x.sock".into(),
            },
            target: TunnelEndpoint::Tcp {
                host: "127.0.0.1".into(),
                port: 1,
            },
        }
        .validate(31)
        .is_ok()
    );
}

#[tokio::test]
async fn external_block_close_stops_local_listener_and_removes_the_row() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (observed_tx, observed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"dial", "target":"127.0.0.1:9000", "connections":0}),
        )
        .await;
        let _ = observed_rx.await;
        send(
            &mut ws,
            json!({"type":"event","seq":2,"payload":{"type":"session_event","payload":{
                "session_id":SESSION,"event":{"type":"block_closed","payload":{
                    "block_id":TUNNEL_BLOCK
                }}
            }}}),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::Local {
                session: SESSION.into(),
                listen: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 0,
                },
                target: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 9000,
                },
            },
        })
        .unwrap();
    until(&host, |m| !m.tunnels.is_empty()).await;
    let local = host.model.lock().unwrap().tunnels[0]
        .local_address
        .clone()
        .unwrap();
    observed_tx.send(()).unwrap();
    until(&host, |m| m.tunnels.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(tokio::net::TcpStream::connect(&local).await.is_err());
    drop(host);
    server.await.unwrap();
}

#[tokio::test]
async fn listing_parses_info_and_shows_orphans_and_away_tunnels() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let list = recv(&mut ws).await;
        assert_eq!(list["method"], "session.list_blocks");
        assert_eq!(list["payload"]["session_id"], SESSION);
        reply(
            &mut ws,
            &list,
            2,
            json!({"blocks":[
                {"block_id":"block:away","label":"fwd -L here","creator_name":"com.superlogical.tunnel",
                 "flavor":"com.superlogical.tunnel.dial","placement":"detached","owner":"client:test"},
                {"block_id":"block:orphan","label":"fwd -R gone","creator_name":"com.superlogical.tunnel",
                 "flavor":"com.superlogical.tunnel.listen","placement":"detached"},
                {"block_id":"block:shell","label":"shell","creator_name":"com.superlogical.terminal",
                 "flavor":"com.superlogical.terminal.shell","placement":"placed"}
            ]}),
        )
        .await;
        let mut seen = Vec::new();
        for _ in 0..2 {
            let info = recv(&mut ws).await;
            assert_eq!(info["method"], "com.superlogical.tunnel.info");
            let block = info["payload"]["block_id"].as_str().unwrap().to_owned();
            seen.push(block.clone());
            let body = if block == "block:away" {
                json!({"flavor":"dial","target":"127.0.0.1:9000","client_address":"127.0.0.1:4000",
                    "last_owner":"client:test","connections":2})
            } else {
                json!({"flavor":"listen","address":"127.0.0.1:5000","client_target":"127.0.0.1:3000",
                    "last_owner":"client:old","connections":0})
            };
            tunnel_info_reply(&mut ws, &info, body).await;
        }
        seen.sort();
        assert_eq!(seen, ["block:away", "block:orphan"]);
        let _ = done_tx.send(());
        let _ = ws.next().await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::WatchTunnels {
            epoch,
            session: Some(SESSION.into()),
            all: false,
        })
        .unwrap();
    until(&host, |m| m.tunnels_loaded && m.tunnels.len() == 2).await;
    {
        let m = host.model.lock().unwrap();
        let away = m
            .tunnels
            .iter()
            .find(|v| v.block_id == "block:away")
            .unwrap();
        assert_eq!(away.state, TunnelState::Away);
        assert_eq!(away.role, TunnelRole::Local);
        assert_eq!(away.connections, 2);
        assert_eq!(away.target.as_deref(), Some("127.0.0.1:9000"));
        assert_eq!(away.client_address.as_deref(), Some("127.0.0.1:4000"));
        assert!(!away.managed);
        let orphan = m
            .tunnels
            .iter()
            .find(|v| v.block_id == "block:orphan")
            .unwrap();
        assert_eq!(orphan.state, TunnelState::Orphaned);
        assert_eq!(orphan.role, TunnelRole::Remote);
        assert_eq!(orphan.address.as_deref(), Some("127.0.0.1:5000"));
        assert_eq!(orphan.client_target.as_deref(), Some("127.0.0.1:3000"));
        assert_eq!(orphan.last_owner.as_deref(), Some("client:old"));
        assert_eq!(m.tunnels_error, None);
    }
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    drop(host);
    server.await.unwrap();
}

#[tokio::test]
async fn takeover_claims_an_orphan_and_restarts_its_local_relay() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        // First watch: one orphaned dial tunnel.
        let list = recv(&mut ws).await;
        assert_eq!(list["method"], "session.list_blocks");
        reply(
            &mut ws,
            &list,
            2,
            json!({"blocks":[{
                "block_id":TUNNEL_BLOCK,"label":"fwd -L orphan",
                "creator_name":"com.superlogical.tunnel","flavor":"com.superlogical.tunnel.dial",
                "placement":"detached"
            }]}),
        )
        .await;
        let info = recv(&mut ws).await;
        assert_eq!(info["method"], "com.superlogical.tunnel.info");
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"dial","target":"127.0.0.1:9000",
                "client_address":"127.0.0.1:0","last_owner":"client:old","connections":0}),
        )
        .await;
        let claim = recv(&mut ws).await;
        assert_eq!(claim["method"], "session.own_block");
        assert_eq!(claim["payload"]["session_id"], SESSION);
        assert_eq!(claim["payload"]["block_ids"], json!([TUNNEL_BLOCK]));
        assert_eq!(claim["payload"]["mode"], "take");
        reply(
            &mut ws,
            &claim,
            3,
            json!({"blocks":[{"block_id":TUNNEL_BLOCK,"owner":"client:test"}]}),
        )
        .await;
        // Takeover schedules the watched list to be read again.
        let list = recv(&mut ws).await;
        assert_eq!(list["method"], "session.list_blocks");
        reply(
            &mut ws,
            &list,
            2,
            json!({"blocks":[{
                "block_id":TUNNEL_BLOCK,"label":"fwd -L orphan",
                "creator_name":"com.superlogical.tunnel","flavor":"com.superlogical.tunnel.dial",
                "placement":"detached","owner":"client:test"
            }]}),
        )
        .await;
        let info = recv(&mut ws).await;
        assert_eq!(info["method"], "com.superlogical.tunnel.info");
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"dial","target":"127.0.0.1:9000",
                "client_address":"127.0.0.1:0","last_owner":"client:test","connections":0}),
        )
        .await;
        // A connection on the revived local listener asks for a ticket and relays.
        let connect = recv(&mut ws).await;
        assert_eq!(connect["method"], "data.connect");
        reply(&mut ws, &connect, 4, json!({"ticket": TICKET})).await;
        let mut data = accept(&listener, DATA_PROTOCOL).await;
        data_handshake(&mut data).await;
        let got = data.next().await.unwrap().unwrap().into_data();
        assert_eq!(&got[..], b"hi");
        data.send(Message::Binary(b"yo".to_vec().into()))
            .await
            .unwrap();
        data.send(Message::Binary(Vec::new().into())).await.unwrap();
        let _ = done_tx.send(());
        let _ = data.next().await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::WatchTunnels {
            epoch,
            session: Some(SESSION.into()),
            all: false,
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.state == TunnelState::Orphaned)
    })
    .await;
    host.commands
        .send(HostCommand::TakeoverTunnel {
            epoch,
            session: SESSION.into(),
            block: TUNNEL_BLOCK.into(),
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.managed && v.state == TunnelState::Active)
    })
    .await;
    let local = host.model.lock().unwrap().tunnels[0]
        .local_address
        .clone()
        .expect("takeover bound a local listener");
    let mut local_client = tokio::net::TcpStream::connect(&local).await.unwrap();
    local_client.write_all(b"hi").await.unwrap();
    let mut buf = [0u8; 2];
    local_client.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"yo");
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    drop(local_client);
    drop(host);
    server.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn unix_socket_dial_forward_is_0600_relays_and_cleans_up_on_close() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!(
        "rex-tunnel-unix-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let socket_path = root.join("local.sock");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        assert_eq!(create["method"], "session.new_block");
        assert_eq!(create["payload"]["options"]["path"], "~/app.sock");
        let client_address = create["payload"]["options"]["client_address"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(client_address.ends_with("local.sock"), "{client_address}");
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"dial","target":"/home/rex/app.sock","requested_path":"~/app.sock",
                "client_address":client_address,"connections":0}),
        )
        .await;
        let connect = recv(&mut ws).await;
        assert_eq!(connect["method"], "data.connect");
        reply(&mut ws, &connect, 3, json!({"ticket": TICKET})).await;
        let mut data = accept(&listener, DATA_PROTOCOL).await;
        data_handshake(&mut data).await;
        let got = data.next().await.unwrap().unwrap().into_data();
        assert_eq!(&got[..], b"unix");
        data.send(Message::Binary(b"sock".to_vec().into()))
            .await
            .unwrap();
        let close = recv(&mut ws).await;
        assert_eq!(close["method"], "block.close");
        assert_eq!(close["payload"]["session_id"], SESSION);
        assert_eq!(close["payload"]["block_id"], TUNNEL_BLOCK);
        reply(&mut ws, &close, 4, json!({})).await;
        let _ = done_tx.send(());
        let _ = ws.next().await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::Local {
                session: SESSION.into(),
                listen: TunnelEndpoint::Unix {
                    path: socket_path.display().to_string(),
                },
                target: TunnelEndpoint::Unix {
                    path: "~/app.sock".into(),
                },
            },
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.local_address.is_some())
    })
    .await;
    let mode = std::fs::metadata(&socket_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "local Unix socket permissions");
    let mut client = tokio::net::UnixStream::connect(&socket_path).await.unwrap();
    client.write_all(b"unix").await.unwrap();
    let mut buf = [0u8; 4];
    client.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"sock");
    let view = host.model.lock().unwrap().tunnels[0].clone();
    assert_eq!(view.target.as_deref(), Some("/home/rex/app.sock"));
    assert_eq!(view.requested_path.as_deref(), Some("~/app.sock"));
    host.commands
        .send(HostCommand::CloseTunnel {
            epoch,
            session: SESSION.into(),
            block: TUNNEL_BLOCK.into(),
        })
        .unwrap();
    until(&host, |m| m.tunnels.is_empty()).await;
    assert!(
        !socket_path.exists(),
        "local Unix socket removed after close"
    );
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    drop(client);
    drop(host);
    server.await.unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn ssh_agent_forward_relays_to_the_local_agent_socket() {
    let root = std::env::temp_dir().join(format!(
        "rex-tunnel-agent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let agent_path = root.join("agent.sock");
    let agent_listener = tokio::net::UnixListener::bind(&agent_path).unwrap();
    let agent_task = tokio::spawn(async move {
        let (mut stream, _) = agent_listener.accept().await.unwrap();
        let mut req = [0u8; 8];
        stream.read_exact(&mut req).await.unwrap();
        stream.write_all(&req).await.unwrap();
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let agent_text = agent_path.display().to_string();
    let server_agent = agent_text.clone();
    let server = tokio::spawn(async move {
        let agent_text = server_agent;
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        assert_eq!(create["method"], "session.new_block");
        assert_eq!(
            create["payload"]["flavor"],
            "com.superlogical.tunnel.listen"
        );
        assert_eq!(create["payload"]["options"]["ssh_agent"], true);
        assert_eq!(
            create["payload"]["options"]["client_target"],
            agent_text.as_str()
        );
        assert!(create["payload"]["options"].get("address").is_none());
        assert!(create["payload"]["options"].get("port").is_none());
        assert!(create["payload"]["options"].get("path").is_none());
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"listen","address":"/run/user/1000/rex/agent/x",
                "ssh_agent":true,"client_target":agent_text.clone(),"connections":0,
                "last_owner":"client:test"}),
        )
        .await;
        send(
            &mut ws,
            json!({"type":"event","seq":3,"payload":{"type":"session_event","payload":{
                "session_id":SESSION,"event":{"type":"block_event","payload":{
                    "creator_name":"com.superlogical.tunnel","name":"connection_requested",
                    "block_id":TUNNEL_BLOCK,
                    "payload":{"ref":"conn:agent","peer":"","client":"client:test"}
                }}
            }}}),
        )
        .await;
        let connect = recv(&mut ws).await;
        assert_eq!(connect["method"], "data.connect");
        assert_eq!(connect["payload"]["data_ref_id"], "conn:agent");
        reply(&mut ws, &connect, 4, json!({"ticket": TICKET})).await;
        let mut data = accept(&listener, DATA_PROTOCOL).await;
        data_handshake(&mut data).await;
        data.send(Message::Binary(b"agentreq".to_vec().into()))
            .await
            .unwrap();
        let mut got = Vec::new();
        while got.len() < 8 {
            if let Some(Ok(Message::Binary(bytes))) = data.next().await {
                if bytes.is_empty() {
                    break;
                }
                got.extend_from_slice(&bytes);
            }
        }
        assert_eq!(&got, b"agentreq");
        let _ = done_tx.send(());
        let _ = data.next().await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::SshAgent {
                session: SESSION.into(),
                agent: agent_text,
            },
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.role == TunnelRole::SshAgent && v.ssh_agent)
    })
    .await;
    let view = host.model.lock().unwrap().tunnels[0].clone();
    assert_eq!(view.listen_display(), "/run/user/1000/rex/agent/x");
    assert_eq!(view.connect_display(), agent_path.display().to_string());
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    agent_task.await.unwrap();
    drop(host);
    server.await.unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn owner_change_to_another_client_stops_the_local_listener() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let (observed_tx, observed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"dial","target":"127.0.0.1:9000","connections":0}),
        )
        .await;
        let _ = observed_rx.await;
        send(
            &mut ws,
            json!({"type":"event","seq":2,"payload":{"type":"block_owner_changed","payload":{
                "block_id":TUNNEL_BLOCK,"owner":"client:other"
            }}}),
        )
        .await;
        // A fence proves the client sends no further data.connect after losing ownership.
        let fence = recv(&mut ws).await;
        assert_eq!(fence["method"], "test.fence");
        reply(&mut ws, &fence, 3, json!({})).await;
        let _ = done_tx.send(());
        let _ = ws.next().await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::Local {
                session: SESSION.into(),
                listen: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 0,
                },
                target: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 9000,
                },
            },
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.managed)
    })
    .await;
    let local = host.model.lock().unwrap().tunnels[0]
        .local_address
        .clone()
        .unwrap();
    observed_tx.send(()).unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && !v.managed)
    })
    .await;
    let view = host.model.lock().unwrap().tunnels[0].clone();
    assert_eq!(view.owner.as_deref(), Some("client:other"));
    assert_eq!(view.state, TunnelState::Active);
    assert!(view.local_address.is_none());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if tokio::net::TcpStream::connect(&local).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("local listener stopped after ownership moved");
    host.commands
        .send(HostCommand::Request {
            method: "test.fence".into(),
            payload: json!({}),
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    drop(host);
    server.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn control_disconnect_stops_the_listener_and_removes_its_unix_socket() {
    let root = std::env::temp_dir().join(format!(
        "rex-tunnel-drop-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let socket_path = root.join("drop.sock");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let (drop_tx, drop_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"dial","target":"127.0.0.1:9000","connections":0}),
        )
        .await;
        let _ = done_tx.send(());
        // Keep the control socket open until the test has observed the forward, then drop
        // it without a close handshake so the worker reconnects.
        let _ = drop_rx.await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::Local {
                session: SESSION.into(),
                listen: TunnelEndpoint::Unix {
                    path: socket_path.display().to_string(),
                },
                target: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 9000,
                },
            },
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.local_address.is_some())
    })
    .await;
    assert!(socket_path.exists());
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    let _ = drop_tx.send(());
    server.await.unwrap();
    // Wait for the worker to notice and drop its local listener.
    tokio::time::timeout(Duration::from_secs(8), async {
        while socket_path.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("local Unix socket removed after control disconnect");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn concurrent_local_connections_each_get_their_own_data_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        bootstrap_control(&mut ws, 31).await;
        let create = recv(&mut ws).await;
        reply(
            &mut ws,
            &create,
            2,
            json!({"block_id": TUNNEL_BLOCK, "revision": 1}),
        )
        .await;
        let info = recv(&mut ws).await;
        tunnel_info_reply(
            &mut ws,
            &info,
            json!({"flavor":"dial","target":"127.0.0.1:9000","connections":0}),
        )
        .await;
        let mut refs = std::collections::HashSet::new();
        for _ in 0..2 {
            let connect = recv(&mut ws).await;
            assert_eq!(connect["method"], "data.connect");
            let data_ref = connect["payload"]["data_ref_id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(data_ref.starts_with("conn:"));
            assert!(refs.insert(data_ref), "each connection uses a fresh ref");
            reply(&mut ws, &connect, 3, json!({"ticket": TICKET})).await;
        }
        for _ in 0..2 {
            let mut data = accept(&listener, DATA_PROTOCOL).await;
            data_handshake(&mut data).await;
            let got = data.next().await.unwrap().unwrap().into_data();
            assert!(got.len() == 3, "each stream carries one local connection");
            data.send(Message::Binary(got.to_vec().into()))
                .await
                .unwrap();
            data.send(Message::Binary(Vec::new().into())).await.unwrap();
            data.send(Message::Close(Some(
                tokio_tungstenite::tungstenite::protocol::CloseFrame {
                    code: 1000.into(),
                    reason: "".into(),
                },
            )))
            .await
            .unwrap();
        }
        let _ = done_tx.send(());
        let _ = ws.next().await;
    });
    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await;
    let epoch = host.model.lock().unwrap().connection_epoch;
    host.commands
        .send(HostCommand::CreateTunnel {
            epoch,
            request: TunnelRequest::Local {
                session: SESSION.into(),
                listen: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 0,
                },
                target: TunnelEndpoint::Tcp {
                    host: "127.0.0.1".into(),
                    port: 9000,
                },
            },
        })
        .unwrap();
    until(&host, |m| {
        m.tunnels
            .iter()
            .any(|v| v.block_id == TUNNEL_BLOCK && v.local_address.is_some())
    })
    .await;
    let local = host.model.lock().unwrap().tunnels[0]
        .local_address
        .clone()
        .unwrap();
    let mut clients = Vec::new();
    for payload in [b"one", b"two"] {
        let local = local.clone();
        clients.push(tokio::spawn(async move {
            let mut stream = tokio::net::TcpStream::connect(&local).await.unwrap();
            stream.write_all(payload).await.unwrap();
            let mut got = [0u8; 3];
            stream.read_exact(&mut got).await.unwrap();
            got
        }));
    }
    for (client, expected) in clients.into_iter().zip([b"one", b"two"]) {
        let got = tokio::time::timeout(Duration::from_secs(5), client)
            .await
            .expect("local client finished")
            .unwrap();
        assert_eq!(&got, expected);
    }
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    drop(host);
    server.await.unwrap();
}
