//! The client's driver: the signaling socket, the system's call
//! integration and the call's peer connection, run as one loop that wakes
//! on whichever has something, and the status it publishes after each.
//!
//! A call goes so. The caller places it with the system
//! ([`Calls::start_outgoing`]); once the system lets it go
//! ([`CallEvent::Started`]) the other side is rung ([`Signal::Call`]),
//! which reports it to its system to ring ([`Calls::report_incoming`]).
//! Answered there or in the app ([`CallEvent::Answered`]), it says so
//! ([`Signal::Accept`]). Each side sets its media up once its system says
//! the call's sound may start ([`CallEvent::AudioStarted`]); the caller
//! then offers, the other side answers, and the candidates of each go to
//! the other until the call connects, when the system is told
//! ([`Calls::connected`]). Hanging up anywhere, the system's screen
//! included, ends it on both sides.

use std::future::{pending, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use viso_call::{
    CallEvent, CallEvents, CallId, Calls, EndReason, Handle, IncomingCall, OutgoingCall, Reply,
    ServiceResult,
};
use viso_example_call_protocol::{
    IceServer, Notice, Reason, Request, Signal, check_name, decode, encode,
};
use viso_net::{Connecting, Message, WebSocket};
use viso_rtc::{Event, State};

use crate::client::{Capture, Options, Shared};
use crate::media::{Media, route};
use crate::status::{self, Link, Phase, Status};

/// How long a call rings before it is given up on.
const RING: Duration = Duration::from_secs(45);
/// How long an answered call may take to connect.
const CONNECT: Duration = Duration::from_secs(30);
/// How long the socket may take to open, and how often it is pinged.
const OPEN: Duration = Duration::from_secs(10);
const KEEPALIVE: Duration = Duration::from_secs(15);
/// How long a lost connection waits before it is opened again, the
/// first time and at most.
const RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(16);
/// How often a call's stats and clock are read.
const TICK: Duration = Duration::from_secs(1);

/// What the views ask of the driver.
pub(crate) enum Command {
    SignIn { name: String, server: String },
    SignOut,
    Dial { to: String, video: bool },
    Answer,
    Decline,
    HangUp,
    Mute(bool),
    Camera(bool),
    Speaker(bool),
    Resumed,
}

/// Runs the driver for `shared` on a thread of its own; on the web, on the
/// page.
pub(crate) fn spawn(shared: Arc<Shared>, options: Options) {
    let driver = Driver::new(shared, options);
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::Builder::new()
        .name("call-driver".into())
        .spawn(move || viso_net::block_on(driver.run()))
        .expect("the call's driver starts");
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(driver.run());
}

/// Who signed in, where, and what the server said.
struct Account {
    name: String,
    server: String,
    /// Whether the server took the name once: a connection lost after
    /// that is opened again.
    welcomed: bool,
    ice: Vec<IceServer>,
    retry: Duration,
}

/// Where the signaling connection is.
enum Socket {
    Closed,
    Opening(Connecting),
    Open(WebSocket),
    /// Lost: opened again at this instant.
    Waiting(Instant),
}

/// A request to the system, its answer awaited.
enum Asked {
    Report(CallId),
    Start(CallId),
    Answer(CallId),
    HangUp(CallId),
    Other,
}

/// The call, from the moment it is placed or rings until it ends.
struct Call {
    id: CallId,
    with: String,
    incoming: bool,
    video: bool,
    phase: Phase,
    /// Whether the system let it go ahead: started, or answered.
    going: bool,
    /// Whether the callee answered.
    accepted: bool,
    /// Whether the other side's pictures are wanted: it said so.
    pictures_wanted: bool,
    media: Option<Media>,
    /// Whether the peer connection closed and has no more events.
    closed: bool,
    /// The caller's first offer was made.
    offered: bool,
    /// The other side's description was taken: its candidates may be.
    described: bool,
    /// An offer come before the media, for them.
    offer: Option<String>,
    /// The other side's candidates come before its description.
    candidates: Vec<String>,
    /// Since when it connected.
    since: Option<Instant>,
    /// When it is given up on: unanswered, or not connected.
    deadline: Option<Instant>,
    muted: bool,
    held: bool,
}

impl Call {
    fn new(id: CallId, with: String, incoming: bool, video: bool) -> Call {
        Call {
            id,
            with,
            incoming,
            video,
            phase: if incoming {
                Phase::Ringing
            } else {
                Phase::Calling
            },
            going: false,
            accepted: false,
            pictures_wanted: video,
            media: None,
            closed: false,
            offered: false,
            described: false,
            offer: None,
            candidates: Vec::new(),
            since: None,
            deadline: Some(Instant::now() + RING),
            muted: false,
            held: false,
        }
    }

    fn is(&self, from: &str, id: &str) -> bool {
        self.with == from && self.id.as_str() == id
    }

    /// How long it has been under way.
    fn clock(&self) -> String {
        status::clock(
            self.since
                .map_or(0, |since| status::seconds(since.elapsed())),
        )
    }
}

/// What woke the driver.
enum Woke {
    Command(Option<Command>),
    Opened(viso_net::Result<WebSocket>),
    Message(viso_net::Result<Option<Message>>),
    System(CallEvent),
    Peer(Option<Event>),
    Replied(usize, ServiceResult<()>),
    Tick,
}

struct Driver {
    shared: Arc<Shared>,
    calls: Calls,
    events: CallEvents,
    capture: Capture,
    status: Status,
    account: Option<Account>,
    socket: Socket,
    outbox: Vec<Request>,
    call: Option<Call>,
    /// Whether the system has the call's sound going: from
    /// `AudioStarted` to `AudioStopped`.
    sound: bool,
    replies: Vec<(Asked, Reply<()>)>,
    next_tick: Instant,
}

impl Driver {
    fn new(shared: Arc<Shared>, options: Options) -> Driver {
        let events = options.calls.events();
        Driver {
            shared,
            calls: options.calls,
            events,
            capture: options.capture,
            status: Status {
                synthetic: options.capture == Capture::Synthetic,
                ..Status::default()
            },
            account: None,
            socket: Socket::Closed,
            outbox: Vec::new(),
            call: None,
            sound: false,
            replies: Vec::new(),
            next_tick: Instant::now(),
        }
    }

    async fn run(mut self) {
        loop {
            self.flush().await;
            self.shared.publish(&mut self.status);
            match self.wait().await {
                Woke::Command(Some(command)) => self.command(command).await,
                Woke::Command(None) => break,
                Woke::Opened(opened) => self.opened(opened),
                Woke::Message(message) => self.message(message).await,
                Woke::System(event) => self.system(event).await,
                Woke::Peer(event) => self.peer(event).await,
                Woke::Replied(at, result) => {
                    let (asked, _) = self.replies.swap_remove(at);
                    self.replied(asked, result);
                }
                Woke::Tick => self.tick(),
            }
        }
        self.sign_out().await;
        self.shared.publish(&mut self.status);
    }

    /// The next thing to act on.
    async fn wait(&mut self) -> Woke {
        let wake = self.next_wake();
        let Driver {
            shared,
            events,
            socket,
            call,
            replies,
            ..
        } = self;
        let mut command = pin!(shared.commands.next());
        let mut system = pin!(events.next());
        let mut signaling = pin!(async {
            match socket {
                Socket::Opening(connecting) => Woke::Opened(connecting.await),
                Socket::Open(socket) => Woke::Message(socket.receive().await),
                Socket::Closed | Socket::Waiting(_) => pending().await,
            }
        });
        let mut peer = pin!(async {
            match call
                .as_ref()
                .filter(|c| !c.closed)
                .and_then(|c| c.media.as_ref())
            {
                Some(media) => Woke::Peer(media.peer.next_event().await),
                None => pending().await,
            }
        });
        let mut tick = pin!(async {
            match wake {
                Some(at) => viso_net::sleep(at.saturating_duration_since(Instant::now())).await,
                None => pending().await,
            }
        });
        poll_fn(|cx| {
            if let Poll::Ready(command) = command.as_mut().poll(cx) {
                return Poll::Ready(Woke::Command(command));
            }
            if let Poll::Ready(event) = system.as_mut().poll(cx) {
                return Poll::Ready(Woke::System(event));
            }
            if let Poll::Ready(woke) = signaling.as_mut().poll(cx) {
                return Poll::Ready(woke);
            }
            if let Poll::Ready(woke) = peer.as_mut().poll(cx) {
                return Poll::Ready(woke);
            }
            for (at, (_, reply)) in replies.iter_mut().enumerate() {
                if let Poll::Ready(result) = Pin::new(reply).poll(cx) {
                    return Poll::Ready(Woke::Replied(at, result));
                }
            }
            if tick.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Woke::Tick);
            }
            Poll::Pending
        })
        .await
    }

    /// When the driver next has something to do of its own: the call's
    /// next tick, its deadline, the connection's next try.
    fn next_wake(&self) -> Option<Instant> {
        let retry = match self.socket {
            Socket::Waiting(at) => Some(at),
            _ => None,
        };
        let call = self.call.as_ref().map(|call| match call.deadline {
            Some(deadline) => deadline.min(self.next_tick),
            None => self.next_tick,
        });
        [retry, call].into_iter().flatten().min()
    }

    /// Sends what was queued for the server, once the socket is open.
    async fn flush(&mut self) {
        let Socket::Open(socket) = &self.socket else {
            return;
        };
        for request in self.outbox.drain(..) {
            if socket.send(encode(&request)).await.is_err() {
                // The socket's end comes as its next message.
                break;
            }
        }
        self.outbox.clear();
    }

    /// Queues `signal` for the client named `to`.
    fn send(&mut self, to: &str, signal: Signal) {
        self.outbox.push(Request::Send {
            to: to.to_owned(),
            signal,
        });
    }

    // What the views ask.

    async fn command(&mut self, command: Command) {
        match command {
            Command::SignIn { name, server } => self.sign_in(&name, &server),
            Command::SignOut => self.sign_out().await,
            Command::Dial { to, video } => self.dial(to, video),
            Command::Answer => {
                if let Some(call) = self.call.as_ref().filter(|c| c.phase == Phase::Ringing) {
                    let id = call.id.clone();
                    let reply = self.calls.answer(&id);
                    self.replies.push((Asked::Answer(id), reply));
                }
            }
            Command::Decline | Command::HangUp => {
                if let Some(call) = &self.call {
                    let id = call.id.clone();
                    let reply = self.calls.hang_up(&id);
                    self.replies.push((Asked::HangUp(id), reply));
                }
            }
            Command::Mute(muted) => {
                if let Some(call) = &self.call {
                    let reply = self.calls.set_muted(&call.id, muted);
                    self.replies.push((Asked::Other, reply));
                }
            }
            Command::Camera(on) => {
                if let Some(call) = &self.call
                    && call.video
                {
                    if let Some(media) = &call.media {
                        media.set_camera(on);
                    }
                    self.status.camera = on;
                }
            }
            Command::Speaker(on) => {
                if self.call.is_some() {
                    route::use_speaker(on);
                    self.status.speaker = route::on_speaker();
                    self.screen_off_at_ear();
                }
            }
            Command::Resumed => self.resumed(),
        }
    }

    fn sign_in(&mut self, name: &str, server: &str) {
        if self.account.is_some() {
            return;
        }
        let name = match check_name(name) {
            Ok(name) => name,
            Err(why) => {
                self.status.tell(why);
                return;
            }
        };
        let server = server_url(server);
        self.status.link = Link::Connecting;
        self.status.me = name.clone();
        self.status.server = server.clone();
        self.account = Some(Account {
            name,
            server,
            welcomed: false,
            ice: Vec::new(),
            retry: RETRY,
        });
        self.open();
    }

    /// Opens the socket to the server signed in to.
    fn open(&mut self) {
        let Some(account) = &self.account else {
            return;
        };
        let connecting = viso_net::Client::new()
            .websocket(&account.server)
            .timeout(OPEN)
            .keepalive(KEEPALIVE)
            .connect();
        self.socket = Socket::Opening(connecting);
    }

    async fn sign_out(&mut self) {
        if let Some(call) = self.call.take() {
            self.calls.end(&call.id, EndReason::Failed);
            self.send(
                &call.with,
                Signal::Hangup {
                    id: call.id.to_string(),
                    reason: Reason::Ended,
                },
            );
            self.flush().await;
        }
        self.account = None;
        self.socket = Socket::Closed;
        self.outbox.clear();
        self.calls.screen_off_at_ear(false);
        self.status = Status {
            version: self.status.version,
            synthetic: self.status.synthetic,
            notice: std::mem::take(&mut self.status.notice),
            notices: self.status.notices,
            ..Status::default()
        };
    }

    fn dial(&mut self, to: String, video: bool) {
        if self.status.link != Link::Online || self.call.is_some() || to == self.status.me {
            return;
        }
        let video = video && cfg!(feature = "video");
        let id = CallId::new();
        let placed = OutgoingCall::new(id.clone(), Handle::generic(to.clone()))
            .name(to.clone())
            .video(video);
        let reply = self.calls.start_outgoing(placed);
        self.replies.push((Asked::Start(id.clone()), reply));
        self.status.phase = Phase::Calling;
        self.status.peer = to.clone();
        self.status.incoming = false;
        self.status.video = video;
        self.status.camera = video;
        self.status.muted = false;
        self.call = Some(Call::new(id, to, false, video));
    }

    // The signaling.

    fn opened(&mut self, opened: viso_net::Result<WebSocket>) {
        match opened {
            Ok(socket) => {
                self.socket = Socket::Open(socket);
                if let Some(account) = &self.account {
                    self.outbox.push(Request::Hello {
                        name: account.name.clone(),
                    });
                }
            }
            Err(error) => {
                let server = self.status.server.clone();
                self.lost(format!("Can't reach {server}: {error}"));
            }
        }
    }

    /// The connection is lost, or could not be made: a first sign-in
    /// fails, a later one is tried again in a while. A call not under way
    /// yet cannot go on without it; one under way goes on peer to peer.
    fn lost(&mut self, why: String) {
        self.outbox.clear();
        let Some(account) = &mut self.account else {
            self.socket = Socket::Closed;
            return;
        };
        if !account.welcomed {
            self.account = None;
            self.socket = Socket::Closed;
            self.status.link = Link::SignedOut;
            self.status.tell(why);
            return;
        }
        self.socket = Socket::Waiting(Instant::now() + account.retry);
        account.retry = (account.retry * 2).min(MAX_RETRY);
        self.status.link = Link::Offline;
        self.status.people.clear();
        self.status.tell(format!("{why}: reconnecting"));
        if self.call.as_ref().is_some_and(|c| c.phase != Phase::Live) {
            self.end_call(EndReason::Failed, "The connection to the server was lost");
        }
    }

    /// The app is in the foreground again: a connection lost while it was
    /// away is opened again now, not once its wait is over. Android cuts
    /// the network of an app in the background with no call under way and
    /// closes its sockets, so the tries made meanwhile failed and the wait
    /// grew; a try still under way began while the network was cut, and is
    /// made anew.
    fn resumed(&mut self) {
        let Some(account) = &mut self.account else {
            return;
        };
        if account.welcomed && matches!(self.socket, Socket::Waiting(_) | Socket::Opening(_)) {
            account.retry = RETRY;
            self.open();
        }
    }

    async fn message(&mut self, message: viso_net::Result<Option<Message>>) {
        match message {
            Ok(Some(Message::Text(text))) => {
                if let Ok(notice) = decode::<Notice>(&text) {
                    self.notice(notice).await;
                }
            }
            Ok(Some(Message::Binary(_))) => {}
            Ok(None) => self.lost("The server closed the connection".into()),
            Err(error) => self.lost(format!("The connection to the server was lost: {error}")),
        }
    }

    async fn notice(&mut self, notice: Notice) {
        match notice {
            Notice::Welcome { name, ice_servers } => {
                if let Some(account) = &mut self.account {
                    account.welcomed = true;
                    account.retry = RETRY;
                    account.ice = ice_servers;
                }
                self.status.link = Link::Online;
                self.status.me = name;
            }
            Notice::Refused { reason } => {
                let welcomed = self.account.as_ref().is_some_and(|a| a.welcomed);
                if welcomed {
                    // The server still holds the name of the connection
                    // lost: it is let go of in a while.
                    self.lost(reason);
                } else {
                    self.account = None;
                    self.socket = Socket::Closed;
                    self.status.link = Link::SignedOut;
                    self.status.tell(reason);
                }
            }
            Notice::Presence { online } => {
                let me = &self.status.me;
                self.status.people = online.into_iter().filter(|name| name != me).collect();
                let gone = self.call.as_ref().is_some_and(|call| {
                    call.phase != Phase::Live && !self.status.people.contains(&call.with)
                });
                if gone {
                    let with = self.status.peer.clone();
                    self.end_call(EndReason::Failed, format!("{with} went offline"));
                }
            }
            Notice::Signal { from, signal } => self.signal(from, signal).await,
            Notice::Unreachable { to } => {
                if self.call.as_ref().is_some_and(|c| c.with == to) {
                    self.end_call(EndReason::Failed, format!("{to} is offline"));
                }
            }
        }
    }

    /// What the other side of a call sent.
    async fn signal(&mut self, from: String, signal: Signal) {
        if let Signal::Call { id, video } = signal {
            self.ring(from, id, video);
            return;
        }
        let Some(call) = self.call.as_mut().filter(|c| c.is(&from, signal.id())) else {
            return;
        };
        match signal {
            Signal::Accept { video, .. } if !call.incoming && call.phase == Phase::Calling => {
                call.accepted = true;
                call.phase = Phase::Connecting;
                call.deadline = Some(Instant::now() + CONNECT);
                if !video && call.video {
                    // The other side shows no pictures: none go.
                    call.pictures_wanted = false;
                    call.video = false;
                    if let Some(media) = &mut call.media {
                        media.drop_camera();
                    }
                    self.status.video = false;
                    self.status.camera = false;
                }
                self.status.phase = Phase::Connecting;
                self.negotiate().await;
            }
            Signal::Offer { sdp, .. } if call.incoming => {
                call.offer = Some(sdp);
                self.negotiate().await;
            }
            Signal::Answer { sdp, .. } if !call.incoming => {
                let taken = match &call.media {
                    Some(media) => media.peer.accept_answer(&sdp).await,
                    None => return,
                };
                match taken {
                    Ok(()) => self.described(),
                    Err(error) => self.fail(format!("The answer could not be taken: {error}")),
                }
            }
            Signal::Candidate { candidate, .. } => match (&call.media, call.described) {
                (Some(media), true) => {
                    let _ = media.peer.add_candidate(&candidate);
                }
                _ => call.candidates.push(candidate),
            },
            Signal::Hangup { reason, .. } => self.hung_up_there(reason),
            _ => {}
        }
    }

    /// A call coming in from `from`: rung, or turned away where one is
    /// under way already.
    fn ring(&mut self, from: String, id: String, video: bool) {
        if self.call.is_some() {
            self.send(
                &from,
                Signal::Hangup {
                    id,
                    reason: Reason::Busy,
                },
            );
            return;
        }
        let Some(call_id) = CallId::parse(&id) else {
            return;
        };
        let video = video && cfg!(feature = "video");
        let incoming = IncomingCall::new(call_id.clone(), Handle::generic(from.clone()))
            .name(from.clone())
            .video(video);
        let reply = self.calls.report_incoming(incoming);
        self.replies.push((Asked::Report(call_id.clone()), reply));
        self.status.phase = Phase::Ringing;
        self.status.peer = from.clone();
        self.status.incoming = true;
        self.status.video = video;
        self.status.camera = video;
        self.status.muted = false;
        self.call = Some(Call::new(call_id, from, true, video));
    }

    /// The other side hung up for `reason`.
    fn hung_up_there(&mut self, reason: Reason) {
        let Some(call) = &self.call else {
            return;
        };
        let with = call.with.clone();
        let (end, notice) = match reason {
            Reason::Declined => (EndReason::RemoteEnded, format!("{with} declined")),
            Reason::Busy => (EndReason::RemoteEnded, format!("{with} is in another call")),
            Reason::Missed if call.incoming => {
                (EndReason::Unanswered, format!("Missed call from {with}"))
            }
            Reason::Missed => (EndReason::Unanswered, format!("{with} didn't answer")),
            Reason::Ended if call.phase == Phase::Ringing => {
                (EndReason::Unanswered, format!("Missed call from {with}"))
            }
            Reason::Ended => (
                EndReason::RemoteEnded,
                format!("Call ended · {}", call.clock()),
            ),
            Reason::Failed => (EndReason::Failed, "The call failed".to_owned()),
        };
        self.end_call(end, notice);
    }

    // The system's call integration.

    async fn system(&mut self, event: CallEvent) {
        match event {
            CallEvent::Started(id) => {
                let Some(call) = self.call.as_mut().filter(|c| c.id == id) else {
                    return;
                };
                call.going = true;
                let (with, video) = (call.with.clone(), call.video);
                self.send(
                    &with,
                    Signal::Call {
                        id: id.to_string(),
                        video,
                    },
                );
                let _ = self.calls.connecting(&id);
                self.start_media().await;
            }
            CallEvent::Answered(id) => {
                let Some(call) = self.call.as_mut().filter(|c| c.id == id) else {
                    return;
                };
                call.going = true;
                call.accepted = true;
                call.phase = Phase::Connecting;
                call.deadline = Some(Instant::now() + CONNECT);
                let (with, video) = (call.with.clone(), call.video);
                self.status.phase = Phase::Connecting;
                self.send(
                    &with,
                    Signal::Accept {
                        id: id.to_string(),
                        video,
                    },
                );
                self.start_media().await;
            }
            CallEvent::AudioStarted => {
                self.sound = true;
                if let Some(call) = &self.call
                    && let Some(media) = &call.media
                {
                    media.set_held(call.held, call.muted);
                }
                self.start_media().await;
            }
            CallEvent::AudioStopped => {
                self.sound = false;
                if let Some(media) = self.call.as_ref().and_then(|c| c.media.as_ref()) {
                    media.set_muted(true);
                }
            }
            CallEvent::Ended(id) => {
                if let Some(call) = self.call.as_ref().filter(|c| c.id == id) {
                    let notice = match call.phase {
                        Phase::Live => format!("Call ended · {}", call.clock()),
                        _ => "Call cancelled".to_owned(),
                    };
                    self.hung_up_here(Reason::Ended, notice);
                }
            }
            CallEvent::Declined(id) => {
                if self.call.as_ref().is_some_and(|c| c.id == id) {
                    self.hung_up_here(Reason::Declined, "Call declined".into());
                }
            }
            CallEvent::Missed(id) => {
                if let Some(call) = self.call.as_ref().filter(|c| c.id == id) {
                    let notice = format!("Missed call from {}", call.with);
                    self.hung_up_here(Reason::Missed, notice);
                }
            }
            CallEvent::Muted(id, muted) => {
                if let Some(call) = self.call.as_mut().filter(|c| c.id == id) {
                    call.muted = muted;
                    if let Some(media) = &call.media {
                        media.set_held(call.held, muted);
                    }
                    self.status.muted = muted;
                }
            }
            CallEvent::Held(id, held) => {
                if let Some(call) = self.call.as_mut().filter(|c| c.id == id) {
                    call.held = held;
                    if let Some(media) = &call.media {
                        media.set_held(held, call.muted);
                    }
                }
            }
            CallEvent::Dial { handle, video } => self.dial(handle.value, video),
            // No push server: calls come over the socket alone.
            CallEvent::Pushed { .. } | CallEvent::PushToken(_) | CallEvent::Digits(..) => {}
        }
    }

    /// What the system answered to a request of the driver's: a call it
    /// would not ring or place is over, and one it would not hang up is
    /// ended here all the same.
    fn replied(&mut self, asked: Asked, result: ServiceResult<()>) {
        let Err(error) = result else {
            return;
        };
        let ours = |id: &CallId| self.call.as_ref().is_some_and(|c| c.id == *id);
        match asked {
            Asked::Report(id) if ours(&id) => {
                let with = self.status.peer.clone();
                if let Some(call) = self.call.take() {
                    self.send(
                        &call.with,
                        Signal::Hangup {
                            id: call.id.to_string(),
                            reason: Reason::Busy,
                        },
                    );
                }
                self.status.end_call();
                self.status
                    .tell(format!("A call from {with} could not ring: {error}"));
            }
            Asked::Start(id) if ours(&id) => {
                self.hung_up_here(
                    Reason::Ended,
                    format!("The call could not be placed: {error}"),
                );
            }
            Asked::Answer(id) if ours(&id) => {
                self.status
                    .tell(format!("The call could not be answered: {error}"));
            }
            Asked::HangUp(id) if ours(&id) => {
                self.calls.end(&id, EndReason::Failed);
                self.hung_up_here(Reason::Ended, "Call ended".into());
            }
            _ => {}
        }
    }

    // The call's media.

    /// Sets the call's media up once the system let it go and its sound
    /// may start; then negotiates.
    async fn start_media(&mut self) {
        let Some(call) = &mut self.call else {
            return;
        };
        if call.media.is_some() || !call.going || !self.sound {
            return;
        }
        let ice = self
            .account
            .as_ref()
            .map(|a| a.ice.clone())
            .unwrap_or_default();
        match Media::start(&ice, call.video, self.capture) {
            Ok(media) => {
                media.set_held(call.held, call.muted);
                call.media = Some(media);
            }
            Err(error) => {
                self.fail(format!("The call's media could not start: {error}"));
                return;
            }
        }
        // A video call plays on the loudspeaker, a voice call at the ear.
        let video = call.video;
        if route::choice() {
            route::use_speaker(video);
        }
        self.status.routes = route::choice();
        self.status.speaker = route::on_speaker();
        self.negotiate().await;
    }

    /// The caller offers once the callee answered and its media are up;
    /// the callee answers an offer once its are.
    async fn negotiate(&mut self) {
        let Some(call) = &mut self.call else {
            return;
        };
        let Some(media) = &call.media else {
            return;
        };
        if !call.incoming {
            if !call.accepted || call.offered {
                return;
            }
            call.offered = true;
            match media.peer.create_offer().await {
                Ok(sdp) => {
                    let (with, id) = (call.with.clone(), call.id.to_string());
                    self.send(&with, Signal::Offer { id, sdp });
                }
                Err(error) => self.fail(format!("The call could not be offered: {error}")),
            }
        } else if let Some(offer) = call.offer.take() {
            match media.peer.accept_offer(&offer).await {
                Ok(sdp) => {
                    let (with, id) = (call.with.clone(), call.id.to_string());
                    self.send(&with, Signal::Answer { id, sdp });
                    self.described();
                }
                Err(error) => self.fail(format!("The offer could not be taken: {error}")),
            }
        }
    }

    /// The other side's description was taken: the candidates it sent
    /// before are now.
    fn described(&mut self) {
        let Some(call) = &mut self.call else {
            return;
        };
        call.described = true;
        if let Some(media) = &call.media {
            for candidate in call.candidates.drain(..) {
                let _ = media.peer.add_candidate(&candidate);
            }
        }
    }

    async fn peer(&mut self, event: Option<Event>) {
        let Some(call) = &mut self.call else {
            return;
        };
        let Some(event) = event else {
            call.closed = true;
            return;
        };
        match event {
            Event::Candidate(candidate) => {
                let (with, id) = (call.with.clone(), call.id.to_string());
                self.send(&with, Signal::Candidate { id, candidate });
            }
            Event::State(State::Connected) => {
                if call.phase != Phase::Live {
                    call.phase = Phase::Live;
                    call.since = Some(Instant::now());
                    call.deadline = None;
                    let _ = self.calls.connected(&call.id);
                    self.status.phase = Phase::Live;
                    self.next_tick = Instant::now();
                    self.screen_off_at_ear();
                }
            }
            Event::State(State::Disconnected) => self.status.quality = status::Quality::Bad,
            Event::State(State::Failed) => self.fail("The call's connection was lost".into()),
            Event::State(State::Closed) => {
                let notice = format!("Call ended · {}", call.clock());
                self.end_call(EndReason::RemoteEnded, notice);
            }
            Event::Audio(audio) => {
                if let Some(media) = &mut call.media {
                    media.hear(audio);
                    media.set_held(call.held, call.muted);
                }
            }
            Event::Video(video) => {
                if let Some(media) = &mut call.media
                    && call.pictures_wanted
                {
                    self.status.remote_video = media.see(video);
                }
            }
            Event::Quality(quality) => self.status.quality = quality.into(),
            // The caller offers anew: what the call carries changed, or
            // its path is looked for again.
            Event::NegotiationNeeded if !call.incoming && call.accepted && call.offered => {
                call.offered = false;
                self.negotiate().await;
            }
            _ => {}
        }
    }

    /// A second gone by, or a deadline: the call's clock and stats, the
    /// call given up on, the connection tried again.
    fn tick(&mut self) {
        let now = Instant::now();
        if let Socket::Waiting(at) = self.socket
            && now >= at
        {
            self.open();
        }
        let Some(call) = &mut self.call else {
            return;
        };
        if now >= self.next_tick {
            self.next_tick = now + TICK;
        }
        if call.deadline.is_some_and(|deadline| now >= deadline) {
            let with = call.with.clone();
            match call.phase {
                Phase::Calling => {
                    self.calls.end(&call.id, EndReason::Unanswered);
                    self.hung_up_here(Reason::Missed, format!("{with} didn't answer"));
                }
                Phase::Ringing => {
                    self.calls.end(&call.id, EndReason::Unanswered);
                    self.hung_up_here(Reason::Missed, format!("Missed call from {with}"));
                }
                _ => self.fail("The call could not connect".into()),
            }
            return;
        }
        if let (Some(since), Some(media)) = (call.since, &call.media) {
            let stats = media.peer.stats();
            self.status.seconds = status::seconds(since.elapsed());
            self.status.detail = status::detail(&stats);
            self.status.sent_kbps = i64::try_from(stats.send_bitrate / 1000).unwrap_or(0);
            self.status.received_kbps = i64::try_from(stats.receive_bitrate / 1000).unwrap_or(0);
            if media.peer.state() == State::Connected {
                self.status.quality = stats.quality.into();
            }
            self.status.remote_video = self.status.remote_video && media.seeing();
            self.status.speaker = route::on_speaker();
        }
    }

    // Ending.

    /// Ends the call as this side's user did, or this side gave up on it:
    /// the other side is told why.
    fn hung_up_here(&mut self, reason: Reason, notice: String) {
        if let Some(call) = self.call.take() {
            self.send(
                &call.with,
                Signal::Hangup {
                    id: call.id.to_string(),
                    reason,
                },
            );
        }
        self.ended(notice);
    }

    /// Ends the call as the other side or the network ended it: the
    /// system is told why.
    fn end_call(&mut self, reason: EndReason, notice: impl Into<String>) {
        if let Some(call) = self.call.take() {
            self.calls.end(&call.id, reason);
        }
        self.ended(notice.into());
    }

    /// The call could not go on: both sides end it.
    fn fail(&mut self, why: String) {
        if let Some(call) = &self.call {
            let (with, id) = (call.with.clone(), call.id.to_string());
            self.send(
                &with,
                Signal::Hangup {
                    id,
                    reason: Reason::Failed,
                },
            );
        }
        self.end_call(EndReason::Failed, why);
    }

    fn ended(&mut self, notice: String) {
        self.calls.screen_off_at_ear(false);
        self.status.end_call();
        self.status.tell(notice);
    }

    /// Has a phone's screen go dark at the ear for a voice call on the
    /// earpiece.
    fn screen_off_at_ear(&self) {
        let at_ear = self
            .call
            .as_ref()
            .is_some_and(|c| c.phase == Phase::Live && !c.video && !self.status.speaker);
        self.calls.screen_off_at_ear(at_ear);
    }
}

/// `server` as a WebSocket URL: `ws://` where it names no scheme.
fn server_url(server: &str) -> String {
    let server = server.trim();
    if server.contains("://") {
        server.to_owned()
    } else {
        format!("ws://{server}")
    }
}

#[cfg(test)]
mod tests {
    use super::server_url;

    #[test]
    fn a_server_without_a_scheme_is_ws() {
        assert_eq!(server_url(" 10.0.2.2:8790 "), "ws://10.0.2.2:8790");
        assert_eq!(
            server_url("wss://call.example.com"),
            "wss://call.example.com"
        );
    }
}
