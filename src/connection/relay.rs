//! This computer's Rex actions for a session on another host (#379).
//!
//! A custom action of this computer's config (`rex.action`, no dot), run for a session on
//! host H, is sent to this computer's server as `client.action` with `server` naming H and
//! `servers` listing H alone. The action's own API calls come back as
//! `client_call_requested` events; this computer's worker hands each one to H's worker,
//! which makes it once on H's own control connection, and the answer goes back with
//! `client.reply` on the connection that received the event.
//!
//! Who does what:
//!
//! - The app sends [`HomeAction`] to H's worker, so the action takes its place behind what
//!   was already typed to H. H's worker aligns the server's tab as for its own actions,
//!   then holds its queue ([`Hold`]) and gives [`Relayed`] to this computer's worker.
//! - This computer's worker starts the action and checks every event against
//!   [`verdict`] and the limits before anything reaches H. A refusal, and an event no
//!   running action of ours asked for, are answered at once, so no action waits on us.
//! - When the action ends, its result goes back to H's worker ([`ToHost::Done`]), which
//!   runs what it returned against H's session under the usual guards and releases typing.
//!
//! Nothing is retried: the action is sent once, each call is made once, and an answer for
//! a connection that has changed since is dropped with the state that waited for it.
use super::{ActionWindow, HostCommand, actions::TabWatch};
use rexrs::api::client::{Action, ClientAction, ReplyError};
use serde_json::Value;
use std::{
    future::Future,
    pin::Pin,
    task::Poll,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant as TokioInstant, Sleep},
};

/// The event a server sends for a call its action makes on another server.
pub const EVENT: &str = "client_call_requested";
/// The most calls one action may make on the other host.
pub const MAX_CALLS: usize = 64;
/// How long one relayed call may take, from the event to its answer.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(8);

/// Whether a call of this computer's action may be made on the session's host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Relay,
    Refuse,
}

/// The one decision for every relayed method (R1, decided for #379). Refused is only what
/// would change this client's own standing on the host (its identity, attachments, data
/// streams) or what the client itself sends only after a person confirms: stopping the
/// server, Tailscale, and the host list every device of this user shares. Everything else
/// is made, including methods newer than this client, because the caller is the person's
/// own config and Rex's helpers make calls nobody can list ahead of time
/// (`rex.exec.session` calls `server.version`). Names are compared trimmed and in lower
/// case, and an empty one is refused. `block.method` is judged by the method it names,
/// which must be given and may not be `block.method` again. Pinned by
/// `relay_tests::the_refused_set_is_pinned`.
pub fn verdict(method: &str, args: Option<&Value>) -> Verdict {
    let normal = |name: &str| name.trim().to_ascii_lowercase();
    let mut name = normal(method);
    if name == "block.method" {
        let inner = args.and_then(|args| args["method"].as_str()).map(normal);
        match inner {
            Some(inner) if !inner.is_empty() && inner != "block.method" => name = inner,
            _ => return Verdict::Refuse,
        }
    }
    let refused = match name.as_str() {
        "" => true,
        "session.attach" | "session.attach_all" | "session.bootstrap" | "session.detach" => true,
        "server.stop" | "server.tailscale" | "server.pairing" | "hosts.put" | "hosts.remove" => {
            true
        }
        name => {
            name.starts_with("client.")
                || name.starts_with("data.")
                || name.starts_with("server.tailscale.")
                || name.starts_with("server.pairing.")
        }
    };
    if refused {
        Verdict::Refuse
    } else {
        Verdict::Relay
    }
}

/// What one relayed call answers, as `client.reply` carries it.
pub type Answer = Result<Value, ReplyError>;

/// From this computer's worker to the session host's worker, about one action.
pub enum ToHost {
    /// Make this call once on the host and answer.
    Call {
        method: String,
        args: Option<Value>,
        reply: oneshot::Sender<Answer>,
        /// When this computer's worker stops waiting for the answer.
        deadline: Instant,
    },
    /// The action asked a question: Rex relaxed its queue, so typing to the host may go on.
    Promote(Instant),
    /// The action ended: what it asked this client to do, or why it failed.
    Done(Result<Vec<ClientAction>, String>),
}

