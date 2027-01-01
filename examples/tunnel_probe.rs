//! Live acceptance probe for native `rex forward` tunnel blocks.
//!
//! Usage: `cargo run --locked --no-default-features --example tunnel_probe -- <unix endpoint>`
//! Refuses the default per-user socket. Starts its own loopback echo targets and cleans up
//! every tunnel it creates.
#[cfg(unix)]
use anyhow::{Context, Result, bail, ensure};
#[cfg(unix)]
use rex_rune::{
    connection::{
        HostCommand, HostConnection, HostModel,
        tunnels::{TunnelEndpoint, TunnelRequest, TunnelRole},
    },
    platform::local::default_socket_endpoint,
};
#[cfg(unix)]
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
#[cfg(unix)]
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UnixListener},
};

#[cfg(unix)]
async fn wait_for(host: &HostConnection, what: &str, mut done: impl FnMut(&HostModel) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if done(&host.model.lock().expect("host model")) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[cfg(unix)]
async fn connected(host: &HostConnection) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (ready, status) = {
            let m = host.model.lock().expect("host model");
            (m.connected, m.status.clone())
        };
        if ready {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out connecting: {status}");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[cfg(unix)]
fn epoch(host: &HostConnection) -> u64 {
    host.model.lock().expect("host model").connection_epoch
}

#[cfg(unix)]
async fn close(host: &HostConnection, session: &str, block: &str) -> Result<()> {
    host.commands.send(HostCommand::CloseTunnel {
        epoch: epoch(host),
        session: session.to_owned(),
        block: block.to_owned(),
    })?;
    wait_for(host, "tunnel close", |m| {
        !m.tunnels.iter().any(|v| v.block_id == block)
    })
    .await;
    Ok(())
}

#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let endpoint = std::env::args()
        .nth(1)
        .context("usage: tunnel_probe <unix endpoint>")?;
    ensure!(
        endpoint != default_socket_endpoint(),
        "refusing the default per-user Rex socket; pass a private disposable endpoint"
    );
    ensure!(
        endpoint.starts_with("unix://"),
        "pass a unix:// endpoint for a disposable Rex server"
    );

    // A loopback TCP echo target and a Unix-socket echo agent.
    let echo = TcpListener::bind(("127.0.0.1", 0)).await?;
    let echo_addr = echo.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = echo.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let root = std::env::temp_dir().join(format!("rex-tunnel-probe-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let agent_path: PathBuf = root.join("agent.sock");
    let _ = std::fs::remove_file(&agent_path);
    let agent = UnixListener::bind(&agent_path)?;
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = agent.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let host = HostConnection::spawn(endpoint, None, None, None, false, None);
    connected(&host).await?;
    let session = {
        let m = host.model.lock().expect("host model");
        m.sessions
            .first()
            .map(|s| s.session_id.clone())
            .context("the server has no session to hold a tunnel; create one first")?
    };

    // -L: listen here, connect from the server.
    host.commands.send(HostCommand::CreateTunnel {
        epoch: epoch(&host),
        request: TunnelRequest::Local {
            session: session.clone(),
            listen: TunnelEndpoint::Tcp {
                host: "127.0.0.1".into(),
                port: 0,
            },
            target: TunnelEndpoint::Tcp {
                host: "127.0.0.1".into(),
                port: echo_addr.port(),
            },
        },
    })?;
    wait_for(&host, "local forward", |m| {
        m.tunnels
            .iter()
            .any(|v| v.role == TunnelRole::Local && v.local_address.is_some() && v.managed)
    })
    .await;
    let (block, local) = {
        let m = host.model.lock().expect("host model");
        let v = m
            .tunnels
            .iter()
            .find(|v| v.role == TunnelRole::Local && v.local_address.is_some())
            .context("local forward view")?;
        (v.block_id.clone(), v.local_address.clone().unwrap())
    };
    // The watched list reads session.list_blocks and tunnel info from the real server.
    host.commands.send(HostCommand::WatchTunnels {
        epoch: epoch(&host),
        session: Some(session.clone()),
        all: false,
    })?;
    wait_for(&host, "forward listing", |m| {
        m.tunnels_loaded
            && !m.tunnels_loading
            && m.tunnels.iter().any(|v| {
                v.block_id == block
                    && v.managed
                    && v.state == rex_rune::connection::tunnels::TunnelState::Active
            })
    })
    .await;
    ensure!(
        host.model
            .lock()
            .expect("host model")
            .tunnels_error
            .is_none(),
        "listing forwards reported an error: {:?}",
        host.model.lock().expect("host model").tunnels_error
    );
    let mut client = tokio::net::TcpStream::connect(&local).await?;
    client.write_all(b"dial-hello").await?;
    let mut buf = [0u8; 10];
    client.read_exact(&mut buf).await?;
    ensure!(&buf == b"dial-hello", "dial relay returned the wrong bytes");
    drop(client);
    close(&host, &session, &block).await?;
    ensure!(
        tokio::net::TcpStream::connect(&local).await.is_err(),
        "local listener stayed open after close"
    );
    println!("PASS dial -L {} -> 127.0.0.1:{}", local, echo_addr.port());

    // -R: listen on the server, connect from here.
    host.commands.send(HostCommand::CreateTunnel {
        epoch: epoch(&host),
        request: TunnelRequest::Remote {
            session: session.clone(),
            listen: TunnelEndpoint::Tcp {
                host: "127.0.0.1".into(),
                port: 0,
            },
            target: TunnelEndpoint::Tcp {
                host: "127.0.0.1".into(),
                port: echo_addr.port(),
            },
        },
    })?;
    wait_for(&host, "remote forward", |m| {
        m.tunnels
            .iter()
            .any(|v| v.role == TunnelRole::Remote && v.address.is_some() && v.managed)
    })
    .await;
    let (block, remote) = {
        let m = host.model.lock().expect("host model");
        let v = m
            .tunnels
            .iter()
            .find(|v| v.role == TunnelRole::Remote && v.address.is_some())
            .context("remote forward view")?;
        (v.block_id.clone(), v.address.clone().unwrap())
    };
    let mut client = tokio::net::TcpStream::connect(&remote)
        .await
        .with_context(|| format!("connecting to server listener {remote}"))?;
    client.write_all(b"listen-hello").await?;
    let mut buf = [0u8; 12];
    client.read_exact(&mut buf).await?;
    ensure!(
        &buf == b"listen-hello",
        "listen relay returned the wrong bytes"
    );
    drop(client);
    close(&host, &session, &block).await?;
    println!(
        "PASS listen -R {} -> 127.0.0.1:{}",
        remote,
        echo_addr.port()
    );

    // SSH agent: listen on the server, connect to this machine's agent.
    host.commands.send(HostCommand::CreateTunnel {
        epoch: epoch(&host),
        request: TunnelRequest::SshAgent {
            session: session.clone(),
            agent: agent_path.display().to_string(),
        },
    })?;
    wait_for(&host, "ssh-agent forward", |m| {
        m.tunnels
            .iter()
            .any(|v| v.role == TunnelRole::SshAgent && v.address.is_some() && v.managed)
    })
    .await;
    let (block, address) = {
        let m = host.model.lock().expect("host model");
        let v = m
            .tunnels
            .iter()
            .find(|v| v.role == TunnelRole::SshAgent && v.address.is_some())
            .context("ssh-agent forward view")?;
        (v.block_id.clone(), v.address.clone().unwrap())
    };
    let mut agent_client = tokio::net::UnixStream::connect(&address)
        .await
        .with_context(|| format!("connecting to server agent tunnel {address}"))?;
    agent_client.write_all(b"agent-ping").await?;
    let mut buf = [0u8; 10];
    agent_client.read_exact(&mut buf).await?;
    ensure!(
        &buf == b"agent-ping",
        "ssh-agent relay returned the wrong bytes"
    );
    drop(agent_client);
    close(&host, &session, &block).await?;
    println!("PASS ssh-agent {} -> {}", address, agent_path.display());

    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[cfg(not(unix))]
fn main() {
    eprintln!("tunnel_probe requires Unix sockets");
    std::process::exit(1);
}
