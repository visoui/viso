//! Server-authoritative netcode on the Simulation tier: the server runs the
//! game on the inputs its clients send, and each client runs it ahead of
//! the server on its own input, predicting the other players by holding
//! their last input, and reconciles with every state the server sends.
//!
//! A [`ServerSession`] wraps the authoritative [`Scheduler`]. Each tick runs
//! on every player's input for that tick, or their last one held when it
//! is late. Every `send_every` ticks it encodes the state at the tick
//! boundary and writes each client a [packet](ServerSession::packet_for):
//! the state as a delta ([`delta`](crate::delta)) against the last state
//! that client acknowledged, the inputs the state was reached on, and how
//! far ahead of the server that client's inputs arrive. It keeps the
//! snapshots of its recent ticks, so a game can look at the world as it
//! was at the tick a client saw ([`rewound`](ServerSession::rewound)).
//!
//! A [`ClientSession`] wraps the client's copy of the same build and level.
//! Each tick it samples the local input, keeps it until the server has it,
//! and runs the tick on it and the other players' last known input. A
//! state from the server is restored and the ticks since replayed on the
//! inputs the client kept, so what the client shows is the server's world
//! carried forward by its own input. It runs ahead of the server so its
//! inputs land before their tick: by the lead the server reports, it runs
//! an extra tick when they arrive late and holds one when they arrive too
//! early.
//!
//! Packets are transport-agnostic and survive loss and reordering: a
//! client's packet repeats every input the server has not acknowledged,
//! and a state names the state it is a delta against.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use viso_behavior::NetModel;
use viso_behavior::codec::malformed;
use viso_ende::{Decode, DecodeError, Decoder, Encode, Encoder, ProtocolTag};

use super::net::{PacketError, SessionError};
use super::storage::Segment;
use super::{GameSnapshot, MAX_PLAYERS, Scheduler, TickInput, delta};

/// A server's packet's tag.
const SERVER_MAGIC: [u8; 4] = *b"GSV1";
/// A client's packet's tag.
const CLIENT_MAGIC: [u8; 4] = *b"GCL1";
/// The most inputs one client packet carries.
const PACKET_INPUTS: usize = 128;
/// How far past the server's tick a client's inputs may reach.
const HORIZON: u64 = 512;
/// The states a client keeps to patch deltas against.
const STATES_KEPT: usize = 32;
/// The most extra ticks a client runs in one advance to catch up.
const CATCH_UP: i64 = 16;

/// How a [`ServerSession`] plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerConfig {
    /// The players, each one client.
    pub players: u32,
    /// Every how many ticks a state is sent.
    pub send_every: u32,
    /// The ticks of snapshots kept for [`rewound`](ServerSession::rewound)
    /// and of states kept to delta against.
    pub history: u32,
}

impl ServerConfig {
    /// `players` players, a state every two ticks, a second of history at
    /// 60 Hz.
    pub fn new(players: u32) -> ServerConfig {
        ServerConfig {
            players,
            send_every: 2,
            history: 60,
        }
    }
}

/// What a server session counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerStats {
    /// Player ticks run on a held input because theirs had not arrived.
    pub late: u64,
    /// States written, one a client a send.
    pub states: u64,
    /// The bytes of those states as deltas, and as they encode whole.
    pub delta_bytes: u64,
    pub state_bytes: u64,
}

/// A client as the server tracks it.
#[derive(Debug, Clone)]
struct Seat {
    /// The tick of the first input kept.
    start: u64,
    inputs: VecDeque<TickInput>,
    /// The last input the server ran on for this player.
    last: TickInput,
    /// The latest state the client acknowledged.
    acked: Option<u64>,
    /// The end of the inputs the client has sent: how far its inputs
    /// reach, whether or not they came in time to run.
    heard: u64,
}

impl Seat {
    /// The first tick whose input is not known.
    fn end(&self) -> u64 {
        self.start + self.inputs.len() as u64
    }
}