/// The session host's end of one action, given to this computer's worker.
pub struct Link {
    /// The `id` sent for the host in `servers`, which comes back in every event: random per
    /// action, never an endpoint.
    pub token: String,
    /// The host's name in `servers`, for the words of a refusal.
    pub host: String,
    to_host: mpsc::UnboundedSender<ToHost>,
}

impl Link {
    /// Whether the host stopped waiting for this action (its limit, or its connection).
    pub fn closed(&self) -> bool {
        self.to_host.is_closed()
    }

    pub fn send(&self, message: ToHost) -> bool {
        self.to_host.send(message).is_ok()
    }
}

/// This computer's worker and connection, for one action.
pub struct HomeHost {
    pub commands: flume::Sender<HostCommand>,
    /// This computer's connection epoch when the person asked: a reconnect since sends
    /// nothing.
    pub epoch: u64,
    /// The session host's saved name, which the action sees as `ctx.server`.
    pub name: String,
}

/// From the app to the session host's worker: run this computer's action for a session
/// there.
pub struct HomeAction {
    pub generation: u64,
    /// The session host's connection epoch when the person asked.
    pub epoch: u64,
    /// The action, with the host's session and pane; `servers` and `server` are added by
    /// the host's worker.
    pub request: Action,
    pub window: ActionWindow,
    pub home: HomeHost,
}

/// From the session host's worker to this computer's worker.
pub struct Relayed {
    pub generation: u64,
    pub epoch: u64,
    pub request: Action,
    pub link: Link,
}

/// A random token for one action's `servers` entry.
pub fn token() -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("system random source");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Words for a refusal, as Lua sees them.
fn refusal(message: String) -> ReplyError {
    ReplyError::new("refused", message)
}

/// This computer's side of one action's calls, kept with the action that made them.
pub struct Calls {
    link: Link,
    /// The calls handed to the host so far, by `call_id`: one delivered again is refused.
    accepted: std::collections::HashSet<String>,
    in_flight: Option<InFlight>,
}

struct InFlight {
    call_id: String,
    method: String,
    started: Instant,
    answer: oneshot::Receiver<Answer>,
    timer: Pin<Box<Sleep>>,
}

impl Calls {
    pub fn new(link: Link) -> Self {
        Self {
            link,
            accepted: std::collections::HashSet::new(),
            in_flight: None,
        }
    }

    pub fn token(&self) -> &str {
        &self.link.token
    }

    pub fn link(&self) -> &Link {
        &self.link
    }

    /// Hand one call to the host, or say at once why not.
    pub fn call(
        &mut self,
        call_id: String,
        method: String,
        args: Option<Value>,
    ) -> Result<(), ReplyError> {
        let host = &self.link.host;
        if verdict(&method, args.as_ref()) == Verdict::Refuse {
            return Err(refusal(format!(
                "Rex TUI does not make {method} on {host} for an action of this computer's config."
            )));
        }
        if self.accepted.contains(&call_id) {
            return Err(refusal(format!(
                "This action's call {call_id} was already made on {host}; it is not made twice."
            )));
        }
        if self.accepted.len() >= MAX_CALLS {
            return Err(refusal(format!(
                "This action already made {MAX_CALLS} calls on {host}, the most Rex TUI makes for one action."
            )));
        }
        if self.in_flight.is_some() {
            return Err(refusal(format!(
                "Another call of this action on {host} is still running."
            )));
        }
        let (reply, answer) = oneshot::channel();
        let deadline = Instant::now() + CALL_TIMEOUT;
        let sent = self.link.send(ToHost::Call {
            method: method.clone(),
            args,
            reply,
            deadline,
        });
        if !sent {
            return Err(refusal(format!(
                "{host} is no longer waiting for this action, so nothing was sent."
            )));
        }
        self.accepted.insert(call_id.clone());
        self.in_flight = Some(InFlight {
            call_id,
            method,
            started: Instant::now(),
            answer,
            timer: Box::pin(tokio::time::sleep_until(TokioInstant::from_std(deadline))),
        });
        Ok(())
    }

