//! The host's end of the dev channel: accept
//! each connection the launched app opens on the loopback listener, check its
//! [`RuntimeHello`] against the session, and once accepted carry what the
//! runtime sends to the session and what the session sends to the runtime.
//!
//! Each connection is read by its own thread. A wrong token is dropped
//! unanswered; another protocol, session, build or compiler schema is refused
//! with a [`Reject`] naming the reason. An accepted runtime gets a writer
//! thread fed by a channel, so the session never blocks on a runtime that
//! reads slowly; the writer ends when the session lets the runtime go or a
//! write fails. Each accepted connection counts the bytes it carries each
//! way, for the session's status of the runtime.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use viso_dev_protocol::wire::{
    BuildId, DEV_PROTOCOL_VERSION, DevSessionId, FrameError, HostExpect, HostHello, HostMessage,
    ProjectFingerprint, Reject, RuntimeHello, RuntimeMessage, RuntimeSessionId, SchemaFingerprint,
    WireError, accept_runtime, read_frame, write_frame,
};

/// How long a dev connection has to present the session token.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// What a dev connection must present, and what the host answers it with.
#[derive(Debug, Clone)]
pub struct Expect {
    pub token: String,
    pub dev_session: DevSessionId,
    /// The build of each lane the session launched, in lane order.
    pub builds: Vec<BuildId>,
    pub project: ProjectFingerprint,
    pub schema: SchemaFingerprint,
}

/// What a connection's writer sends: a message, or one already framed
/// ([`frame_into`](viso_dev_protocol::wire::frame_into)), as a patch is to
/// learn its length.
#[derive(Debug)]
pub enum Outgoing {
    Message(HostMessage),
    Frame(Box<[u8]>),
}

impl From<HostMessage> for Outgoing {
    fn from(message: HostMessage) -> Outgoing {
        Outgoing::Message(message)
    }
}

/// An accepted runtime: its hello, the channel its writer sends from, and
/// what its connection carried.
#[derive(Debug)]
pub struct Connection {
    pub hello: RuntimeHello,
    pub writer: Sender<Outgoing>,
    pub traffic: Arc<Traffic>,
}

/// The bytes a dev connection carried since it was accepted.
#[derive(Debug, Default)]
pub struct Traffic {
    sent: AtomicU64,
    received: AtomicU64,
}

impl Traffic {
    /// The bytes written to the runtime.
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    /// The bytes read from the runtime.
    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }
}

/// A half of a connection that adds what it carries to its [`Traffic`].
struct Counted<T> {
    inner: T,
    traffic: Arc<Traffic>,
}

impl<T: Write> Write for Counted<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.traffic.sent.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<T: Read> Read for Counted<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.traffic.received.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// What the connection threads hand the session.
#[derive(Debug)]
pub enum LinkEvent {
    /// A runtime the host accepted.
    Connected(Connection),
    /// A message from the accepted runtime of this launch: across a warm
    /// restart the old one's last messages may arrive after the new one
    /// connected.
    Runtime(RuntimeSessionId, RuntimeMessage),
    /// The accepted runtime of this launch closed its connection.
    Closed(RuntimeSessionId),
    /// A connection that was dropped or refused, and why.
    Refused(String),
}

/// Where the connection threads deliver; `false` once nobody listens.
pub type Deliver = Arc<dyn Fn(LinkEvent) -> bool + Send + Sync>;

/// The bytes of a dev connection: a TCP stream, or the messages of a
/// WebSocket the web dev server accepted.
pub trait DevStream: Read + Write + Send + 'static {
    /// The half a writer thread writes to.
    type Writer: Write + Send + 'static;

    /// Bounds how long a read waits.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;

    /// A writer onto the same connection.
    fn writer(&self) -> io::Result<Self::Writer>;
}

impl DevStream for TcpStream {
    type Writer = TcpStream;

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    fn writer(&self) -> io::Result<TcpStream> {
        self.try_clone()
    }
}

/// The connections a session accepted, each with the thread reading it.
#[derive(Default)]
pub struct Links(Vec<(JoinHandle<()>, TcpStream)>);