/// A state sent, and its blocks once a delta was made against it.
struct Sent {
    tick: u64,
    bytes: Rc<[u8]>,
    /// Its pages and the bytes about them, which deltas line up by.
    segments: Rc<[Segment]>,
}

/// The authoritative side of a server session.
pub struct ServerSession {
    game: Scheduler,
    config: ServerConfig,
    build: u64,
    content: u64,
    seats: Vec<Seat>,
    /// The snapshot at each recent tick boundary, oldest first.
    history: VecDeque<(u64, GameSnapshot)>,
    /// The states sent, by tick, oldest first: what deltas are against.
    sent: VecDeque<Sent>,
    /// The latest state's deltas made this send, by the tick of their base
    /// (`u64::MAX` for none): clients that acknowledged the same state
    /// share one.
    deltas: Vec<(u64, Rc<[u8]>)>,
    /// The inputs the latest state was reached on.
    sent_inputs: Vec<TickInput>,
    stats: ServerStats,
}

impl ServerSession {
    /// The server of `game` from its current tick on.
    ///
    /// # Errors
    ///
    /// A player count out of range, no send interval, or a build that is not
    /// `net = "server"`.
    pub fn new(mut game: Scheduler, config: ServerConfig) -> Result<ServerSession, SessionError> {
        if !(1..=MAX_PLAYERS).contains(&config.players) || config.send_every == 0 {
            return Err(SessionError::Config(format!(
                "a server has 1 to {MAX_PLAYERS} players and sends a state at least every tick, \
                 not {} players every {} ticks",
                config.players, config.send_every
            )));
        }
        let net = game.vm().module().net();
        if net != NetModel::Server {
            return Err(SessionError::Net(net));
        }
        game.set_players(config.players);
        let start = game.clock().tick();
        let seat = Seat {
            start,
            inputs: VecDeque::new(),
            last: TickInput::default(),
            acked: None,
            heard: start,
        };
        let mut session = ServerSession {
            build: game.build(),
            content: game.content(),
            seats: vec![seat; config.players as usize],
            history: VecDeque::new(),
            sent: VecDeque::new(),
            deltas: Vec::new(),
            sent_inputs: vec![TickInput::default(); config.players as usize],
            stats: ServerStats::default(),
            game,
            config,
        };
        session.keep_state();
        Ok(session)
    }

    pub fn game(&self) -> &Scheduler {
        &self.game
    }

    pub fn config(&self) -> ServerConfig {
        self.config
    }

    pub fn stats(&self) -> ServerStats {
        self.stats
    }

    /// The tick it runs next.
    pub fn tick(&self) -> u64 {
        self.game.clock().tick()
    }

