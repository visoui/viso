//! A connection to a message bus: the socket, the `EXTERNAL` handshake,
//! `Hello`, and a reader thread that hands each reply to the call waiting
//! on it, each signal to the subscriptions it matches, and each method call
//! to the object served at its path.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::message::{Kind, Message, NO_REPLY_EXPECTED};
use super::wire::Value;

/// How long a call waits for its reply.
const CALL_TIMEOUT: Duration = Duration::from_secs(25);

/// What went wrong on the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No bus to connect to, or the connection broke.
    Io(String),
    /// The bus or the peer answered with an error.
    Remote { name: String, text: String },
    /// No reply came in time.
    Timeout,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "D-Bus: {e}"),
            Error::Remote { name, text } => write!(f, "{name}: {text}"),
            Error::Timeout => write!(f, "D-Bus: no reply in time"),
        }
    }
}

impl std::error::Error for Error {}

/// The error an object answers a call with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub name: &'static str,
    pub text: String,
}

impl Fault {
    pub fn invalid_args(text: impl Into<String>) -> Fault {
        Fault {
            name: "org.freedesktop.DBus.Error.InvalidArgs",
            text: text.into(),
        }
    }

    pub fn unknown_method(text: impl Into<String>) -> Fault {
        Fault {
            name: "org.freedesktop.DBus.Error.UnknownMethod",
            text: text.into(),
        }
    }
}

/// An object served on the bus — at one path, or at every path under a
/// prefix ([`Connection::serve_subtree`]), each method told the path asked
/// for. Its methods run on the connection's reader thread, so they must not
/// wait on a reply from the same connection.
pub trait Object: Send + Sync {
    /// The interfaces at `path`, as introspection XML (the `<interface>`
    /// elements); `None` when nothing is there.
    fn introspection(&self, path: &str) -> Option<String>;

    /// Answers `member` of `interface` at `path`, called with `args`.
    fn call(
        &self,
        path: &str,
        interface: &str,
        member: &str,
        args: &[Value],
    ) -> Result<Vec<Value>, Fault>;

    /// The property `name` of `interface` at `path`.
    fn property(&self, path: &str, interface: &str, name: &str) -> Option<Value>;

    /// Every property of `interface` at `path`, by name.
    fn properties(&self, path: &str, interface: &str) -> Vec<(String, Value)>;

    /// Sets the property `name`; `false` when it cannot be set.
    fn set_property(&self, path: &str, interface: &str, name: &str, value: &Value) -> bool {
        let _ = (path, interface, name, value);
        false
    }
}

/// A rule a signal must match to reach a subscription; `None` matches any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Match {
    pub sender: Option<String>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    /// The first argument, a string.
    pub arg0: Option<String>,
}

impl Match {
    fn rule(&self) -> String {
        let mut rule = String::from("type='signal'");
        for (key, value) in [
            ("sender", &self.sender),
            ("path", &self.path),
            ("interface", &self.interface),
            ("member", &self.member),
            ("arg0", &self.arg0),
        ] {
            if let Some(value) = value {
                rule.push_str(&format!(",{key}='{value}'"));
            }
        }
        rule
    }

    fn matches(&self, m: &Message) -> bool {
        let field = |want: &Option<String>, have: &Option<String>| {
            want.as_ref().is_none_or(|w| have.as_ref() == Some(w))
        };
        m.kind == Kind::Signal
            && field(&self.path, &m.path)
            && field(&self.interface, &m.interface)
            && field(&self.member, &m.member)
            && self
                .arg0
                .as_ref()
                .is_none_or(|a| m.body.first().and_then(Value::as_str) == Some(a))
            && self
                .sender
                .as_ref()
                // A well-known sender name arrives as its owner's unique
                // name; the bus filters by it already.
                .is_none_or(|s| !s.starts_with(':') || m.sender.as_ref() == Some(s))
    }
}

