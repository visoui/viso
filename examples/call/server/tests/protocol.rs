//! The server over real sockets on loopback: names taken and refused, who
//! is online, signals passed on by name, and a client going.

use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use tungstenite::{Message, WebSocket};
use viso_example_call_protocol::{IceServer, Notice, Reason, Request, Signal, decode, encode};
use viso_example_call_server::{Config, Server};

fn server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = Config {
        ice_servers: vec![IceServer {
            urls: vec!["stun:stun.example.com:3478".into()],
            username: None,
            credential: None,
        }],
        log: false,
    };
    Server::start(listener, config).unwrap()
}

/// A client of `server`'s, connected.
struct Client(WebSocket<TcpStream>);

impl Client {
    fn connect(server: &Server) -> Client {
        let stream = TcpStream::connect(server.local_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let url = format!("ws://{}/", server.local_addr());
        let (socket, _) = tungstenite::client(url.as_str(), stream).unwrap();
        Client(socket)
    }

    fn send(&mut self, request: &Request) {
        self.0.send(Message::text(encode(request))).unwrap();
    }

    /// The next notice, skipping control frames.
    fn next(&mut self) -> Notice {
        loop {
            match self.0.read().expect("a notice within 5 s") {
                Message::Text(text) => return decode(text.as_str()).unwrap(),
                Message::Close(_) => panic!("the server closed"),
                _ => {}
            }
        }
    }

    /// Takes `name`, answering the welcome's servers; the presence that
    /// follows is left to read.
    fn hello(&mut self, name: &str) -> Vec<IceServer> {
        self.send(&Request::Hello { name: name.into() });
        match self.next() {
            Notice::Welcome {
                name: taken,
                ice_servers,
            } => {
                assert_eq!(taken, name);
                ice_servers
            }
            other => panic!("not welcomed: {other:?}"),
        }
    }

    fn presence(&mut self) -> Vec<String> {
        match self.next() {
            Notice::Presence { online } => online,
            other => panic!("not a presence: {other:?}"),
        }
    }
}

#[test]
fn clients_meet_and_signal_each_other_by_name() {
    let server = server();
    let mut ada = Client::connect(&server);
    let servers = ada.hello("ada");
    assert_eq!(servers[0].urls, ["stun:stun.example.com:3478"]);
    assert_eq!(ada.presence(), ["ada"]);

    let mut grace = Client::connect(&server);
    grace.hello("grace");
    assert_eq!(grace.presence(), ["ada", "grace"]);
    assert_eq!(ada.presence(), ["ada", "grace"]);

    // A name differing in case alone is taken; a blank one is no name.
    let mut other = Client::connect(&server);
    other.send(&Request::Hello { name: "ADA".into() });
    assert!(matches!(other.next(), Notice::Refused { .. }));
    other.send(&Request::Hello { name: "  ".into() });
    assert!(matches!(other.next(), Notice::Refused { .. }));
    // Nothing is passed on for a connection without a name.
    other.send(&Request::Send {
        to: "ada".into(),
        signal: Signal::Call {
            id: "0".into(),
            video: false,
        },
    });

    // Signals go to the name, from the sender's.
    let call = Signal::Call {
        id: "1".into(),
        video: true,
    };
    ada.send(&Request::Send {
        to: "grace".into(),
        signal: call.clone(),
    });
    assert_eq!(
        grace.next(),
        Notice::Signal {
            from: "ada".into(),
            signal: call
        }
    );
    let hangup = Signal::Hangup {
        id: "1".into(),
        reason: Reason::Declined,
    };
    grace.send(&Request::Send {
        to: "ada".into(),
        signal: hangup.clone(),
    });
    assert_eq!(
        ada.next(),
        Notice::Signal {
            from: "grace".into(),
            signal: hangup
        }
    );

    // A name no one has is unreachable; a second hello is refused.
    ada.send(&Request::Send {
        to: "nobody".into(),
        signal: Signal::Accept {
            id: "2".into(),
            video: false,
        },
    });
    assert_eq!(
        ada.next(),
        Notice::Unreachable {
            to: "nobody".into()
        }
    );
    ada.send(&Request::Hello { name: "bob".into() });
    assert!(matches!(ada.next(), Notice::Refused { .. }));

    // A client going is gone from everyone's list, its name free again.
    drop(grace);
    assert_eq!(ada.presence(), ["ada"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.online() != ["ada"] {
        assert!(Instant::now() < deadline, "grace stayed online");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut again = Client::connect(&server);
    again.hello("grace");
    assert_eq!(again.presence(), ["ada", "grace"]);
    assert_eq!(ada.presence(), ["ada", "grace"]);
}