    /// Runs `ticks` ticks on the inputs the clients sent.
    pub fn advance(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.run_tick();
        }
    }

    fn run_tick(&mut self) {
        let tick = self.tick();
        let keep = self.config.history as usize;
        if keep > 0 {
            let snapshot = if self.history.len() >= keep {
                let (_, mut s) = self.history.pop_front().expect("a full history");
                self.game.snapshot_into(&mut s);
                s
            } else {
                self.game.snapshot()
            };
            self.history.push_back((tick, snapshot));
        }
        let mut inputs = [TickInput::default(); MAX_PLAYERS as usize];
        for (input, seat) in inputs.iter_mut().zip(&mut self.seats) {
            while seat.start < tick && seat.inputs.pop_front().is_some() {
                seat.start += 1;
            }
            seat.start = seat.start.max(tick);
            *input = match seat.inputs.front() {
                Some(&got) if seat.start == tick => got,
                _ => {
                    self.stats.late += 1;
                    seat.last.held_on()
                }
            };
            seat.last = *input;
        }
        let players = self.seats.len();
        self.game.step_with(&inputs[..players]);
        self.sent_inputs.copy_from_slice(&inputs[..players]);
        if self
            .tick()
            .is_multiple_of(u64::from(self.config.send_every))
        {
            self.keep_state();
        }
    }

    /// Encodes the state at the current boundary as the latest sent.
    fn keep_state(&mut self) {
        let (bytes, segments) = self.game.snapshot().encode_segments();
        self.sent.push_back(Sent {
            tick: self.tick(),
            bytes: bytes.into(),
            segments: segments.into(),
        });
        self.deltas.clear();
        let keep = (self.config.history / self.config.send_every).max(2) as usize;
        while self.sent.len() > keep {
            self.sent.pop_front();
        }
    }

    /// The packet for `player`'s client: the latest state as a delta against
    /// the last it acknowledged, its inputs' acknowledgement and lead.
    ///
    /// # Panics
    ///
    /// If `player` is no player of the game.
    pub fn packet_for(&mut self, player: u32) -> Vec<u8> {
        let seat = &self.seats[player as usize];
        let latest = self.sent.back().expect("a state is always kept");
        let (tick, state, segments) = (latest.tick, latest.bytes.clone(), latest.segments.clone());
        let base = seat
            .acked
            .and_then(|a| self.sent.iter().position(|s| s.tick == a));
        let base_tick = base.map_or(u64::MAX, |b| self.sent[b].tick);
        let delta = match self.deltas.iter().find(|(t, _)| *t == base_tick) {
            Some((_, delta)) => delta.clone(),
            None => {
                let mut enc = Encoder::new();
                match base {
                    Some(b) => {
                        let sent = &self.sent[b];
                        delta::diff_segments(
                            &sent.bytes,
                            &sent.segments,
                            &state,
                            &segments,
                            &mut enc,
                        );
                    }
                    None => delta::diff(&[], &state, &mut enc),
                }
                let delta: Rc<[u8]> = enc.into_bytes().into();
                self.deltas.push((base_tick, delta.clone()));
                delta
            }
        };
        let seat = &self.seats[player as usize];
        let mut enc = Encoder::new();
        ProtocolTag::current().encode(&mut enc);
        enc.write_raw(&SERVER_MAGIC);
        enc.write_u64(self.build);
        enc.write_u64(self.content);
        enc.write_varint(tick);
        enc.write_varint(seat.end());
        // How far ahead of the server the client's inputs reach.
        enc.write_varint_signed(seat.heard as i64 - self.tick() as i64);
        enc.write_varint(self.sent_inputs.len() as u64);
        for input in &self.sent_inputs {
            write_input(&mut enc, input);
        }
        enc.write_varint(base_tick.wrapping_add(1));
        enc.write_raw(&delta);
        self.stats.states += 1;
        self.stats.delta_bytes += delta.len() as u64;
        self.stats.state_bytes += state.len() as u64;
        enc.into_bytes()
    }

    /// Takes a packet from `player`'s client: its inputs and the state it
    /// acknowledges.
    ///
    /// # Errors
    ///
    /// A [`PacketError`] for bytes that are no client packet of this game.
    pub fn receive(&mut self, player: u32, bytes: &[u8]) -> Result<(), PacketError> {
        let mut dec = Decoder::new(bytes);
        let offset = dec.position();
        if !ProtocolTag::decode(&mut dec)?.is_compatible()
            || dec.read_raw(CLIENT_MAGIC.len())? != CLIENT_MAGIC
        {
            return Err(DecodeError::Malformed { offset }.into());
        }
        check(&mut dec, self.build, self.content)?;
        let acked = dec.read_varint()?.checked_sub(1);
        let first = dec.read_varint()?;
        let count = dec.read_count(PACKET_INPUTS)?;
        let mut inputs = Vec::with_capacity(count);
        for _ in 0..count {
            inputs.push(read_input(&mut dec)?);
        }
        dec.finish()?;
        // Inputs past the horizon are no client's: they would move the
        // seat's start past every tick it runs, holding the player for good.
        let horizon = self.game.clock().tick() + HORIZON;
        let end = first
            .checked_add(count as u64)
            .filter(|_| first <= horizon)
            .ok_or(DecodeError::Malformed { offset })?;
        let seat = self
            .seats
            .get_mut(player as usize)
            .ok_or(PacketError::Peer(player))?;
        // The state it has: a client that joined again has none.
        seat.acked = acked;
        seat.heard = seat.heard.max(end.min(horizon));
        let known = seat.end();
        if seat.inputs.is_empty() && first > known {
            // Nothing kept: the client's inputs start where it does.
            seat.start = first;
        }
        let known = seat.end();
        if let Some(skip) = known.checked_sub(first) {
            let room = horizon.saturating_sub(known);
            let skip = usize::try_from(skip).unwrap_or(usize::MAX);
            let room = usize::try_from(room).unwrap_or(usize::MAX);
            seat.inputs.extend(inputs.into_iter().skip(skip).take(room));
        }
        Ok(())
    }

    /// Seats a new client as `player`: what the server knew of the last one
    /// there is dropped, its next state sent whole, and the player held on
    /// its last input until the new one's inputs arrive.
    ///
    /// # Panics
    ///
    /// If `player` is no player of the game.
    pub fn rejoin(&mut self, player: u32) {
        let tick = self.tick();
        let seat = &mut self.seats[player as usize];
        seat.start = tick;
        seat.inputs.clear();
        seat.acked = None;
        seat.heard = tick;
    }

    /// `look` at the game as it was at the boundary of `tick`, one of the
    /// last `history`, then the game as it is again: what a hit test of a
    /// client's shot at the world it saw reads. `None` for a tick it no
    /// longer keeps.
    pub fn rewound<R>(&mut self, tick: u64, look: impl FnOnce(&Scheduler) -> R) -> Option<R> {
        if tick == self.tick() {
            return Some(look(&self.game));
        }
        let (_, past) = self.history.iter().find(|(t, _)| *t == tick)?;
        Some(self.game.look_back(past, look))
    }
}

