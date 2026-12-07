//! The call example's signaling server: clients keep a WebSocket open to
//! it, take a name, hear who else is online, and send each other what a
//! call needs by name, through it. It hands every client the STUN and
//! TURN servers its calls go through. The calls themselves go peer to
//! peer; the server sees only their descriptions and candidates.
//!
//! Each connection has a thread of its own, reading with a short timeout
//! so that what other clients send it goes out in between; nothing but
//! std's TCP and `tungstenite` is needed.

use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};
pub use viso_example_call_protocol::IceServer;
use viso_example_call_protocol::{Notice, Request, check_name, decode, encode};

/// How long a read waits before the messages for the client go out.
const POLL: Duration = Duration::from_millis(20);
/// How long the opening handshake and a write may take.
const PATIENCE: Duration = Duration::from_secs(10);
/// A client heard nothing from for this long is pinged; for twice as
/// long, let go.
const QUIET: Duration = Duration::from_secs(40);
/// The largest message taken: an SDP description is a few kilobytes.
const MAX_MESSAGE: usize = 64 << 10;

/// How the server is set up.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// The STUN and TURN servers clients' calls go through.
    pub ice_servers: Vec<IceServer>,
    /// Whether each client coming and going is written to stderr.
    pub log: bool,
}

/// A server running on a thread of its own, for as long as the process.
#[derive(Debug)]
pub struct Server {
    addr: SocketAddr,
    hub: Arc<Hub>,
}

impl Server {
    /// Serves on `listener` from a thread of its own.
    pub fn start(listener: TcpListener, config: Config) -> io::Result<Server> {
        let addr = listener.local_addr()?;
        let hub = Arc::new(Hub::new(config));
        let serving = hub.clone();
        std::thread::Builder::new()
            .name("call-server".into())
            .spawn(move || accept(&listener, &serving))?;
        Ok(Server { addr, hub })
    }

    /// Where it listens.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The names online now, in order.
    pub fn online(&self) -> Vec<String> {
        self.hub.clients().keys().cloned().collect()
    }
}

/// Serves on `listener` on this thread, until accepting fails.
pub fn serve(listener: &TcpListener, config: Config) -> io::Error {
    accept(listener, &Arc::new(Hub::new(config)))
}

fn accept(listener: &TcpListener, hub: &Arc<Hub>) -> io::Error {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let hub = hub.clone();
                let spawned = std::thread::Builder::new()
                    .name("call-client".into())
                    .spawn(move || connection(stream, &hub));
                if let Err(error) = spawned {
                    return error;
                }
            }
            // A connection that went before it was taken.
            Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {}
            Err(error) => return error,
        }
    }
}

/// The clients online, by name, each with where its messages go.
#[derive(Debug)]
struct Hub {
    config: Config,
    clients: Mutex<BTreeMap<String, Sender<String>>>,
}

impl Hub {
    fn new(config: Config) -> Hub {
        Hub {
            config,
            clients: Mutex::new(BTreeMap::new()),
        }
    }

    fn clients(&self) -> MutexGuard<'_, BTreeMap<String, Sender<String>>> {
        self.clients.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes `name` for the client `outbox` reaches: the name as taken,
    /// or why not. Names differing only in case are one name.
    fn join(&self, name: &str, outbox: &Sender<String>) -> Result<String, String> {
        let name = check_name(name).map_err(str::to_owned)?;
        let mut clients = self.clients();
        let folded = name.to_lowercase();
        if clients.keys().any(|taken| taken.to_lowercase() == folded) {
            return Err(format!("{name} is already online"));
        }
        clients.insert(name.clone(), outbox.clone());
        if self.config.log {
            eprintln!("{name} joined ({} online)", clients.len());
        }
        Ok(name)
    }

    fn leave(&self, name: &str) {
        let mut clients = self.clients();
        if clients.remove(name).is_some() && self.config.log {
            eprintln!("{name} left ({} online)", clients.len());
        }
    }

    /// Tells every client who is online.
    fn presence(&self) {
        let clients = self.clients();
        let online = clients.keys().cloned().collect();
        let notice = encode(&Notice::Presence { online });
        for outbox in clients.values() {
            let _ = outbox.send(notice.clone());
        }
    }

    /// Passes `notice` to `to`; whether it is online.
    fn pass(&self, to: &str, notice: &Notice) -> bool {
        match self.clients().get(to) {
            Some(outbox) => outbox.send(encode(notice)).is_ok(),
            None => false,
        }
    }
}

/// One client, from its handshake until it goes.
fn connection(stream: TcpStream, hub: &Hub) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(PATIENCE));
    let _ = stream.set_write_timeout(Some(PATIENCE));
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let Ok(mut socket) = tungstenite::accept_with_config(stream, Some(config)) else {
        return;
    };
    let _ = socket.get_ref().set_read_timeout(Some(POLL));
    let (outbox, inbox) = mpsc::channel();
    let mut client = Client {
        name: None,
        outbox,
        inbox,
    };
    client.run(&mut socket, hub);
    if let Some(name) = client.name.take() {
        hub.leave(&name);
        hub.presence();
    }
}

/// A connection's side of the hub: its name once taken, and its messages.
struct Client {
    name: Option<String>,
    outbox: Sender<String>,
    inbox: Receiver<String>,
}

impl Client {
    /// Reads and answers the client, passing on what others send it,
    /// until it closes or goes quiet.
    fn run(&mut self, socket: &mut WebSocket<TcpStream>, hub: &Hub) {
        let mut heard = Instant::now();
        let mut pinged = false;
        loop {
            while let Ok(text) = self.inbox.try_recv() {
                if socket.send(Message::text(text)).is_err() {
                    return;
                }
            }
            match socket.read() {
                Ok(message) => {
                    heard = Instant::now();
                    pinged = false;
                    if let Message::Text(text) = message
                        && let Some(reply) = self.request(text.as_str(), hub)
                        && socket.send(Message::text(encode(&reply))).is_err()
                    {
                        return;
                    }
                }
                Err(tungstenite::Error::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    let quiet = heard.elapsed();
                    if quiet > 2 * QUIET {
                        return;
                    }
                    if quiet > QUIET && !pinged {
                        pinged = true;
                        if socket.send(Message::Ping(Default::default())).is_err() {
                            return;
                        }
                    }
                }
                Err(_) => return,
            }
        }
    }

    /// Carries out what the client asked; what to answer it, if anything.
    /// Anything but a hello before the name is taken is passed over.
    fn request(&mut self, text: &str, hub: &Hub) -> Option<Notice> {
        let request = decode::<Request>(text).ok()?;
        match (request, &self.name) {
            (Request::Hello { name }, None) => match hub.join(&name, &self.outbox) {
                Ok(name) => {
                    self.name = Some(name.clone());
                    // The welcome goes first: the presence it is in waits
                    // in the client's inbox.
                    let _ = self.outbox.send(encode(&Notice::Welcome {
                        name,
                        ice_servers: hub.config.ice_servers.clone(),
                    }));
                    hub.presence();
                    None
                }
                Err(reason) => Some(Notice::Refused { reason }),
            },
            (Request::Hello { .. }, Some(name)) => Some(Notice::Refused {
                reason: format!("This connection is {name} already"),
            }),
            (Request::Send { to, signal }, Some(from)) => {
                let notice = Notice::Signal {
                    from: from.clone(),
                    signal,
                };
                (!hub.pass(&to, &notice)).then_some(Notice::Unreachable { to })
            }
            (Request::Send { .. }, None) => None,
        }
    }
}
