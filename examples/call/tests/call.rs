//! Two clients in one process calling each other through the signaling
//! server on loopback: real peer connections carrying the test tone and
//! pattern, the system's call integration a mock each.

use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use viso_call::{Calls, Mock, Request, Update};
use viso_example_call::{Capture, Client, Link, Options, Phase, Status};
use viso_example_call_server::{Config, Server};

fn server() -> Server {
    // Calls on loopback alone, their sound kept off the test machine.
    viso_rtc::testing::set_interfaces(Some(vec![Ipv4Addr::LOCALHOST.into()]));
    viso_rtc::testing::play_on_device(false);
    Server::start(TcpListener::bind("127.0.0.1:0").unwrap(), Config::default()).unwrap()
}

/// A client signed in as `name` on `server`, and the mock its calls ring
/// on.
fn client(server: &Server, name: &str) -> (Client, Mock) {
    let mock = Mock::new();
    let client = Client::new(Options {
        calls: Calls::mock(&mock),
        capture: Capture::Synthetic,
    });
    client.sign_in(name, format!("ws://{}", server.local_addr()));
    until(&client, "signed in", |s| s.link == Link::Online);
    (client, mock)
}

/// Waits for `client`'s status to be as `wanted` says, for 20 seconds at
/// most; answers it.
fn until(client: &Client, what: &str, wanted: impl Fn(&Status) -> bool) -> Status {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = client.status();
        if wanted(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "never {what}: {status:#?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_video_call_connects_carries_both_ways_and_hangs_up() {
    let server = server();
    let (ada, ada_calls) = client(&server, "ada");
    let (grace, grace_calls) = client(&server, "grace");
    until(&ada, "seeing grace", |s| s.people == ["grace"]);

    ada.dial("grace", true);
    let ringing = until(&grace, "rung", |s| s.phase == Phase::Ringing);
    assert_eq!(ringing.peer, "ada");
    assert!(ringing.incoming && ringing.video == cfg!(feature = "video"));
    // The call rang on the system's screen too.
    assert!(grace_calls.requests().iter().any(
        |r| matches!(r, Request::ReportIncoming(call) if call.name.as_deref() == Some("ada"))
    ));
    assert_eq!(
        until(&ada, "calling", |s| s.phase == Phase::Calling).peer,
        "grace"
    );

    grace.answer();
    until(&ada, "connected", |s| s.phase == Phase::Live);
    until(&grace, "connected", |s| s.phase == Phase::Live);
    // Each side's system was told the call connected.
    for calls in [&ada_calls, &grace_calls] {
        assert!(
            calls
                .requests()
                .iter()
                .any(|r| matches!(r, Request::Update(_, Update::Connected)))
        );
    }

    // Sound, and pictures where the build has them, go both ways: each
    // side receives what the other sends, and shows the other's pictures.
    let video = cfg!(feature = "video");
    for side in [&ada, &grace] {
        let status = until(side, "receiving", |s| {
            s.received_kbps > if video { 50 } else { 4 } && s.remote_video == video
        });
        assert!(
            status.seconds >= 0 && status.detail.contains("Opus"),
            "{status:#?}"
        );
        if video {
            assert!(status.detail.contains("H.26") || status.detail.contains("AV1"));
        }
    }

    // Muting is the system's to tell: it comes back as the call's state.
    grace.set_muted(true);
    until(&grace, "muted", |s| s.muted);
    grace.set_camera(false);
    until(&grace, "camera off", |s| !s.camera || !video);

    ada.hang_up();
    let ended = until(&grace, "hung up on", |s| s.phase == Phase::Idle);
    assert!(ended.notice.starts_with("Call ended"), "{}", ended.notice);
    until(&ada, "hung up", |s| s.phase == Phase::Idle);
}

#[test]
fn a_call_is_declined_turned_away_busy_or_unreachable() {
    let server = server();
    let (ada, _) = client(&server, "ada");
    let (grace, _) = client(&server, "grace");
    let (lin, _) = client(&server, "lin");
    until(&ada, "seeing the others", |s| s.people.len() == 2);

    // Declined.
    ada.dial("grace", false);
    until(&grace, "rung", |s| s.phase == Phase::Ringing);
    grace.decline();
    let declined = until(&ada, "declined", |s| s.phase == Phase::Idle);
    assert_eq!(declined.notice, "grace declined");
    until(&grace, "done", |s| s.phase == Phase::Idle);

    // Busy: grace is rung by ada, lin calls grace too.
    ada.dial("grace", false);
    until(&grace, "rung", |s| s.phase == Phase::Ringing);
    lin.dial("grace", false);
    let busy = until(&lin, "turned away", |s| s.notice.contains("another call"));
    assert_eq!(busy.phase, Phase::Idle);
    assert_eq!(grace.status().peer, "ada");

    // Given up on while it rings: missed on the other side.
    ada.hang_up();
    let missed = until(&grace, "missed", |s| s.phase == Phase::Idle);
    assert_eq!(missed.notice, "Missed call from ada");

    // Someone who went offline cannot be rung.
    drop(lin);
    until(&ada, "seeing lin go", |s| s.people == ["grace"]);
    ada.dial("lin", false);
    let gone = until(&ada, "unreachable", |s| {
        s.phase == Phase::Idle && s.notice.contains("lin")
    });
    assert!(gone.notice.contains("offline"), "{}", gone.notice);

    // Signing out clears everything; the name is free again.
    grace.sign_out();
    let out = until(&grace, "signed out", |s| s.link == Link::SignedOut);
    assert!(out.people.is_empty() && out.me.is_empty());
    until(&ada, "seeing grace go", |s| s.people.is_empty());
    grace.sign_in("grace", format!("ws://{}", server.local_addr()));
    until(&grace, "back", |s| s.link == Link::Online);
}

#[test]
fn a_name_taken_or_no_server_fails_the_sign_in() {
    let server = server();
    let (_ada, _) = client(&server, "ada");
    let other = Client::new(Options {
        calls: Calls::mock(&Mock::new()),
        capture: Capture::Synthetic,
    });
    other.sign_in("Ada", format!("ws://{}", server.local_addr()));
    let refused = until(&other, "refused", |s| {
        s.link == Link::SignedOut && s.notices > 0
    });
    assert!(
        refused.notice.contains("already online"),
        "{}",
        refused.notice
    );

    // Nothing listens on a port just let go of.
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    other.sign_in("bob", format!("ws://{free}"));
    let failed = until(&other, "failed", |s| {
        s.link == Link::SignedOut && s.notices > 1
    });
    assert!(
        failed.notice.starts_with("Can't reach"),
        "{}",
        failed.notice
    );
    other.sign_in("  ", "ws://127.0.0.1:1");
    let blank = until(&other, "told", |s| s.notices > 2);
    assert_eq!(blank.notice, "A name is needed");
}

#[test]
fn a_link_cut_in_the_background_comes_back_with_the_app() {
    let server = server();
    let relay = Relay::start(server.local_addr());
    let kim = Client::new(Options {
        calls: Calls::mock(&Mock::new()),
        capture: Capture::Synthetic,
    });
    kim.sign_in("kim", format!("ws://{}", relay.addr));
    until(&kim, "signed in", |s| s.link == Link::Online);

    // The system closes the app's socket and holds its network back: each
    // try is turned away, and the client waits longer between them, four
    // seconds after the second.
    let before = kim.status().notices;
    relay.cut();
    let lost = until(&kim, "turned away twice", |s| s.notices >= before + 3);
    assert_eq!(lost.link, Link::Offline);
    assert!(lost.notice.ends_with(": reconnecting"), "{}", lost.notice);

    // Back in the foreground, it reconnects at once rather than once the
    // four seconds are over.
    relay.mend();
    kim.resumed();
    let back = Instant::now();
    until(&kim, "back online", |s| s.link == Link::Online);
    assert!(
        back.elapsed() < Duration::from_secs(2),
        "{:?}",
        back.elapsed()
    );
    assert!(server.online().iter().any(|name| name == "kim"));
}

/// Stands between the clients and the server as the network does: `cut`
/// closes every connection through it and turns new ones away, as a
/// phone's system does to an app it sent to the background; `mend` lets
/// them through again.
struct Relay {
    addr: SocketAddr,
    state: Arc<RelayState>,
}

#[derive(Default)]
struct RelayState {
    cut: AtomicBool,
    streams: Mutex<Vec<TcpStream>>,
}

impl Relay {
    fn start(server: SocketAddr) -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(RelayState::default());
        let relaying = state.clone();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                if relaying.cut.load(Ordering::SeqCst) {
                    continue;
                }
                let Ok(upstream) = TcpStream::connect(server) else {
                    continue;
                };
                let mut streams = relaying.streams.lock().unwrap();
                streams.push(client.try_clone().unwrap());
                streams.push(upstream.try_clone().unwrap());
                pipe(client.try_clone().unwrap(), upstream.try_clone().unwrap());
                pipe(upstream, client);
            }
        });
        Relay { addr, state }
    }

    fn cut(&self) {
        self.state.cut.store(true, Ordering::SeqCst);
        for stream in self.state.streams.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn mend(&self) {
        self.state.cut.store(false, Ordering::SeqCst);
    }
}

/// Copies what comes on `from` to `to`, on a thread of its own, until
/// either closes.
fn pipe(mut from: TcpStream, mut to: TcpStream) {
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Both);
    });
}