    /// The call's answer once the host gives one, or the reason there is none. Cancel-safe.
    pub fn poll_answer(&mut self, cx: &mut std::task::Context<'_>) -> Poll<(String, Answer)> {
        let Some(call) = self.in_flight.as_mut() else {
            return Poll::Pending;
        };
        let host = &self.link.host;
        let answer = match Pin::new(&mut call.answer).poll(cx) {
            Poll::Ready(Ok(answer)) => answer,
            Poll::Ready(Err(_)) => Err(ReplyError::new(
                "unavailable",
                format!("The connection to {host} changed during the call; it may have run."),
            )),
            Poll::Pending => match call.timer.as_mut().poll(cx) {
                Poll::Ready(()) => Err(ReplyError::new(
                    "timeout",
                    format!(
                        "{host} did not answer within {} s; the call may have run.",
                        CALL_TIMEOUT.as_secs()
                    ),
                )),
                Poll::Pending => return Poll::Pending,
            },
        };
        let call = self.in_flight.take().expect("call in flight");
        log::info!(
            "relay: {method} on {host} {outcome} in {elapsed:?}",
            method = call.method,
            outcome = match &answer {
                Ok(_) => "answered",
                Err(error) => error.code.as_str(),
            },
            elapsed = call.started.elapsed(),
        );
        Poll::Ready((call.call_id, answer))
    }
}

pub fn reply(call_id: String, answer: Answer) -> rexrs::api::client::Reply {
    let reply = rexrs::api::client::Reply::new(call_id);
    match answer {
        Ok(result) => reply.result(result),
        Err(error) => reply.error(error),
    }
}

/// An event's call, when it is one.
pub struct Requested {
    pub call_id: String,
    pub server: String,
    pub method: String,
    pub args: Option<Value>,
}

impl Requested {
    pub fn parse(payload: &Value) -> Option<Self> {
        Some(Self {
            call_id: payload["call_id"].as_str()?.to_owned(),
            server: payload["server"].as_str().unwrap_or_default().to_owned(),
            method: payload["method"].as_str().unwrap_or_default().to_owned(),
            args: payload.get("args").filter(|args| !args.is_null()).cloned(),
        })
    }
}

/// The answer to an event that no action of this client is waiting on.
pub fn stray() -> ReplyError {
    refusal(
        "Rex TUI makes calls on another host only for one of its own running actions from this computer's config."
            .into(),
    )
}

/// Decode the host's raw response to a relayed call: its result, or its error code and
/// message unchanged.
pub fn answer(text: &str) -> Answer {
    #[derive(serde::Deserialize)]
    struct Response {
        payload: Option<Value>,
        error: Option<Error>,
    }
    #[derive(serde::Deserialize)]
    struct Error {
        code: String,
        #[serde(default)]
        message: String,
    }
    match serde_json::from_str::<Response>(text) {
        Ok(Response {
            error: Some(error), ..
        }) => Err(ReplyError::new(error.code, error.message)),
        Ok(Response { payload, .. }) => Ok(payload.unwrap_or(Value::Null)),
        Err(_) => Err(ReplyError::new(
            "internal",
            "The host's answer could not be read.",
        )),
    }
}

/// The session host's side: its queue held for one action of this computer's config.
#[derive(Default)]
pub struct Hold(Option<Active>);

struct Active {
    from_home: mpsc::UnboundedReceiver<ToHost>,
    exclusive: bool,
    timer: Pin<Box<Sleep>>,
    held: Held,
    call: Option<Out>,
}

/// What a hold was for, given back when it ends.
pub struct Held {
    pub generation: u64,
    pub session: Option<String>,
    pub block: Option<String>,
    /// The session and the server's tab when the action was sent, to show a tab it switched
    /// to.
    pub tab: Option<TabWatch>,
}

struct Out {
    reply: oneshot::Sender<Answer>,
    response: oneshot::Receiver<String>,
    timer: Pin<Box<Sleep>>,
}

/// How a hold ended.
pub enum Ended {
    /// The action finished: what it returned, or why it failed.
    Done(Result<Vec<ClientAction>, String>),
    /// This computer's worker let go without an answer: its connection ended.
    Closed,
    /// The hold's own limit ran out.
    Expired,
}

