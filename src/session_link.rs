//! `rex://session` links: one session, or one tab of it, on a saved host (#420).
//!
//! ```text
//! rex://session?host=<endpoint>&session=<session id>
//! rex://session?host=<endpoint>&session=<session id>&tab=<window id>
//! ```
//!
//! The endpoint is the saved host's, made canonical ([`crate::hosts::canonical_endpoint`])
//! and without anything secret in it: no user name or password, query or fragment on an
//! `http(s)` or `ws(s)` endpoint and no password on an `ssh` one. `host=local` names this
//! computer's own Rex server wherever the link is opened.
//!
//! A link is text from anywhere, so [`parse`] refuses anything it does not fully understand
//! and says why without repeating the link: an unknown or repeated key, an escape that is not
//! two hex digits, a control character, a path, a fragment, a user name or a port, a missing
//! session, or an ID with characters Rex does not use. `rex://pair` links are recognised and
//! refused as not supported; their contents are never read further. A link never adds or
//! connects to a host: [`resolve`] finds exactly one saved host or none.
//!
//! Pure and UI-free.
use std::fmt;

/// The scheme a desktop hands to this client (`x-scheme-handler/rex`).
pub const SCHEME: &str = "rex";
/// The longest link read, in bytes.
pub const MAX_LEN: usize = 2048;
/// The longest session or tab ID a link carries, in bytes.
pub const MAX_ID_LEN: usize = 256;
/// The longest endpoint a link carries, in bytes, once decoded.
pub const MAX_ENDPOINT_LEN: usize = 1024;
/// What `host=` says for this computer's own Rex server.
pub const LOCAL: &str = "local";

/// A link's host: this computer's own server, or a saved endpoint in its canonical form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkHost {
    Local,
    Endpoint(String),
}

/// A session, or one of its tabs, on a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionLink {
    pub host: LinkHost,
    pub session: String,
    /// The tab (Rex's window ID), for a tab link.
    pub window: Option<String>,
}

/// Why a link was not opened. None of these repeats any part of the link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not a `rex://` link at all.
    NotRex,
    /// A `rex://pair` link: pairing a device is not something this client does from a link.
    Pair,
    /// A `rex://` link of a kind this client does not open.
    UnknownKind,
    TooLong,
    /// Whitespace, a control character or a character outside ASCII in the link itself.
    BadCharacter,
    /// A user name, password or port before the link's kind.
    Authority,
    /// A path or fragment after the link's kind.
    PathOrFragment,
    /// A query that is not `key=value` pairs joined by `&`, or an escape that is not `%` and
    /// two hex digits, or one that decodes to something that is not text.
    Malformed,
    /// A key other than `host`, `session` and `tab`.
    UnknownKey,
    /// A key given twice.
    RepeatedKey,
    MissingHost,
    MissingSession,
    BadHost,
    BadSession,
    BadTab,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotRex => "This is not a Rex link.",
            Self::Pair => "Rex TUI does not support pairing links.",
            Self::UnknownKind => "Rex TUI does not open this kind of Rex link.",
            Self::TooLong => "This Rex link is too long to open.",
            Self::BadCharacter => "This Rex link contains spaces or characters a link cannot have.",
            Self::Authority => {
                "This Rex link has a user name, password or port it should not have."
            }
            Self::PathOrFragment => "This Rex link has a path or fragment it should not have.",
            Self::Malformed => "This Rex link is malformed.",
            Self::UnknownKey => "This Rex link has a setting Rex TUI does not know.",
            Self::RepeatedKey => "This Rex link gives the same setting twice.",
            Self::MissingHost => "This Rex link does not name a host.",
            Self::MissingSession => "This Rex link does not name a session.",
            Self::BadHost => "This Rex link names a host Rex TUI cannot read.",
            Self::BadSession => "This Rex link names a session ID Rex does not use.",
            Self::BadTab => "This Rex link names a tab ID Rex does not use.",
        })
    }
}

impl std::error::Error for Refusal {}

/// Whether a command-line argument is meant as a link: it starts with `rex:`, in any case.
/// What it says is [`parse`]'s to judge.
pub fn looks_like_link(argument: &str) -> bool {
    argument
        .get(..SCHEME.len() + 1)
        .is_some_and(|start| start.eq_ignore_ascii_case("rex:"))
}