impl Links {
    /// Ends every connection: what the apps sent before they went is read
    /// for up to `drain`, then the connections still open are closed, which
    /// ends their readers, and the readers are joined. A device's tunnel
    /// (`adb reverse`) can hold a connection open after its app is gone, so
    /// waiting for its end alone never returns.
    pub fn end(self, drain: Duration) {
        let deadline = Instant::now() + drain;
        while Instant::now() < deadline && self.0.iter().any(|(thread, _)| !thread.is_finished()) {
            thread::sleep(Duration::from_millis(10));
        }
        for (thread, stream) in self.0 {
            if !thread.is_finished() {
                let _ = stream.shutdown(Shutdown::Both);
                #[cfg(windows)]
                end_read(&stream);
            }
            let _ = thread.join();
        }
    }
}

/// Ends a read waiting on `stream`, shut down already. Winsock fails the
/// reads begun after a shutdown but leaves one under way to wait for the
/// peer, which a tunnel's end never closes.
#[cfg(windows)]
fn end_read(stream: &TcpStream) {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::CancelIoEx;
    // SAFETY: the socket is open for as long as `stream` is borrowed, and no
    // overlapped structure is named: every request on it is cancelled.
    let _ = unsafe { CancelIoEx(HANDLE(stream.as_raw_socket() as *mut _), None) };
}

/// Accepts every connection waiting on `listener`, each read by its own
/// thread.
pub fn accept(listener: &TcpListener, expect: &Expect, deliver: &Deliver, links: &mut Links) {
    links.0.retain(|(thread, _)| !thread.is_finished());
    while let Ok((stream, _)) = listener.accept() {
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let Ok(closer) = stream.try_clone() else {
            continue;
        };
        let expect = expect.clone();
        let deliver = Arc::clone(deliver);
        let thread = thread::spawn(move || serve(stream, &expect, &*deliver));
        links.0.push((thread, closer));
    }
}