struct Inner {
    write: Mutex<UnixStream>,
    serial: AtomicU32,
    pending: Mutex<HashMap<u32, Sender<Message>>>,
    subscriptions: Mutex<Vec<(Match, Sender<Message>)>>,
    objects: Mutex<HashMap<String, Arc<dyn Object>>>,
    /// Objects serving every path under a prefix.
    subtrees: Mutex<Vec<(String, Arc<dyn Object>)>>,
    unique: Mutex<String>,
    closed: AtomicBool,
}

/// A connection, shared by clones.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

/// The session bus's address: `DBUS_SESSION_BUS_ADDRESS`, else the bus
/// socket in `XDG_RUNTIME_DIR`.
fn session_address() -> Option<String> {
    std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .ok()
        .filter(|a| !a.is_empty())
        .or_else(|| {
            let dir = std::env::var("XDG_RUNTIME_DIR").ok()?;
            Some(format!("unix:path={dir}/bus"))
        })
}

/// `%XX` escapes undone.
fn unescape(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = value.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A socket to the first `unix:` address of `address` that connects.
fn open(address: &str) -> Option<UnixStream> {
    for entry in address.split(';') {
        let Some(params) = entry.strip_prefix("unix:") else {
            continue;
        };
        let mut path = None;
        let mut abstract_name = None;
        for kv in params.split(',') {
            match kv.split_once('=') {
                Some(("path", v)) => path = Some(unescape(v)),
                Some(("abstract", v)) => abstract_name = Some(unescape(v)),
                _ => {}
            }
        }
        if let Some(path) = path
            && let Ok(stream) = UnixStream::connect(path)
        {
            return Some(stream);
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if let Some(name) = abstract_name {
            use std::os::linux::net::SocketAddrExt;
            if let Ok(addr) = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())
                && let Ok(stream) = UnixStream::connect_addr(&addr)
            {
                return Some(stream);
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let _ = abstract_name;
    }
    None
}

/// The `EXTERNAL` handshake: the peer credentials prove who connects.
fn authenticate(stream: &mut UnixStream) -> std::io::Result<()> {
    // SAFETY: a plain query.
    let uid = unsafe { libc::getuid() };
    let hex: String = uid
        .to_string()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    stream.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(&mut *stream).read_line(&mut line)?;
    if !line.starts_with("OK ") {
        return Err(std::io::Error::other(format!(
            "the bus refused the handshake: {}",
            line.trim()
        )));
    }
    stream.write_all(b"BEGIN\r\n")
}

impl Connection {
    /// The session bus.
    pub fn session() -> Result<Connection, Error> {
        let address = session_address().ok_or_else(|| Error::Io("no session bus".into()))?;
        Connection::open(&address)
    }

    /// The bus at `address` (`unix:path=…` or `unix:abstract=…`).
    pub fn open(address: &str) -> Result<Connection, Error> {
        let mut stream =
            open(address).ok_or_else(|| Error::Io(format!("cannot connect to {address}")))?;
        stream
            .set_read_timeout(Some(CALL_TIMEOUT))
            .map_err(|e| Error::Io(e.to_string()))?;
        authenticate(&mut stream).map_err(|e| Error::Io(e.to_string()))?;
        stream
            .set_read_timeout(None)
            .map_err(|e| Error::Io(e.to_string()))?;
        let read = stream.try_clone().map_err(|e| Error::Io(e.to_string()))?;
        let conn = Connection {
            inner: Arc::new(Inner {
                write: Mutex::new(stream),
                serial: AtomicU32::new(1),
                pending: Mutex::new(HashMap::new()),
                subscriptions: Mutex::new(Vec::new()),
                objects: Mutex::new(HashMap::new()),
                subtrees: Mutex::new(Vec::new()),
                unique: Mutex::new(String::new()),
                closed: AtomicBool::new(false),
            }),
        };
        let reader = Arc::downgrade(&conn.inner);
        std::thread::Builder::new()
            .name("viso-dbus".into())
            .stack_size(256 * 1024)
            .spawn(move || read_loop(read, &reader))
            .map_err(|e| Error::Io(e.to_string()))?;
        let hello = conn.call(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "Hello",
            vec![],
        )?;
        let name = hello.first().and_then(Value::as_str).unwrap_or_default();
        *crate::thread::lock(&conn.inner.unique) = name.to_owned();
        Ok(conn)
    }

    /// The bus's name for this connection.
    pub fn unique_name(&self) -> String {
        crate::thread::lock(&self.inner.unique).clone()
    }

    fn send(&self, message: &Message) -> Result<u32, Error> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(Error::Io("the connection closed".into()));
        }
        let serial = self.inner.serial.fetch_add(1, Ordering::Relaxed);
        let bytes = message.encode(serial);
        crate::thread::lock(&self.inner.write)
            .write_all(&bytes)
            .map_err(|e| Error::Io(e.to_string()))?;
        Ok(serial)
    }

    /// Calls `member` and waits for its reply's body.
    pub fn call(
        &self,
        destination: Option<&str>,
        path: &str,
        interface: Option<&str>,
        member: &str,
        args: Vec<Value>,
    ) -> Result<Vec<Value>, Error> {
        let (tx, rx) = mpsc::channel();
        let message = Message::call(destination, path, interface, member, args);
        // The serial is known only once sent: register under the lock that
        // the reader takes, so the reply cannot come first.
        let mut pending = crate::thread::lock(&self.inner.pending);
        let serial = self.send(&message)?;
        pending.insert(serial, tx);
        drop(pending);
        let reply = rx.recv_timeout(CALL_TIMEOUT);
        crate::thread::lock(&self.inner.pending).remove(&serial);
        match reply {
            Ok(m) if m.kind == Kind::Error => Err(Error::Remote {
                name: m.error_name.unwrap_or_default(),
                text: m
                    .body
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
            Ok(m) => Ok(m.body),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(Error::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(Error::Io("the connection closed".into()))
            }
        }
    }

    /// Calls `member` and does not wait: no reply is asked for.
    pub fn call_no_reply(
        &self,
        destination: Option<&str>,
        path: &str,
        interface: Option<&str>,
        member: &str,
        args: Vec<Value>,
    ) -> Result<(), Error> {
        let mut message = Message::call(destination, path, interface, member, args);
        message.flags |= NO_REPLY_EXPECTED;
        self.send(&message).map(|_| ())
    }

    /// Emits a signal from `path`.
    pub fn emit(
        &self,
        path: &str,
        interface: &str,
        member: &str,
        args: Vec<Value>,
    ) -> Result<(), Error> {
        self.send(&Message::signal(path, interface, member, args))
            .map(|_| ())
    }

    /// The signals that match `rule` from now on, until the receiver is
    /// dropped.
    pub fn subscribe(&self, rule: Match) -> Result<Receiver<Message>, Error> {
        let (tx, rx) = mpsc::channel();
        crate::thread::lock(&self.inner.subscriptions).push((rule.clone(), tx));
        self.bus("AddMatch", vec![Value::str(rule.rule())])?;
        Ok(rx)
    }

    /// Serves `object` at `path`, in place of any served there.
    pub fn serve(&self, path: &str, object: Arc<dyn Object>) {
        crate::thread::lock(&self.inner.objects).insert(path.to_owned(), object);
    }

    /// Stops serving the object at `path`.
    pub fn unserve(&self, path: &str) {
        crate::thread::lock(&self.inner.objects).remove(path);
    }

    /// Serves `object` at every path under `prefix` (and `prefix` itself)
    /// that no [`serve`](Self::serve) claims.
    pub fn serve_subtree(&self, prefix: &str, object: Arc<dyn Object>) {
        let mut subtrees = crate::thread::lock(&self.inner.subtrees);
        subtrees.retain(|(p, _)| p != prefix);
        subtrees.push((prefix.to_owned(), object));
    }

    /// The object serving `path`.
    fn object_at(&self, path: &str) -> Option<Arc<dyn Object>> {
        if let Some(object) = crate::thread::lock(&self.inner.objects).get(path) {
            return Some(object.clone());
        }
        crate::thread::lock(&self.inner.subtrees)
            .iter()
            .filter(|(prefix, _)| {
                path == prefix
                    || path
                        .strip_prefix(prefix.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, object)| object.clone())
    }

    /// Takes `name` on the bus; `false` when another owns it.
    pub fn request_name(&self, name: &str) -> Result<bool, Error> {
        // DO_NOT_QUEUE; 1 is PRIMARY_OWNER, 4 ALREADY_OWNER.
        let reply = self.bus("RequestName", vec![Value::str(name), Value::U32(4)])?;
        Ok(matches!(reply.first().and_then(Value::as_u32), Some(1 | 4)))
    }

    pub fn release_name(&self, name: &str) -> Result<(), Error> {
        self.bus("ReleaseName", vec![Value::str(name)]).map(|_| ())
    }

    /// Whether some connection owns `name`.
    pub fn name_has_owner(&self, name: &str) -> Result<bool, Error> {
        let reply = self.bus("NameHasOwner", vec![Value::str(name)])?;
        Ok(reply.first().and_then(Value::as_bool).unwrap_or(false))
    }

    fn bus(&self, member: &str, args: Vec<Value>) -> Result<Vec<Value>, Error> {
        self.call(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            member,
            args,
        )
    }

    /// `Properties.Get` of a remote object.
    pub fn get_property(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        name: &str,
    ) -> Result<Value, Error> {
        let reply = self.call(
            Some(destination),
            path,
            Some(PROPERTIES),
            "Get",
            vec![Value::str(interface), Value::str(name)],
        )?;
        reply
            .into_iter()
            .next()
            .ok_or_else(|| Error::Io("an empty Get reply".into()))
    }

    fn reply(&self, message: Message) {
        let _ = self.send(&message);
    }
}

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PEER: &str = "org.freedesktop.DBus.Peer";

fn read_loop(mut stream: UnixStream, inner: &std::sync::Weak<Inner>) {
    loop {
        let mut head = [0u8; 16];
        if stream.read_exact(&mut head).is_err() {
            break;
        }
        let Ok(len) = Message::length(&head) else {
            break;
        };
        let mut bytes = vec![0u8; len];
        bytes[..16].copy_from_slice(&head);
        if stream.read_exact(&mut bytes[16..]).is_err() {
            break;
        }
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let conn = Connection { inner };
        let Ok(message) = Message::decode(&bytes) else {
            continue;
        };
        dispatch(&conn, message);
    }
    if let Some(inner) = inner.upgrade() {
        inner.closed.store(true, Ordering::Release);
        // Waiting calls see the channel close.
        crate::thread::lock(&inner.pending).clear();
        crate::thread::lock(&inner.subscriptions).clear();
    }
}

fn dispatch(conn: &Connection, message: Message) {
    match message.kind {
        Kind::Return | Kind::Error => {
            let waiting = message
                .reply_serial
                .and_then(|s| crate::thread::lock(&conn.inner.pending).remove(&s));
            if let Some(tx) = waiting {
                let _ = tx.send(message);
            }
        }
        Kind::Signal => {
            let mut subs = crate::thread::lock(&conn.inner.subscriptions);
            subs.retain(|(rule, tx)| !rule.matches(&message) || tx.send(message.clone()).is_ok());
        }
        Kind::Call => {
            let reply = answer(conn, &message);
            if message.flags & NO_REPLY_EXPECTED == 0 {
                conn.reply(reply);
            }
        }
    }
}

/// The reply to a method call on a served object.
fn answer(conn: &Connection, call: &Message) -> Message {
    let path = call.path.as_deref().unwrap_or("/");
    let interface = call.interface.as_deref().unwrap_or_default();
    let member = call.member.as_deref().unwrap_or_default();
    if interface == PEER {
        return match member {
            "Ping" => Message::reply_to(call, vec![]),
            "GetMachineId" => {
                let id = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
                Message::reply_to(call, vec![Value::str(id.trim())])
            }
            _ => unknown(call),
        };
    }
    let object = conn.object_at(path);
    if interface == INTROSPECTABLE && member == "Introspect" {
        return Message::reply_to(
            call,
            vec![Value::str(introspect(conn, path, object.as_deref()))],
        );
    }
    let Some(object) = object else {
        return Message::error_to(
            call,
            "org.freedesktop.DBus.Error.UnknownObject",
            &format!("no object at {path}"),
        );
    };
    if interface == PROPERTIES {
        let arg = |i: usize| call.body.get(i).and_then(Value::as_str).unwrap_or_default();
        return match member {
            "Get" => match object.property(path, arg(0), arg(1)) {
                Some(value) => Message::reply_to(call, vec![Value::variant(value)]),
                None => Message::error_to(
                    call,
                    "org.freedesktop.DBus.Error.UnknownProperty",
                    &format!("no property {} on {}", arg(1), arg(0)),
                ),
            },
            "GetAll" => {
                Message::reply_to(call, vec![Value::dict_sv(object.properties(path, arg(0)))])
            }
            "Set" => {
                let value = call.body.get(2).map(Value::unwrapped);
                if value.is_some_and(|v| object.set_property(path, arg(0), arg(1), v)) {
                    Message::reply_to(call, vec![])
                } else {
                    Message::error_to(
                        call,
                        "org.freedesktop.DBus.Error.PropertyReadOnly",
                        &format!("{} cannot be set", arg(1)),
                    )
                }
            }
            _ => unknown(call),
        };
    }
    match object.call(path, interface, member, &call.body) {
        Ok(body) => Message::reply_to(call, body),
        Err(fault) => Message::error_to(call, fault.name, &fault.text),
    }
}

fn unknown(call: &Message) -> Message {
    Message::error_to(
        call,
        "org.freedesktop.DBus.Error.UnknownMethod",
        &format!("no method {:?}", call.member),
    )
}

/// The introspection document of `path`: its object's interfaces and the
/// served paths directly below it.
fn introspect(conn: &Connection, path: &str, object: Option<&dyn Object>) -> String {
    let mut xml = String::from(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" \
         \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n\
         <interface name=\"org.freedesktop.DBus.Introspectable\"><method name=\"Introspect\">\
         <arg name=\"xml\" type=\"s\" direction=\"out\"/></method></interface>\n\
         <interface name=\"org.freedesktop.DBus.Peer\"><method name=\"Ping\"/></interface>\n",
    );
    if let Some(own) = object.and_then(|o| o.introspection(path)) {
        xml.push_str(
            "<interface name=\"org.freedesktop.DBus.Properties\"><method name=\"Get\">\
             <arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/>\
             <arg type=\"v\" direction=\"out\"/></method><method name=\"GetAll\">\
             <arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
             </interface>\n",
        );
        xml.push_str(&own);
    }
    let prefix = if path == "/" {
        "/".to_owned()
    } else {
        format!("{path}/")
    };
    let mut children: Vec<String> = crate::thread::lock(&conn.inner.objects)
        .keys()
        .filter_map(|p| p.strip_prefix(&prefix))
        .filter_map(|rest| rest.split('/').next())
        .filter(|c| !c.is_empty())
        .map(str::to_owned)
        .collect();
    children.sort();
    children.dedup();
    for child in children {
        xml.push_str(&format!("<node name=\"{child}\"/>\n"));
    }
    xml.push_str("</node>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_reads_as_the_bus_takes_it_and_filters_alike() {
        let rule = Match {
            interface: Some("org.freedesktop.DBus".into()),
            member: Some("NameOwnerChanged".into()),
            arg0: Some("org.kde.StatusNotifierWatcher".into()),
            ..Match::default()
        };
        assert_eq!(
            rule.rule(),
            "type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged',\
             arg0='org.kde.StatusNotifierWatcher'"
        );
        let mut signal = Message::signal(
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameOwnerChanged",
            vec![
                Value::str("org.kde.StatusNotifierWatcher"),
                Value::str(""),
                Value::str(":1.2"),
            ],
        );
        assert!(rule.matches(&signal));
        signal.body[0] = Value::str("other");
        assert!(!rule.matches(&signal));
    }

    #[test]
    fn an_address_s_escapes_are_undone() {
        assert_eq!(unescape("/run/user/1000/b%75s"), "/run/user/1000/bus");
        assert!(open("tcp:host=x").is_none());
    }
}