impl core::fmt::Debug for ServerSession {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ServerSession")
            .field("tick", &self.tick())
            .field("config", &self.config)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

/// How a [`ClientSession`] plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientConfig {
    pub players: u32,
    /// The player this client is.
    pub local: u32,
    /// How many ticks ahead of the server its inputs aim to arrive.
    pub lead: u32,
}

impl ClientConfig {
    /// Player `local` of `players`, its inputs two ticks early.
    pub fn new(players: u32, local: u32) -> ClientConfig {
        ClientConfig {
            players,
            local,
            lead: 2,
        }
    }
}

/// What a client session counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientStats {
    /// States restored from the server.
    pub states: u64,
    /// Ticks run again after one.
    pub replayed: u64,
    /// Ticks run extra, or held, to keep the lead.
    pub hurried: u64,
    pub held: u64,
}

/// A client of a server session.
pub struct ClientSession {
    game: Scheduler,
    config: ClientConfig,
    build: u64,
    content: u64,
    /// The tick of the first local input kept.
    start: u64,
    inputs: VecDeque<TickInput>,
    /// The first tick of the local inputs the server lacks.
    acked: u64,
    /// The ticks it ran extra (or held, negative) since the inputs the
    /// server last reported on, by the tick they were run from: a lead the
    /// server reports of earlier inputs does not count them yet.
    adjusted: VecDeque<(u64, i64)>,
    /// The other players' last inputs the server ran on.
    others: Vec<TickInput>,
    /// States received, by tick, oldest first.
    states: VecDeque<(u64, Rc<[u8]>)>,
    /// The latest state restored.
    latest: Option<u64>,
    /// How far ahead the server last saw its inputs.
    lead: i64,
    stats: ClientStats,
}