/// Reads one dev connection: the runtime's hello, checked against the
/// session — a wrong token is dropped unanswered, another protocol, session,
/// build or schema is refused with the reason — then what the runtime sends
/// until it closes the connection.
pub fn serve(mut stream: impl DevStream, expect: &Expect, deliver: &dyn Fn(LinkEvent) -> bool) {
    // A connection that never says hello must not hold the session open
    // after the app exits.
    if stream.set_read_timeout(Some(HELLO_TIMEOUT)).is_err() {
        return;
    }
    let refuse = |reason: String| {
        deliver(LinkEvent::Refused(reason));
    };
    let no_token = || refuse("a dev connection did not present the session token".into());
    let mut buf = Vec::new();
    let hello = match read_frame::<RuntimeMessage>(&mut stream, &mut buf) {
        Ok(Some(RuntimeMessage::Hello(hello))) => hello,
        Ok(None) => return,
        Err(FrameError::Wire(WireError::Version { peer })) => {
            let reject = Reject::Protocol {
                host: DEV_PROTOCOL_VERSION,
            };
            let _ = write_frame(&mut stream, &HostMessage::Reject(reject));
            return refuse(format!(
                "the app speaks dev protocol version {peer}, `viso run` \
                 {DEV_PROTOCOL_VERSION}; rebuild it"
            ));
        }
        _ => return no_token(),
    };
    let host = HostExpect {
        token: &expect.token,
        dev_session: expect.dev_session,
        builds: &expect.builds,
        schema: expect.schema,
    };
    match accept_runtime(&hello, &host) {
        Ok(()) => {}
        Err(None) => return no_token(),
        Err(Some(reject)) => {
            let _ = write_frame(&mut stream, &HostMessage::Reject(reject));
            return refuse(reject.to_string());
        }
    }
    let accepted = HostMessage::Hello(HostHello {
        protocol_version: DEV_PROTOCOL_VERSION,
        dev_session: expect.dev_session,
        runtime_session: hello.runtime_session,
        project_fingerprint: expect.project,
        expected_build_id: hello.build_id,
    });
    if write_frame(&mut stream, &accepted).is_err() || stream.set_read_timeout(None).is_err() {
        return;
    }
    let Ok(write_half) = stream.writer() else {
        return;
    };
    let traffic = Arc::new(Traffic::default());
    let mut write_half = Counted {
        inner: write_half,
        traffic: Arc::clone(&traffic),
    };
    let launch = hello.runtime_session;
    let (writer, to_send) = mpsc::channel::<Outgoing>();
    let spawned = thread::Builder::new()
        .name("viso-dev-write".into())
        .spawn(move || {
            for outgoing in to_send {
                let written = match outgoing {
                    Outgoing::Message(message) => write_frame(&mut write_half, &message),
                    Outgoing::Frame(frame) => write_half.write_all(&frame),
                };
                if written.is_err() {
                    return;
                }
            }
        });
    let connection = Connection {
        hello,
        writer,
        traffic: Arc::clone(&traffic),
    };
    if spawned.is_err() || !deliver(LinkEvent::Connected(connection)) {
        return;
    }
    let mut stream = Counted {
        inner: &mut stream,
        traffic,
    };
    loop {
        match read_frame::<RuntimeMessage>(&mut stream, &mut buf) {
            Ok(Some(RuntimeMessage::Hello(_))) | Err(FrameError::Wire(_)) => {
                refuse("the app sent a malformed dev frame".into());
                break;
            }
            Ok(Some(message)) => {
                if !deliver(LinkEvent::Runtime(launch, message)) {
                    return;
                }
            }
            Ok(None) | Err(FrameError::Io(_)) => break,
        }
    }
    deliver(LinkEvent::Closed(launch));
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::sync::Mutex;

    use viso_dev_protocol::wire::{self, Domains, LogLevel, Revision, RuntimeTarget, same_token};

    use super::*;

    fn expect() -> Expect {
        Expect {
            token: "token".into(),
            dev_session: DevSessionId(11),
            builds: vec![BuildId(22)],
            project: ProjectFingerprint(33),
            schema: SchemaFingerprint(55),
        }
    }

    fn hello() -> RuntimeHello {
        RuntimeHello {
            protocol_version: DEV_PROTOCOL_VERSION,
            token: "token".into(),
            dev_session: DevSessionId(11),
            runtime_session: RuntimeSessionId(44),
            build_id: BuildId(22),
            current_revision: Revision::LAUNCH,
            schema_fingerprint: SchemaFingerprint(55),
            capabilities: Domains::NONE,
            target: RuntimeTarget::DesktopHost,
            shader_lang: viso_dev_protocol::wire::ShaderLang::Msl,
            inspector: viso_dev_protocol::inspect::InspectorCaps::TREE,
        }
    }

    /// What the host answers a connection that sends `first`, then `rest`
    /// once it is answered, and what the connection delivered.
    fn connect(first: &[u8], rest: &[RuntimeMessage]) -> (Option<HostMessage>, Vec<LinkEvent>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut app = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let got = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&got);
        let host = thread::spawn(move || {
            serve(stream, &expect(), &move |event| {
                into.lock().unwrap().push(event);
                true
            })
        });
        app.write_all(&(first.len() as u32).to_le_bytes()).unwrap();
        app.write_all(first).unwrap();
        let mut buf = Vec::new();
        let answer = read_frame::<HostMessage>(&mut app, &mut buf).ok().flatten();
        for message in rest {
            write_frame(&mut app, message).unwrap();
        }
        drop(app);
        host.join().unwrap();
        let got = std::mem::take(&mut *got.lock().unwrap());
        (answer, got)
    }

    fn hello_frame(hello: RuntimeHello) -> Vec<u8> {
        wire::encode(&RuntimeMessage::Hello(hello))
    }

    #[test]
    fn the_end_closes_a_connection_its_app_left_open() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        // A tunnel's end that stays open after the app behind it is gone.
        let mut app = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        write_frame(&mut app, &RuntimeMessage::Hello(hello())).unwrap();
        let deliver: Deliver = Arc::new(|_| true);
        let mut links = Links::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while links.0.is_empty() {
            accept(&listener, &expect(), &deliver, &mut links);
            assert!(Instant::now() < deadline, "never accepted");
            thread::sleep(Duration::from_millis(1));
        }
        let mut buf = Vec::new();
        let answer = read_frame::<HostMessage>(&mut app, &mut buf).unwrap();
        assert!(matches!(answer, Some(HostMessage::Hello(_))), "{answer:?}");

        let ending = Instant::now();
        links.end(Duration::from_millis(50));
        assert!(
            ending.elapsed() < Duration::from_secs(2),
            "{:?}",
            ending.elapsed()
        );
        assert!(!matches!(
            read_frame::<HostMessage>(&mut app, &mut buf),
            Ok(Some(_))
        ));
    }

    #[test]
    fn an_accepted_app_is_answered_and_its_messages_delivered() {
        let messages = [
            RuntimeMessage::Log {
                level: LogLevel::Error,
                line: "boom".into(),
            },
            RuntimeMessage::Dropped { count: 3 },
        ];
        let (answer, got) = connect(&hello_frame(hello()), &messages);
        assert_eq!(
            answer,
            Some(HostMessage::Hello(HostHello {
                protocol_version: DEV_PROTOCOL_VERSION,
                dev_session: DevSessionId(11),
                runtime_session: RuntimeSessionId(44),
                project_fingerprint: ProjectFingerprint(33),
                expected_build_id: BuildId(22),
            }))
        );
        assert!(
            matches!(
                &got[..],
                [
                    LinkEvent::Connected(Connection { hello: h, .. }),
                    LinkEvent::Runtime(_, RuntimeMessage::Log { line, .. }),
                    LinkEvent::Runtime(_, RuntimeMessage::Dropped { count: 3 }),
                    LinkEvent::Closed(_),
                ] if *h == hello() && line == "boom"
            ),
            "{got:?}"
        );
    }

    #[test]
    fn the_writer_carries_what_the_session_sends() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut app = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let (tx, rx) = mpsc::channel();
        let host =
            thread::spawn(move || serve(stream, &expect(), &move |event| tx.send(event).is_ok()));
        write_frame(&mut app, &RuntimeMessage::Hello(hello())).unwrap();
        let mut buf = Vec::new();
        assert!(matches!(
            read_frame::<HostMessage>(&mut app, &mut buf),
            Ok(Some(HostMessage::Hello(_)))
        ));
        let Ok(LinkEvent::Connected(connection)) = rx.recv() else {
            panic!("not connected");
        };
        let failure = HostMessage::Failure {
            file: wire::FileId(1),
            lines: vec!["line".into()],
        };
        connection.writer.send(failure.clone().into()).unwrap();
        assert_eq!(
            read_frame::<HostMessage>(&mut app, &mut buf).unwrap(),
            Some(failure)
        );
        drop(app);
        host.join().unwrap();
        assert!(matches!(rx.recv(), Ok(LinkEvent::Closed(_))));
    }

    #[test]
    fn a_wrong_token_is_dropped_unanswered() {
        for first in [
            hello_frame(RuntimeHello {
                token: "tokem".into(),
                ..hello()
            }),
            wire::encode(&RuntimeMessage::Dropped { count: 1 }),
            vec![0xFF; 3],
        ] {
            let (answer, got) = connect(&first, &[RuntimeMessage::Dropped { count: 1 }]);
            assert_eq!(answer, None);
            assert!(matches!(&got[..], [LinkEvent::Refused(_)]));
        }
    }

    #[test]
    fn another_protocol_session_build_or_schema_is_refused_with_the_reason() {
        let mut other_version = hello_frame(hello());
        other_version[5..7].copy_from_slice(&(DEV_PROTOCOL_VERSION + 1).to_le_bytes());
        let cases = [
            (
                other_version,
                Reject::Protocol {
                    host: DEV_PROTOCOL_VERSION,
                },
            ),
            (
                hello_frame(RuntimeHello {
                    dev_session: DevSessionId(1),
                    ..hello()
                }),
                Reject::Session,
            ),
            (
                hello_frame(RuntimeHello {
                    build_id: BuildId(1),
                    ..hello()
                }),
                Reject::Build,
            ),
            (
                hello_frame(RuntimeHello {
                    schema_fingerprint: SchemaFingerprint(1),
                    ..hello()
                }),
                Reject::Schema,
            ),
        ];
        for (first, reject) in cases {
            let (answer, got) = connect(&first, &[]);
            assert_eq!(answer, Some(HostMessage::Reject(reject)));
            assert!(
                matches!(&got[..], [LinkEvent::Refused(reason)] if reason.contains("rebuild") || reject == Reject::Session),
                "{got:?}"
            );
        }
    }

    #[test]
    fn a_malformed_frame_ends_the_connection() {
        let (_, got) = connect(
            &hello_frame(hello()),
            &[
                RuntimeMessage::Hello(hello()),
                RuntimeMessage::Dropped { count: 1 },
            ],
        );
        assert!(
            matches!(
                &got[..],
                [
                    LinkEvent::Connected(_),
                    LinkEvent::Refused(_),
                    LinkEvent::Closed(_)
                ]
            ),
            "{got:?}"
        );
        assert!(same_token("ab", "ab") && !same_token("ab", "abc"));
    }
}
