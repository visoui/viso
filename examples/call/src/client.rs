//! The client the views drive: what they ask goes to its driver as a
//! command, and what the driver makes of it comes back as a [`Status`]
//! the views wait on.
//!
//! The driver runs on a thread of its own (on the web, on the page), so a
//! call rings and its signaling goes on whatever the UI is doing: drawing
//! nothing behind a lock screen, say.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use viso_call::Calls;

use crate::driver::{self, Command};
use crate::status::Status;

/// What a call's sound and pictures are made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Capture {
    /// The device's microphone and the camera a `CameraView` shows.
    #[default]
    Devices,
    /// A tone and a moving test pattern the app makes: for two clients
    /// on one machine, a simulator without a camera, or a test.
    Synthetic,
}

/// How a client is set up.
pub struct Options {
    /// The system's call integration, or a mock of it.
    pub calls: Calls,
    pub capture: Capture,
}

/// A client: signed in or not, in a call or not. Dropping it signs out
/// and stops its driver.
pub struct Client {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("status", &self.status())
            .finish()
    }
}

impl Client {
    /// A client set up as `options` say, signed out, its driver started.
    pub fn new(options: Options) -> Client {
        let shared = Arc::new(Shared {
            commands: Queue::default(),
            published: Mutex::new(Published {
                status: Status {
                    synthetic: options.capture == Capture::Synthetic,
                    ..Status::default()
                },
                waiting: Vec::new(),
            }),
        });
        driver::spawn(shared.clone(), options);
        Client { shared }
    }

    /// The status now.
    pub fn status(&self) -> Status {
        self.shared.published().status.clone()
    }

    /// The status once its version is other than `seen`: at once where
    /// it is already.
    pub async fn changed(&self, seen: i64) -> Status {
        poll_fn(|cx| self.shared.poll_changed(seen, cx)).await
    }

    /// Signs in as `name` on the server at `server`, a `ws://` or `wss://`
    /// URL (`ws://` where it names no scheme).
    pub fn sign_in(&self, name: impl Into<String>, server: impl Into<String>) {
        self.ask(Command::SignIn {
            name: name.into(),
            server: server.into(),
        });
    }

    /// Signs out, hanging up a call under way.
    pub fn sign_out(&self) {
        self.ask(Command::SignOut);
    }

    /// Calls `name`, with pictures where `video`.
    pub fn dial(&self, name: impl Into<String>, video: bool) {
        self.ask(Command::Dial {
            to: name.into(),
            video,
        });
    }

    /// Answers the call ringing.
    pub fn answer(&self) {
        self.ask(Command::Answer);
    }

    /// Declines the call ringing.
    pub fn decline(&self) {
        self.ask(Command::Decline);
    }

    /// Hangs up the call, or gives up calling.
    pub fn hang_up(&self) {
        self.ask(Command::HangUp);
    }

    pub fn set_muted(&self, muted: bool) {
        self.ask(Command::Mute(muted));
    }

    /// Sends the camera's pictures, or stops sending them.
    pub fn set_camera(&self, on: bool) {
        self.ask(Command::Camera(on));
    }

    /// Plays the call on the loudspeaker, or on the earpiece (a headset
    /// where one is connected).
    pub fn set_speaker(&self, on: bool) {
        self.ask(Command::Speaker(on));
    }

    /// Tells the client the app came back to the foreground: a connection
    /// to the server lost meanwhile is opened again at once.
    pub fn resumed(&self) {
        self.ask(Command::Resumed);
    }

    fn ask(&self, command: Command) {
        self.shared.commands.push(command);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.commands.close();
    }
}

/// What a client and its driver share.
pub(crate) struct Shared {
    pub(crate) commands: Queue<Command>,
    published: Mutex<Published>,
}

struct Published {
    status: Status,
    /// The views waiting for the next status.
    waiting: Vec<Waker>,
}

impl Shared {
    fn published(&self) -> MutexGuard<'_, Published> {
        self.published.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shows `status` where it changed, under the next version, which it
    /// takes.
    pub(crate) fn publish(&self, status: &mut Status) {
        let waiting = {
            let mut published = self.published();
            status.version = published.status.version;
            if *status == published.status {
                return;
            }
            status.version += 1;
            published.status = status.clone();
            std::mem::take(&mut published.waiting)
        };
        for waker in waiting {
            waker.wake();
        }
    }

    fn poll_changed(&self, seen: i64, cx: &mut Context<'_>) -> Poll<Status> {
        let mut published = self.published();
        if published.status.version != seen {
            return Poll::Ready(published.status.clone());
        }
        if !published.waiting.iter().any(|w| w.will_wake(cx.waker())) {
            published.waiting.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

/// Items for one taker, in order, until it is closed.
pub(crate) struct Queue<T> {
    inner: Mutex<Items<T>>,
}

struct Items<T> {
    items: VecDeque<T>,
    waker: Option<Waker>,
    closed: bool,
}

impl<T> Default for Queue<T> {
    fn default() -> Queue<T> {
        Queue {
            inner: Mutex::new(Items {
                items: VecDeque::new(),
                waker: None,
                closed: false,
            }),
        }
    }
}

impl<T> Queue<T> {
    fn lock(&self) -> MutexGuard<'_, Items<T>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, item: T) {
        let waker = {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            inner.items.push_back(item);
            inner.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn close(&self) {
        let waker = {
            let mut inner = self.lock();
            inner.closed = true;
            inner.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// The next item; `None` once it closed and every item was taken.
    pub(crate) async fn next(&self) -> Option<T> {
        poll_fn(|cx| {
            let mut inner = self.lock();
            if let Some(item) = inner.items.pop_front() {
                return Poll::Ready(Some(item));
            }
            if inner.closed {
                return Poll::Ready(None);
            }
            inner.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}