impl ClientSession {
    /// A client over `game`, the same build and level as the server's, from
    /// its current tick on.
    ///
    /// # Errors
    ///
    /// A configuration out of range or a build that is not `net = "server"`.
    pub fn new(mut game: Scheduler, config: ClientConfig) -> Result<ClientSession, SessionError> {
        if !(1..=MAX_PLAYERS).contains(&config.players) || config.local >= config.players {
            return Err(SessionError::Config(format!(
                "a client is one of 1 to {MAX_PLAYERS} players, not player {} of {}",
                config.local, config.players
            )));
        }
        let net = game.vm().module().net();
        if net != NetModel::Server {
            return Err(SessionError::Net(net));
        }
        game.set_players(config.players);
        Ok(ClientSession {
            build: game.build(),
            content: game.content(),
            start: game.clock().tick(),
            inputs: VecDeque::new(),
            acked: game.clock().tick(),
            adjusted: VecDeque::new(),
            others: vec![TickInput::default(); config.players as usize],
            states: VecDeque::new(),
            latest: None,
            lead: i64::from(config.lead),
            stats: ClientStats::default(),
            game,
            config,
        })
    }

    pub fn game(&self) -> &Scheduler {
        &self.game
    }

    pub fn game_mut(&mut self) -> &mut Scheduler {
        &mut self.game
    }

    pub fn stats(&self) -> ClientStats {
        self.stats
    }

    /// The tick it runs next, ahead of the server's.
    pub fn tick(&self) -> u64 {
        self.game.clock().tick()
    }

    /// The latest server state it restored.
    pub fn server_tick(&self) -> Option<u64> {
        self.latest
    }

    /// Runs `ticks` owed ticks, more or fewer to bring its inputs' lead
    /// back toward the one it aims for; returns those run. A lead short of
    /// the aim is made up at once, up to [`CATCH_UP`] ticks; one past it by
    /// more than two is given back a tick at a time.
    pub fn advance(&mut self, ticks: u32) -> u32 {
        let aim = i64::from(self.config.lead);
        let mut run = ticks;
        if ticks > 0 && self.lead < aim {
            let extra = (aim - self.lead).min(CATCH_UP);
            run += extra as u32;
            self.lead += extra;
            self.adjusted.push_back((self.tick(), extra));
            self.stats.hurried += extra as u64;
        } else if ticks > 0 && self.lead > aim + 2 {
            let held = (self.lead - aim).min(i64::from(ticks));
            run -= held as u32;
            self.lead -= held;
            self.adjusted.push_back((self.tick(), -held));
            self.stats.held += held as u64;
        }
        for _ in 0..run {
            let input = self.game.sample_input();
            self.inputs.push_back(input);
            self.run_tick();
        }
        run
    }

    /// Runs the current tick on the local input of it and the others held.
    fn run_tick(&mut self) {
        let tick = self.tick();
        let mut inputs = [TickInput::default(); MAX_PLAYERS as usize];
        for (p, input) in inputs.iter_mut().enumerate().take(self.others.len()) {
            *input = self.others[p].held_on();
        }
        let local = self.config.local as usize;
        inputs[local] = tick
            .checked_sub(self.start)
            .and_then(|i| self.inputs.get(i as usize).copied())
            .unwrap_or_default();
        self.game.step_with(&inputs[..self.others.len()]);
    }

    /// The packet for the server: every input it has not acknowledged and
    /// the latest state restored.
    pub fn packet(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        ProtocolTag::current().encode(&mut enc);
        enc.write_raw(&CLIENT_MAGIC);
        enc.write_u64(self.build);
        enc.write_u64(self.content);
        enc.write_varint(self.latest.map_or(0, |t| t + 1));
        let from = self.acked.max(self.start);
        enc.write_varint(from);
        let inputs = self
            .inputs
            .iter()
            .skip((from - self.start) as usize)
            .take(PACKET_INPUTS);
        enc.write_varint(inputs.len() as u64);
        for input in inputs {
            write_input(&mut enc, input);
        }
        enc.into_bytes()
    }