/// What the held host's worker does next.
pub enum Step {
    /// Make this call once on the host's connection, by `deadline`.
    Call {
        method: String,
        args: Option<Value>,
        reply: oneshot::Sender<Answer>,
        deadline: Instant,
    },
    Ended(Ended, Held),
}

impl Hold {
    /// Hold the queue for an action about to be sent with `token`, returning the end this
    /// computer's worker keeps.
    pub fn start(&mut self, token: String, host: String, held: Held) -> Link {
        let (to_host, from_home) = mpsc::unbounded_channel();
        self.0 = Some(Active {
            from_home,
            exclusive: true,
            timer: Box::pin(tokio::time::sleep(super::actions::TIMEOUT)),
            held,
            call: None,
        });
        Link {
            token,
            host,
            to_host,
        }
    }

    pub fn active(&self) -> bool {
        self.0.is_some()
    }

    /// Whether typing and other work for the host waits, as for one of its own actions.
    pub fn exclusive(&self) -> bool {
        self.0.as_ref().is_some_and(|active| active.exclusive)
    }

    /// Note a call just sent on the host's connection. This computer's worker hands over
    /// one call at a time, so one still out here is one it stopped waiting for.
    pub fn sent(
        &mut self,
        reply: oneshot::Sender<Answer>,
        response: oneshot::Receiver<String>,
        deadline: Instant,
    ) {
        if let Some(active) = &mut self.0 {
            active.call = Some(Out {
                reply,
                response,
                timer: Box::pin(tokio::time::sleep_until(TokioInstant::from_std(deadline))),
            });
        }
    }

    /// The next thing to do for the held action. Answers to calls are passed on here.
    /// Cancel-safe.
    pub async fn next(&mut self) -> Step {
        std::future::poll_fn(|cx| {
            let Some(active) = self.0.as_mut() else {
                return Poll::Pending;
            };
            if let Some(out) = active.call.as_mut() {
                let done = match Pin::new(&mut out.response).poll(cx) {
                    Poll::Ready(Ok(text)) => Some(answer(&text)),
                    // The transport dropped it: the connection is ending.
                    Poll::Ready(Err(_)) => Some(Err(ReplyError::new(
                        "unavailable",
                        "The host's connection ended during the call; it may have run.",
                    ))),
                    Poll::Pending => out.timer.as_mut().poll(cx).is_ready().then(|| {
                        Err(ReplyError::new(
                            "timeout",
                            "The host did not answer in time; the call may have run.",
                        ))
                    }),
                };
                if let Some(answer) = done {
                    let out = active.call.take().expect("call out");
                    let _ = out.reply.send(answer);
                }
            }
            loop {
                match active.from_home.poll_recv(cx) {
                    Poll::Ready(Some(ToHost::Promote(deadline))) => {
                        active.exclusive = false;
                        // A tab change seen after a question is no longer this action's.
                        active.held.tab = None;
                        let end = TokioInstant::from_std(deadline) + super::actions::TIMEOUT;
                        if end > active.timer.deadline() {
                            active.timer.as_mut().reset(end);
                        }
                    }
                    Poll::Ready(Some(ToHost::Call {
                        method,
                        args,
                        reply,
                        deadline,
                    })) => {
                        return Poll::Ready(Step::Call {
                            method,
                            args,
                            reply,
                            deadline,
                        });
                    }
                    Poll::Ready(Some(ToHost::Done(outcome))) => {
                        let active = self.0.take().expect("active hold");
                        return Poll::Ready(Step::Ended(Ended::Done(outcome), active.held));
                    }
                    Poll::Ready(None) => {
                        let active = self.0.take().expect("active hold");
                        return Poll::Ready(Step::Ended(Ended::Closed, active.held));
                    }
                    Poll::Pending => break,
                }
            }
            if active.timer.as_mut().poll(cx).is_ready() {
                let active = self.0.take().expect("active hold");
                return Poll::Ready(Step::Ended(Ended::Expired, active.held));
            }
            Poll::Pending
        })
        .await
    }
}
