//! One owner per host, outside the Rex connection and its input fences.
use super::{AutoRetry, HostCommand, Shared, Startup};
use crate::{
    ports::{MAX_PORT_FORWARDS, PortForwardState as State, managed_forward_target},
    ssh::{Target, forward::Forward},
};
use std::{collections::BTreeMap, path::PathBuf};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

struct Job {
    session: Option<String>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct ForwardManager<'a> {
    endpoint: &'a str,
    shared: &'a Shared,
    program: PathBuf,
    agent: watch::Sender<Option<PathBuf>>,
    paused: watch::Sender<bool>,
    jobs: BTreeMap<u16, Job>,
}

impl<'a> ForwardManager<'a> {
    pub fn new(endpoint: &'a str, startup: &Startup, shared: &'a Shared) -> Self {
        let program = PathBuf::from("ssh");
        #[cfg(test)]
        let program = startup.ssh_program.clone().unwrap_or(program);
        Self {
            endpoint,
            shared,
            program,
            agent: watch::Sender::new(startup.ssh_auth_sock.clone()),
            paused: watch::Sender::new(startup.auto_retry != AutoRetry::On),
            jobs: BTreeMap::new(),
        }
    }

    pub fn has_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// A session switch or a missing discovery row leaves the forward alone.
    /// Only the connected host's session inventory can confirm a close.
    pub fn stop_closed_sessions(&mut self) {
        self.jobs.retain(|_, job| !job.task.is_finished());
        if self.jobs.is_empty() {
            return;
        }
        let model = self.shared.model.lock().expect("host model");
        let closed: Vec<_> = self
            .jobs
            .iter()
            .filter_map(|(&port, job)| {
                let session = job.session.as_ref()?;
                (job.stop.is_some() && !model.sessions.iter().any(|s| &s.session_id == session))
                    .then_some(port)
            })
            .collect();
        drop(model);
        for port in closed {
            self.stop(port);
        }
    }

    pub fn handle(&mut self, command: &HostCommand) -> bool {
        match command {
            HostCommand::StartPortForward { remote_port } => self.start(*remote_port),
            HostCommand::StopPortForward { remote_port } => self.stop(*remote_port),
            HostCommand::StopAllPortForwards => {
                self.jobs.retain(|_, job| !job.task.is_finished());
                for port in self.jobs.keys().copied().collect::<Vec<_>>() {
                    self.stop(port);
                }
            }
            HostCommand::SshAgent { socket, .. } => {
                self.agent.send_replace(socket.clone());
                return false; // Rex's own SSH connection also needs the new agent.
            }
            HostCommand::PauseRetries(paused) => {
                self.paused.send_replace(*paused);
                return false; // The Rex connection's own retries pause as well.
            }
            _ => return false,
        }
        true
    }

    fn start(&mut self, remote: u16) {
        if remote == 0 || !crate::platform::local::SSH_AVAILABLE {
            return;
        }
        self.jobs.retain(|_, job| !job.task.is_finished());
        if self.jobs.contains_key(&remote) {
            return;
        }
        if self.jobs.len() >= MAX_PORT_FORWARDS {
            self.shared.update(|m| {
                m.notice = Some(format!(
                    "Stop a forward first. This host has {MAX_PORT_FORWARDS} forwards."
                ))
            });
            return;
        }
        let (target, session) = {
            let model = self.shared.model.lock().expect("host model");
            let target = if matches!(model.port_forwards.get(&remote), Some(State::Failed { .. })) {
                // A person can retry a previously approved forward after the row disappears.
                Target::parse(self.endpoint).ok().flatten()
            } else {
                model
                    .view()
                    .into_iter()
                    .flat_map(super::view_blocks)
                    .filter_map(|block| model.ports.get(&block))
                    .flat_map(|s| &s.ports)
                    .filter(|p| p.port == remote)
                    .find_map(|p| managed_forward_target(self.endpoint, p))
            };
            (target, model.selected.clone())
        };
        let Some(target) = target else { return };
        let forward = Forward {
            target,
            remote,
            program: self.program.clone(),
            agent: self.agent.subscribe(),
            paused: self.paused.subscribe(),
        };
        let (stop, stopped) = oneshot::channel();
        let shared = self.shared.clone();
        shared.update(|m| {
            m.port_forwards.insert(remote, State::Starting);
        });
        let task = tokio::task::spawn_local(async move {
            let reason = forward
                .run(stopped, |state| {
                    shared.update(|m| {
                        if m.port_forwards.get(&remote) != Some(&State::Stopping) {
                            m.port_forwards.insert(remote, state);
                        }
                    })
                })
                .await;
            shared.update(|m| {
                if let Some(reason) = reason
                    && m.port_forwards.get(&remote) != Some(&State::Stopping)
                {
                    m.port_forwards.insert(remote, State::Failed { reason });
                } else {
                    m.port_forwards.remove(&remote);
                }
            });
        });
        self.jobs.insert(
            remote,
            Job {
                session,
                stop: Some(stop),
                task,
            },
        );
    }

    fn stop(&mut self, remote: u16) {
        if let Some(job) = self.jobs.get_mut(&remote)
            && !job.task.is_finished()
        {
            if let Some(stop) = job.stop.take() {
                self.shared.update(|m| {
                    m.port_forwards.insert(remote, State::Stopping);
                });
                let _ = stop.send(());
            }
        } else {
            self.jobs.remove(&remote);
            self.shared.update(|m| {
                m.port_forwards.remove(&remote);
            });
        }
    }
}