/// Reads a link, refusing anything it does not fully understand.
pub fn parse(text: &str) -> Result<SessionLink, Refusal> {
    let Some(rest) = text
        .get(..SCHEME.len() + 3)
        .filter(|start| start.eq_ignore_ascii_case("rex://"))
        .map(|_| &text[SCHEME.len() + 3..])
    else {
        return Err(Refusal::NotRex);
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, rest) = rest.split_at(authority_end);
    // Before anything else is read: a pairing link's contents stay unread.
    if authority.eq_ignore_ascii_case("pair")
        || strip_userinfo_port(authority).is_some_and(|host| host.eq_ignore_ascii_case("pair"))
    {
        return Err(Refusal::Pair);
    }
    if text.len() > MAX_LEN {
        return Err(Refusal::TooLong);
    }
    if !text.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Refusal::BadCharacter);
    }
    if authority.contains(['@', ':']) {
        return Err(Refusal::Authority);
    }
    if !authority.eq_ignore_ascii_case("session") {
        return Err(Refusal::UnknownKind);
    }
    // `rex://session/?…` is the same link: some launchers add the slash.
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    if rest.contains('#') || !(rest.is_empty() || rest.starts_with('?')) {
        return Err(Refusal::PathOrFragment);
    }
    let query = rest.strip_prefix('?').unwrap_or("");
    let (mut host, mut session, mut window) = (None, None, None);
    if !query.is_empty() {
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or(Refusal::Malformed)?;
            let slot = match key {
                "host" => &mut host,
                "session" => &mut session,
                "tab" => &mut window,
                _ if !key.bytes().all(query_byte) => return Err(Refusal::Malformed),
                _ => return Err(Refusal::UnknownKey),
            };
            if slot.is_some() {
                return Err(Refusal::RepeatedKey);
            }
            *slot = Some(decode(value)?);
        }
    }
    let host = match host {
        None => return Err(Refusal::MissingHost),
        Some(host) if host == LOCAL => LinkHost::Local,
        // Whatever secret a hand-made link carries is dropped here, never used.
        Some(host) => LinkHost::Endpoint(sanitize_endpoint(&host).ok_or(Refusal::BadHost)?),
    };
    let session = session.ok_or(Refusal::MissingSession)?;
    if !valid_id(&session) {
        return Err(Refusal::BadSession);
    }
    if window.as_deref().is_some_and(|w| !valid_id(w)) {
        return Err(Refusal::BadTab);
    }
    Ok(SessionLink {
        host,
        session,
        window,
    })
}

/// The authority without a user name or port, when it has one of them.
fn strip_userinfo_port(authority: &str) -> Option<&str> {
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host.split_once(':').map_or(host, |(h, _)| h);
    (host.len() != authority.len()).then_some(host)
}

/// A byte that may stand for itself in a link's query; `&` and `=` divide it.
fn query_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':' | b'/' | b'@')
}

/// A byte [`format`] writes as itself in a query value.
fn plain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':' | b'/')
}

/// A query value, percent-decoded strictly: every byte is a [`query_byte`] or a `%` with two
/// hex digits, and the result is text without control characters.
fn decode(value: &str) -> Result<String, Refusal> {
    if value.is_empty() {
        return Err(Refusal::Malformed);
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = bytes.get(i + 1..i + 3).ok_or(Refusal::Malformed)?;
                let hex = std::str::from_utf8(hex).map_err(|_| Refusal::Malformed)?;
                if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(Refusal::Malformed);
                }
                out.push(u8::from_str_radix(hex, 16).map_err(|_| Refusal::Malformed)?);
                i += 3;
            }
            b if query_byte(b) => {
                out.push(b);
                i += 1;
            }
            _ => return Err(Refusal::Malformed),
        }
    }
    let text = String::from_utf8(out).map_err(|_| Refusal::Malformed)?;
    if text.chars().any(char::is_control) {
        return Err(Refusal::BadCharacter);
    }
    Ok(text)
}