    /// Takes a packet from the server: restores its state, if newer than
    /// the latest, and replays the ticks since on the inputs kept.
    ///
    /// # Errors
    ///
    /// A [`PacketError`] for bytes that are no server packet of this game,
    /// or a state against one it no longer keeps; the session is left as
    /// it was.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), PacketError> {
        let mut dec = Decoder::new(bytes);
        let offset = dec.position();
        if !ProtocolTag::decode(&mut dec)?.is_compatible()
            || dec.read_raw(SERVER_MAGIC.len())? != SERVER_MAGIC
        {
            return Err(DecodeError::Malformed { offset }.into());
        }
        check(&mut dec, self.build, self.content)?;
        let tick = dec.read_varint()?;
        let acked = dec.read_varint()?;
        let lead = dec.read_varint_signed()?;
        let count = dec.read_count(MAX_PLAYERS as usize)?;
        let mut others = Vec::with_capacity(count);
        for _ in 0..count {
            others.push(read_input(&mut dec)?);
        }
        let base = dec.read_varint()?.checked_sub(1);
        let base: &[u8] = match base {
            None => &[],
            Some(b) => match self.states.iter().find(|(t, _)| *t == b) {
                Some((_, bytes)) => bytes,
                None => return Err(malformed(&dec).into()),
            },
        };
        let state: Rc<[u8]> = delta::patch(base, &mut dec)?.into();
        dec.finish()?;
        if count != self.others.len() {
            return Err(PacketError::Peer(count as u32));
        }
        // The lead the server saw of the inputs before `acked`, and the
        // adjustments since, which moved the later ones.
        if acked >= self.acked {
            while self.adjusted.front().is_some_and(|&(t, _)| t < acked) {
                self.adjusted.pop_front();
            }
            self.lead = lead + self.adjusted.iter().map(|&(_, d)| d).sum::<i64>();
        }
        self.acked = self.acked.max(acked);
        if self.latest.is_some_and(|l| l >= tick) {
            return Ok(());
        }
        let snapshot = GameSnapshot::decode(&state)?;
        self.states.push_back((tick, state));
        while self.states.len() > STATES_KEPT {
            self.states.pop_front();
        }
        self.latest = Some(tick);
        self.others = others;
        self.stats.states += 1;
        // What replays from here on needs the inputs from its tick; the
        // server has those before `acked`.
        while self.start < tick.min(self.acked) && self.inputs.pop_front().is_some() {
            self.start += 1;
        }
        // The server's world, carried forward by the inputs kept.
        let now = self.tick();
        self.game.restore(&snapshot);
        if now <= tick {
            // A client joining late, or one that fell behind: the inputs it
            // kept were for ticks the server has run; its own start here.
            self.inputs.clear();
            self.start = tick;
            self.acked = self.acked.max(tick);
            self.adjusted.clear();
        }
        for _ in tick..now {
            self.run_tick();
            self.stats.replayed += 1;
        }
        Ok(())
    }
}

impl core::fmt::Debug for ClientSession {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ClientSession")
            .field("tick", &self.tick())
            .field("config", &self.config)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

/// Reads and checks a packet's build and content hashes.
fn check(dec: &mut Decoder<'_>, build: u64, content: u64) -> Result<(), PacketError> {
    let (b, c) = (dec.read_u64()?, dec.read_u64()?);
    if b != build {
        return Err(PacketError::Build {
            expected: build,
            found: b,
        });
    }
    if c != content {
        return Err(PacketError::Content {
            expected: content,
            found: c,
        });
    }
    Ok(())
}

fn write_input(enc: &mut Encoder, input: &TickInput) {
    enc.write_u64(input.held);
    enc.write_u64(input.pressed);
    enc.write_u64(input.released);
    enc.write_u64(input.axes[0]);
    enc.write_u64(input.axes[1]);
}

fn read_input(dec: &mut Decoder<'_>) -> Result<TickInput, DecodeError> {
    Ok(TickInput {
        held: dec.read_u64()?,
        pressed: dec.read_u64()?,
        released: dec.read_u64()?,
        axes: [dec.read_u64()?, dec.read_u64()?],
    })
}
