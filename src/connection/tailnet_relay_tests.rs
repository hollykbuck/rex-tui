//! Saved tailnet hosts reached through this computer's Rex server (#432), end to end: a fake
//! local server on a private Unix socket answers `/api/tailnet/dial` and, once switched,
//! relays the bytes to a fake Rex over TLS that this client must verify for the saved name.
use super::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::io::{Read, Write};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};
use transport::{RelayBoard, TailnetRelay};

const ENDPOINT: &str = "https://studio.tail1234.ts.net";

/// A private folder short enough for a Unix socket on macOS, whose `TMPDIR` path alone
/// nearly fills `sun_path` (104 bytes).
fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("rt")
        .tempdir_in("/tmp")
        .unwrap()
}

fn server_tls() -> Arc<rustls::ServerConfig> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cert = CertificateDer::from(include_bytes!("fixtures/tailnet/leaf.der").to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        include_bytes!("fixtures/tailnet/leaf.key.der").to_vec(),
    ));
    Arc::new(
        rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
    )
}

/// A TLS client that trusts only the fixtures' test CA.
fn client_tls() -> tokio_tungstenite::Connector {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(
            include_bytes!("fixtures/tailnet/ca.der").to_vec(),
        ))
        .unwrap();
    tokio_tungstenite::Connector::Rustls(Arc::new(
        rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

/// What the fake local server saw on one dial.
#[derive(Debug, Default)]
struct Seen {
    request: String,
    /// The TLS name the client asked for.
    sni: Option<String>,
    /// The `Host` header of the WebSocket request inside the tunnel.
    host_header: Option<String>,
}

/// How the fake local server answers.
#[derive(Clone)]
enum Answer {
    Switch(&'static str),
    Refuse(u16, &'static str),
}

/// A fake local Rex server's `/api/tailnet/dial` on a private socket.
struct LocalServer {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    seen: Arc<Mutex<Vec<Seen>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LocalServer {
    fn start(answer: Answer, upstream: Option<std::net::SocketAddr>) -> Self {
        let dir = short_dir();
        let path = dir.path().join("s");
        let listener = UnixListener::bind(&path).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(stream, answer.clone(), upstream, log.clone()));
            }
        });
        Self {
            _dir: dir,
            path,
            seen,
            task,
        }
    }

    fn relay(&self, api_revision: u32) -> TailnetRelay {
        TailnetRelay {
            socket_path: self.path.clone(),
            api_revision,
            epoch: 1,
        }
    }

    fn dials(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

async fn serve(
    mut stream: UnixStream,
    answer: Answer,
    upstream: Option<std::net::SocketAddr>,
    log: Arc<Mutex<Vec<Seen>>>,
) {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8; 1];
        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        request.push(byte[0]);
    }
    let index = {
        let mut log = log.lock().unwrap();
        log.push(Seen {
            request: String::from_utf8(request).unwrap(),
            ..Default::default()
        });
        log.len() - 1
    };
    match answer {
        Answer::Refuse(status, body) => {
            let reply = format!(
                "HTTP/1.1 {status} No\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        }
        Answer::Switch(protocol) => {
            let reply = format!(
                "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: {protocol}\r\n\r\n"
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            let inner = TcpStream::connect(upstream.expect("a device"))
                .await
                .unwrap();
            terminate_tls(stream, inner, &log, index).await;
        }
    }
}

/// Complete TLS with the client as the device would, and pass the plain bytes to `inner`.
async fn terminate_tls(
    mut outer: UnixStream,
    mut inner: TcpStream,
    log: &Mutex<Vec<Seen>>,
    index: usize,
) {
    let mut tls = rustls::ServerConnection::new(server_tls()).unwrap();
    let mut from_outer = vec![0u8; 16 * 1024];
    let mut from_inner = vec![0u8; 16 * 1024];
    loop {
        while tls.wants_write() {
            let mut out = Vec::new();
            tls.write_tls(&mut out).unwrap();
            if outer.write_all(&out).await.is_err() {
                return;
            }
        }
        tokio::select! {
            n = outer.read(&mut from_outer) => {
                let Ok(n) = n else { return };
                if n == 0 {
                    return;
                }
                let mut slice = &from_outer[..n];
                while !slice.is_empty() {
                    if tls.read_tls(&mut slice).is_err() || tls.process_new_packets().is_err() {
                        // Flush the alert, as a device would, then end.
                        let mut out = Vec::new();
                        let _ = tls.write_tls(&mut out);
                        let _ = outer.write_all(&out).await;
                        return;
                    }
                }
                let mut plain = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    match tls.reader().read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => plain.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                if !plain.is_empty() {
                    let mut log = log.lock().unwrap();
                    let seen = &mut log[index];
                    seen.sni = tls.server_name().map(str::to_owned);
                    if seen.host_header.is_none() {
                        seen.host_header = String::from_utf8_lossy(&plain)
                            .lines()
                            .find_map(|l| l.strip_prefix("Host: ").map(str::to_owned));
                    }
                }
                if !plain.is_empty() && inner.write_all(&plain).await.is_err() {
                    return;
                }
            }
            n = inner.read(&mut from_inner) => {
                let Ok(n) = n else { return };
                if n == 0 {
                    tls.send_close_notify();
                    let mut out = Vec::new();
                    let _ = tls.write_tls(&mut out);
                    let _ = outer.write_all(&out).await;
                    return;
                }
                tls.writer().write_all(&from_inner[..n]).unwrap();
            }
        }
    }
}

fn dial_through(board: &RelayBoard) -> transport::DialContext {
    let mut dial = board.context(true);
    dial.tls = Some(client_tls());
    dial
}

fn expected_request(protocol: &str) -> String {
    format!(
        "GET /api/tailnet/dial?host=studio.tail1234.ts.net&port=443 HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: {protocol}\r\n\r\n"
    )
}

#[tokio::test]
async fn control_and_data_go_through_the_local_server_with_tls_to_the_saved_name() {
    for (revision, protocol) in [
        (34, "rex.bytes.v1"),
        (41, "rex.bytes.v1"),
        (32, "rex.tailnet.tcp.v1"),
        (33, "rex.tailnet.tcp.v1"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let device = listener.local_addr().unwrap();
        let local = LocalServer::start(Answer::Switch(protocol), Some(device));
        let server = tokio::spawn(async move {
            let mut ws = accept(&listener, "rex.control.v1").await;
            welcome(&mut ws, 37).await;
            let request = next(&mut ws).await;
            assert_eq!(request["method"], "session.bootstrap");
            reply(&mut ws, &request, 1, serde_json::to_value(boot()).unwrap()).await;
            let mut data = accept(&listener, wire::PROTOCOL).await;
            data.send(Message::Binary(b"through".to_vec().into()))
                .await
                .unwrap();
            assert!(matches!(
                ws.next().await,
                Some(Ok(Message::Close(_))) | None
            ));
        });
        let board = RelayBoard::default();
        board.publish(Some(local.relay(revision)));
        let dial = dial_through(&board);
        let host = HostConnection::spawn_with_prompts(
            ENDPOINT.into(),
            None,
            None,
            None,
            false,
            None,
            "test".into(),
            None,
            false,
            dial.clone(),
            AutoRetry::On,
        );
        connected(&host).await;
        let mut data = transport::socket_via(&dial, ENDPOINT, "/api/data", wire::PROTOCOL)
            .await
            .unwrap();
        assert_eq!(
            data.next().await.unwrap().unwrap().into_data().as_ref(),
            b"through"
        );
        drop(data);
        drop(host);
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        let seen = local.seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "control and data each dialed once");
        for seen in seen.iter() {
            assert_eq!(seen.request, expected_request(protocol), "API {revision}");
            assert_eq!(seen.sni.as_deref(), Some("studio.tail1234.ts.net"));
            assert_eq!(seen.host_header.as_deref(), Some("studio.tail1234.ts.net"));
        }
    }
}

#[tokio::test]
async fn only_an_unavailable_route_falls_back_to_the_machines_own_network() {
    for (status, body, falls_back) in [
        (
            409,
            r#"{"error":"turn on Tailscale","code":"conflict"}"#,
            true,
        ),
        (404, "404 page not found\n", true),
        (400, r#"{"error":"x","code":"not_supported"}"#, true),
        (
            403,
            r#"{"error":"not in the list","code":"refused"}"#,
            false,
        ),
        (502, r#"{"error":"unreachable"}"#, false),
        (400, r#"{"error":"bad","code":"bad_request"}"#, false),
        (302, "", false),
    ] {
        let local = LocalServer::start(Answer::Refuse(status, body), None);
        let board = RelayBoard::default();
        board.publish(Some(local.relay(34)));
        let error = transport::socket_via(
            &dial_through(&board),
            ENDPOINT,
            "/api/control",
            "rex.control.v1",
        )
        .await
        .err()
        .expect("nothing answers there directly");
        let text = format!("{error:#}");
        assert_eq!(local.dials(), 1, "{status}: asked once, never retried");
        assert_eq!(
            !text.contains("this computer's Rex server"),
            falls_back,
            "{status}: {text}"
        );
        if status == 403 {
            assert!(text.contains("Settings > Remote Hosts"), "{text}");
        }
        assert!(
            !text.contains("not in the list"),
            "the server's words: {text}"
        );
    }
}

#[tokio::test]
async fn a_certificate_the_saved_name_does_not_trust_never_falls_back() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = LocalServer::start(
        Answer::Switch("rex.bytes.v1"),
        Some(listener.local_addr().unwrap()),
    );
    let _device = tokio::spawn(async move {
        let _ = listener.accept().await;
        std::future::pending::<()>().await;
    });
    let board = RelayBoard::default();
    board.publish(Some(local.relay(34)));
    // The system's roots, which do not hold the test CA.
    let error = transport::socket_via(
        &board.context(true),
        ENDPOINT,
        "/api/control",
        "rex.control.v1",
    )
    .await
    .err()
    .expect("untrusted");
    let text = format!("{error:#}");
    assert!(
        text.contains("through this computer's Rex server"),
        "{text}"
    );
    assert!(text.contains("certificate"), "{text}");
    assert_eq!(local.dials(), 1);
}

#[tokio::test]
async fn withdrawn_relays_unsaved_hosts_and_other_addresses_never_touch_the_local_server() {
    let local = LocalServer::start(Answer::Refuse(403, r#"{"code":"refused"}"#), None);
    let board = RelayBoard::default();
    board.publish(Some(local.relay(34)));
    // Named only for this launch: dialed directly.
    let _ = transport::socket_via(
        &board.context(false),
        ENDPOINT,
        "/api/control",
        "rex.control.v1",
    )
    .await;
    // Not a tailnet address.
    let _ = transport::socket_via(
        &board.context(true),
        "http://127.0.0.1:9",
        "/api/control",
        "rex.control.v1",
    )
    .await;
    assert_eq!(local.dials(), 0);
    let saved = board.context(true);
    let _ = transport::socket_via(&saved, ENDPOINT, "/api/control", "rex.control.v1").await;
    assert_eq!(local.dials(), 1);
    // The local server disconnected: the next dial goes direct at once.
    assert!(board.publish(None));
    assert!(!board.publish(None), "no change, no wake");
    let error = transport::socket_via(&saved, ENDPOINT, "/api/control", "rex.control.v1")
        .await
        .err()
        .unwrap();
    assert_eq!(local.dials(), 1);
    assert!(!format!("{error:#}").contains("this computer's Rex server"));
    // A local socket that does not answer falls back too.
    let gone = TailnetRelay {
        socket_path: local.path.with_file_name("gone.sock"),
        api_revision: 34,
        epoch: 2,
    };
    board.publish(Some(gone));
    let error = transport::socket_via(&saved, ENDPOINT, "/api/control", "rex.control.v1")
        .await
        .err()
        .unwrap();
    assert!(
        !format!("{error:#}").contains("this computer's Rex server"),
        "{error:#}"
    );
}

#[tokio::test]
async fn a_relay_appearing_ends_a_saved_tailnet_hosts_reconnect_wait() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = LocalServer::start(
        Answer::Switch("rex.bytes.v1"),
        Some(listener.local_addr().unwrap()),
    );
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        welcome(&mut ws, 37).await;
        let request = next(&mut ws).await;
        reply(&mut ws, &request, 1, serde_json::to_value(boot()).unwrap()).await;
        assert!(matches!(
            ws.next().await,
            Some(Ok(Message::Close(_))) | None
        ));
    });
    let board = RelayBoard::default();
    let host = HostConnection::spawn_with_prompts(
        ENDPOINT.into(),
        None,
        None,
        None,
        false,
        None,
        "test".into(),
        None,
        false,
        dial_through(&board),
        AutoRetry::On,
    );
    // No relay yet: the direct attempt fails and the worker waits to retry.
    until(&host, |m| m.status.starts_with("Disconnected")).await;
    assert_eq!(local.dials(), 0);
    let waiting = Instant::now();
    board.publish(Some(local.relay(34)));
    connected(&host).await;
    assert!(
        waiting.elapsed() < Duration::from_millis(1500),
        "woke without waiting out its backoff: {:?}",
        waiting.elapsed()
    );
    assert_eq!(local.dials(), 1);
    drop(host);
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_relay_offered_while_an_attempt_fails_ends_the_wait_after_it() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = LocalServer::start(
        Answer::Switch("rex.bytes.v1"),
        Some(listener.local_addr().unwrap()),
    );
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener, "rex.control.v1").await;
        welcome(&mut ws, 37).await;
        let request = next(&mut ws).await;
        reply(&mut ws, &request, 1, serde_json::to_value(boot()).unwrap()).await;
        assert!(matches!(
            ws.next().await,
            Some(Ok(Message::Close(_))) | None
        ));
    });
    // The first relay holds the dial until the second is offered, then says it is off, so
    // the attempt falls back, fails and waits.
    let dir = short_dir();
    let held = dir.path().join("s");
    let first = UnixListener::bind(&held).unwrap();
    let board = RelayBoard::default();
    board.publish(Some(TailnetRelay {
        socket_path: held,
        api_revision: 34,
        epoch: 1,
    }));
    let host = HostConnection::spawn_with_prompts(
        ENDPOINT.into(),
        None,
        None,
        None,
        false,
        None,
        "test".into(),
        None,
        false,
        dial_through(&board),
        AutoRetry::On,
    );
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), first.accept())
        .await
        .unwrap()
        .unwrap();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8; 1];
        assert_eq!(stream.read(&mut byte).await.unwrap(), 1);
        request.push(byte[0]);
    }
    board.publish(Some(local.relay(34)));
    let offered = Instant::now();
    stream
        .write_all(b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n")
        .await
        .unwrap();
    stream.shutdown().await.unwrap();
    connected(&host).await;
    assert!(
        offered.elapsed() < Duration::from_millis(1500),
        "the offer made during the attempt ended its wait: {:?}",
        offered.elapsed()
    );
    assert_eq!(local.dials(), 1);
    drop(host);
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}
