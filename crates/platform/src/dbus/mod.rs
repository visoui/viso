//! A D-Bus client of Viso's own: the wire format, messages, and a blocking
//! connection with a reader thread that serves objects and hands out
//! signals. What the desktop backends speak to the portal, the panel's
//! tray and docks, and what the services crate opens URLs through.
//!
//! It covers what those need — Unix-socket buses with the `EXTERNAL`
//! handshake, little-endian messages, method calls and replies, signals
//! with client-side matching, objects with read-only properties and
//! introspection — and no file descriptor passing.

mod connection;
mod message;
mod wire;

pub use connection::{Connection, Error, Fault, Match, Object};
pub use message::{Kind, Message};
pub use wire::{Malformed, Value};
