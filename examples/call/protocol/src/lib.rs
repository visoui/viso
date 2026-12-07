//! What the call app and its signaling server say to each other: JSON
//! objects, one in each WebSocket text frame, told apart by their `type`.
//!
//! A client opens a socket to the server and takes a name with
//! [`Request::Hello`]; the server answers [`Notice::Welcome`], with the
//! STUN and TURN servers calls go through, or [`Notice::Refused`]. From
//! then on the server tells every client who is online
//! ([`Notice::Presence`]) whenever that changes, and passes on what one
//! client sends another by name ([`Request::Send`] in,
//! [`Notice::Signal`] out), or says the name is not online
//! ([`Notice::Unreachable`]).
//!
//! A call is a run of [`Signal`]s under one id: the caller's
//! [`Signal::Call`] rings the other side, whose [`Signal::Accept`] has the
//! caller make the WebRTC offer; the answer and each side's candidates
//! follow, and either side's [`Signal::Hangup`] ends it.
//!
//! ```json
//! {"type":"hello","name":"ada"}
//! {"type":"welcome","name":"ada","ice_servers":[{"urls":["stun:stun.example.com"]}]}
//! {"type":"presence","online":["ada","grace"]}
//! {"type":"send","to":"grace","signal":{"type":"call","id":"6ba7…","video":true}}
//! {"type":"signal","from":"ada","signal":{"type":"call","id":"6ba7…","video":true}}
//! ```

use serde::{Deserialize, Serialize};

/// The port the server listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 8790;

/// The longest name a client may take, in characters.
pub const MAX_NAME: usize = 24;

/// What a client asks of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Takes `name` for this connection, once.
    Hello { name: String },
    /// Passes `signal` to the client named `to`.
    Send { to: String, signal: Signal },
}

/// What the server tells a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Notice {
    /// The name was taken for this connection; calls go through
    /// `ice_servers`.
    Welcome {
        name: String,
        ice_servers: Vec<IceServer>,
    },
    /// The hello was refused: the name is taken, or not a name.
    Refused { reason: String },
    /// Everyone online now, this client among them, in order.
    Presence { online: Vec<String> },
    /// A signal the client named `from` sent this one.
    Signal { from: String, signal: Signal },
    /// No client named `to` is online to take what was sent.
    Unreachable { to: String },
}

/// What one client sends another about a call, the call named by `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Signal {
    /// Rings the other side: a voice call, or a video call.
    Call { id: String, video: bool },
    /// The other side answered, sending pictures or not.
    Accept { id: String, video: bool },
    /// The caller's WebRTC offer, as SDP.
    Offer { id: String, sdp: String },
    /// The answer to it.
    Answer { id: String, sdp: String },
    /// A candidate of the sender's, its `candidate:` line.
    Candidate { id: String, candidate: String },
    /// The call is over on the sender's side.
    Hangup { id: String, reason: Reason },
}

impl Signal {
    /// The call it is about.
    pub fn id(&self) -> &str {
        match self {
            Signal::Call { id, .. }
            | Signal::Accept { id, .. }
            | Signal::Offer { id, .. }
            | Signal::Answer { id, .. }
            | Signal::Candidate { id, .. }
            | Signal::Hangup { id, .. } => id,
        }
    }
}

/// Why a side hung up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Hung up, or gave up calling.
    Ended,
    /// Declined the call ringing.
    Declined,
    /// Already in a call.
    Busy,
    /// Let the call ring out.
    Missed,
    /// The call's connection could not be made or kept.
    Failed,
}

/// A STUN or TURN server, as a browser's `RTCIceServer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// `message` as the JSON text a frame carries.
pub fn encode(message: &impl Serialize) -> String {
    serde_json::to_string(message).expect("the messages always serialize")
}

/// The message `text` holds, or why it holds none.
pub fn decode<T: for<'a> Deserialize<'a>>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| e.to_string())
}

/// `name` as a client may take it, trimmed; why not where it may not:
/// empty, too long, or holding control characters.
pub fn check_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A name is needed");
    }
    if name.chars().count() > MAX_NAME {
        return Err("That name is too long");
    }
    if name.chars().any(char::is_control) {
        return Err("A name is plain text");
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_go_as_tagged_json() {
        let hello = Request::Hello { name: "ada".into() };
        assert_eq!(encode(&hello), r#"{"type":"hello","name":"ada"}"#);
        let send = Request::Send {
            to: "grace".into(),
            signal: Signal::Hangup {
                id: "1".into(),
                reason: Reason::Declined,
            },
        };
        assert_eq!(
            encode(&send),
            r#"{"type":"send","to":"grace","signal":{"type":"hangup","id":"1","reason":"declined"}}"#
        );
        assert_eq!(decode::<Request>(&encode(&send)), Ok(send));
        let welcome: Notice = decode(
            r#"{"type":"welcome","name":"ada","ice_servers":[{"urls":["stun:a"]},{"urls":["turn:b"],"username":"u","credential":"c"}]}"#,
        )
        .unwrap();
        let Notice::Welcome { ice_servers, .. } = welcome else {
            panic!("not a welcome");
        };
        assert_eq!(ice_servers[0].username, None);
        assert_eq!(ice_servers[1].credential.as_deref(), Some("c"));
        assert!(decode::<Request>(r#"{"type":"shout"}"#).is_err());
    }

    #[test]
    fn names_are_plain_and_short() {
        assert_eq!(check_name("  Ada "), Ok("Ada".into()));
        assert!(check_name("   ").is_err());
        assert!(check_name(&"x".repeat(MAX_NAME + 1)).is_err());
        assert!(check_name("a\nb").is_err());
        assert_eq!(check_name("李雷"), Ok("李雷".into()));
    }
}
