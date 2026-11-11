//! UDP transports for Viso game sessions, a dedicated server and a relay.
//!
//! `viso-game`'s sessions make packets and take them, transport-agnostic.
//! This crate carries them over UDP:
//!
//! - [`GameServer`] serves a [`ServerSession`](viso_game::ServerSession):
//!   clients [`join`](GameClient::join) with their build and content hashes,
//!   are seated at a free player, and from then on the session's packets go
//!   each way, cut into fragments a datagram each.
//! - [`GameClient`] is a client's end, feeding its
//!   [`ClientSession`](viso_game::ClientSession).
//! - [`Relay`] forwards between the members of a room, for peers that cannot
//!   reach each other: a rollback session's peers or a server's clients
//!   through [`RelayLink`]. `viso-game-relay` runs one.
//!
//! A dedicated server is a program that builds the game headless and serves
//! it: `examples/dedicated.rs` compiles a `.vs` game and serves it at its
//! tick rate.

mod relay;
mod server;
mod wire;

pub use relay::{ROOM_MEMBERS, Relay, RelayLink, RelayStats};
pub use server::{GameClient, GameServer, JoinError, TransportStats};