fn encode(value: &str, out: &mut String) {
    for b in value.bytes() {
        if plain_byte(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
}

/// Whether `id` can be a Rex session or window ID: 1 to [`MAX_ID_LEN`] letters, digits and
/// `-`, `_`, `.` and `:` (`session:<uuid>`, `window:3`).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// A saved endpoint as a link names it: canonical, and without a user name, password, query
/// or fragment on a web endpoint or a password on an SSH one. An SSH endpoint with a query
/// or fragment cannot be named, nor can an empty, overlong or control-containing endpoint.
pub fn sanitize_endpoint(endpoint: &str) -> Option<String> {
    let canonical = crate::hosts::canonical_endpoint(endpoint);
    let clean = match canonical.split_once("://") {
        Some(("http" | "https" | "ws" | "wss", _)) => {
            let mut url = url::Url::parse(&canonical).ok()?;
            url.set_username("").ok()?;
            url.set_password(None).ok()?;
            url.set_query(None);
            url.set_fragment(None);
            url.as_str().trim_end_matches('/').to_owned()
        }
        Some(("ssh", rest)) => {
            // SSH socket paths are literal. Don't guess which part to keep or copy the suffix.
            if rest.contains(['?', '#']) {
                return None;
            }
            let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            match authority.rsplit_once('@') {
                Some((user, host)) => {
                    let user = user.split_once(':').map_or(user, |(user, _)| user);
                    if user.is_empty() {
                        format!("ssh://{host}{path}")
                    } else {
                        format!("ssh://{user}@{host}{path}")
                    }
                }
                None => canonical,
            }
        }
        _ => canonical,
    };
    (!clean.is_empty() && clean.len() <= MAX_ENDPOINT_LEN && !clean.chars().any(char::is_control))
        .then_some(clean)
}

/// The link to `session`, or its tab `window`, on the host saved as `endpoint`. None when the
/// endpoint or an ID cannot be put in a link.
pub fn format(endpoint: &str, session: &str, window: Option<&str>) -> Option<String> {
    let host = sanitize_endpoint(endpoint)?;
    if !valid_id(session) || window.is_some_and(|w| !valid_id(w)) {
        return None;
    }
    let mut link = String::from("rex://session?host=");
    encode(&host, &mut link);
    link.push_str("&session=");
    encode(session, &mut link);
    if let Some(window) = window {
        link.push_str("&tab=");
        encode(window, &mut link);
    }
    (link.len() <= MAX_LEN).then_some(link)
}

/// Which saved host a link names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The index of the one saved host it names.
    Found(usize),
    /// No saved host has its endpoint.
    Unknown,
    /// More than one saved host has it.
    Ambiguous,
}

/// The one saved host (by `endpoints`, in saved order) a link's `host` names. `local` is the
/// host saved with this computer's own socket, `local_endpoint`.
pub fn resolve<'a>(
    host: &LinkHost,
    endpoints: impl IntoIterator<Item = &'a str>,
    local_endpoint: &str,
) -> Resolution {
    let wanted = match host {
        LinkHost::Local => sanitize_endpoint(local_endpoint),
        LinkHost::Endpoint(endpoint) => Some(endpoint.clone()),
    };
    let Some(wanted) = wanted else {
        return Resolution::Unknown;
    };
    let mut found = None;
    for (index, endpoint) in endpoints.into_iter().enumerate() {
        if sanitize_endpoint(endpoint).as_ref() == Some(&wanted) {
            if found.is_some() {
                return Resolution::Ambiguous;
            }
            found = Some(index);
        }
    }
    found.map_or(Resolution::Unknown, Resolution::Found)
}

impl SessionLink {
    /// This link written out again in its one canonical form.
    pub fn to_url(&self) -> String {
        let mut link = String::from("rex://session?host=");
        match &self.host {
            LinkHost::Local => link.push_str(LOCAL),
            LinkHost::Endpoint(endpoint) => encode(endpoint, &mut link),
        }
        link.push_str("&session=");
        encode(&self.session, &mut link);
        if let Some(window) = &self.window {
            link.push_str("&tab=");
            encode(window, &mut link);
        }
        link
    }
}

#[cfg(test)]
mod tests;
