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
//! A client may be given an [interest](ServerSession::set_interest): its
//! states then hold only the regions near where it looks, and the global
//! one, so a large world costs each client what is around it. A region
//! stays in until it is `margin` farther than `radius`, so one at the edge
//! does not come and go each send. The client's world lacks the rest, which
//! its prediction treats as gone until it comes near again.
//!
//! Farther regions can be sent less often ([`with_rate`](Interest::with_rate)):
//! between their turns a region's rows keep the values last sent, while
//! which entities are there stays current, so a far region costs nothing
//! in a delta until its turn. The regions of one rate take turns, so the
//! bytes they cost spread over the sends. A component's field can be held
//! back as a whole component can ([`replicate_field`](ServerSession::replicate_field)):
//! a client not sent it reads it empty (zeros, an id naming nobody).
//!
//! Packets are transport-agnostic and survive loss and reordering: a
//! client's packet repeats every input the server has not acknowledged,
//! and a state names the state it is a delta against.
//!
//! The engine's large blobs (a voxel chunk's mesh) are named in a state by
//! content hash, kept once on the server however many states and clients
//! name them, and a packet carries those its base does not name. A client
//! keeps the blobs the states it keeps name; a state naming one it lacks it
//! refuses, and acknowledges none until a whole state comes.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use viso_behavior::NetModel;
use viso_behavior::codec::malformed;
use viso_ende::{Decode, DecodeError, Decoder, Encode, Encoder, ProtocolTag};

use super::net::{PacketError, SessionError};
use super::storage::Segment;
use super::{
    EngineBlob, EntityId, GameSnapshot, GlobalTransform, MAX_PLAYERS, Parent, Scheduler, TickInput,
    Transform, delta,
};

/// A server's packet's tag.
const SERVER_MAGIC: [u8; 4] = *b"GSV2";
/// A client's packet's tag.
const CLIENT_MAGIC: [u8; 4] = *b"GCL2";
/// The most inputs one client packet carries.
const PACKET_INPUTS: usize = 128;
/// How far past the server's tick a client's inputs may reach.
const HORIZON: u64 = 512;
/// The states a client keeps to patch deltas against.
const STATES_KEPT: usize = 32;
/// The bytes of blobs past which a client keeps fewer states: the oldest
/// go, and the blobs only they named, the latest's kept whatever their
/// size.
const LIBRARY_BYTES: usize = 64 << 20;
/// The most blobs one server packet carries.
const PACKET_BLOBS: usize = 1 << 16;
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

/// Where a client looks: the regions (cells of `[world] cell_size`) whose
/// ground reaches within `radius` metres of `at` along `x` and `z` are in
/// its states, with the global region; one already in stays until it is
/// more than `radius + margin` away.
///
/// Regions coming in are sent nearest first, about `budget` bytes of their
/// rows a state (0 for no bound, and one region a state at the least):
/// the rest come in with the states after, so a client that turns up in a
/// crowd is sent what is around it first.
///
/// Regions farther than a rate's distance are sent every so many states
/// (up to [`RATES`] rates; the farthest one a region is past counts).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interest {
    pub at: [f32; 3],
    pub radius: f32,
    pub margin: f32,
    pub budget: u32,
    /// Beyond `.0` metres, one state in `.1`; unused while `.1` is 0.
    pub rates: [(f32, u32); RATES],
}

/// The most rates an [`Interest`] has.
pub const RATES: usize = 4;

impl Interest {
    /// Within `radius` of `at`, kept a quarter of it farther, every region
    /// coming in at once.
    pub fn around(at: [f32; 3], radius: f32) -> Interest {
        Interest {
            at,
            radius,
            margin: radius / 4.0,
            budget: 0,
            rates: [(0.0, 0); RATES],
        }
    }

    /// Regions farther than `metres` sent one state in `every`. A rate at a
    /// distance it has already replaces that one; past [`RATES`] rates the
    /// nearest is replaced.
    pub fn with_rate(mut self, metres: f32, every: u32) -> Interest {
        let slot = self
            .rates
            .iter()
            .position(|&(m, e)| e == 0 || m == metres)
            .unwrap_or_else(|| {
                let near = self.rates.iter().enumerate();
                near.min_by(|a, b| a.1.0.total_cmp(&b.1.0))
                    .map_or(0, |(i, _)| i)
            });
        self.rates[slot] = (metres, every.max(1));
        self
    }

    /// One state in how many a region `d` metres away is sent.
    fn every(&self, d: f32) -> u32 {
        self.rates
            .iter()
            .filter(|&&(m, e)| e > 0 && d > m)
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map_or(1, |&(_, e)| e)
    }

    /// The regions coming in sent about `bytes` of rows a state.
    pub fn with_budget(mut self, bytes: u32) -> Interest {
        self.budget = bytes;
        self
    }

    /// How far the cell `(x, z)` of `size` metres is from where it looks.
    fn distance(&self, size: f32, (x, z): (i32, i32)) -> f32 {
        let axis = |v: f32, c: i32| {
            let low = c as f32 * size;
            (low - v).max(v - (low + size)).max(0.0)
        };
        axis(self.at[0], x).hypot(axis(self.at[2], z))
    }
}

/// Which clients a component is sent to: every one, those looking within
/// `metres` of its rows' region (a client with no interest is sent it), or
/// none, the server's alone. A client not sent it has its rows without it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Replicate {
    All,
    Within(f32),
    Never,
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
    /// Regions within a client's interest left for a later state by its
    /// budget, one a client a send.
    pub deferred: u64,
    /// Regions sent with the values of their last turn, their rate's turn
    /// not come, one a client a send.
    pub held: u64,
    /// The bytes of the engine's blobs in those deltas, what each client's
    /// base lacked; a state as it encodes whole holds them all.
    pub blob_bytes: u64,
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
    /// Where it looks, the regions its states hold and those states, oldest
    /// first; none, it is sent every state whole.
    interest: Option<Interest>,
    regions: BTreeSet<u32>,
    own: VecDeque<Sent>,
    /// The tick of the last state of its own before its interest was
    /// dropped: an acknowledgement up to it names a state the shared ones
    /// of the same tick differ from.
    own_until: Option<u64>,
    /// Its states made, and the last before encoding: what a region whose
    /// turn has not come keeps its values from.
    sends: u64,
    sent_last: Option<GameSnapshot>,
}

impl Seat {
    /// The first tick whose input is not known.
    fn end(&self) -> u64 {
        self.start + self.inputs.len() as u64
    }
}

/// A state sent, and its blocks once a delta was made against it.
#[derive(Clone)]
struct Sent {
    tick: u64,
    bytes: Rc<Vec<u8>>,
    /// Its pages and the bytes about them, which deltas line up by.
    segments: Rc<[Segment]>,
    /// The engine's blobs the bytes name, by ascending hash: each shared
    /// with every state and client naming it. Their bytes all told.
    blobs: Rc<[EngineBlob]>,
    blob_bytes: usize,
}

impl Sent {
    fn new(tick: u64, (bytes, segments, blobs): (Vec<u8>, Vec<Segment>, Rc<[EngineBlob]>)) -> Sent {
        Sent {
            tick,
            bytes: Rc::new(bytes),
            segments: segments.into(),
            blob_bytes: blobs.iter().map(|b| b.bytes.len()).sum(),
            blobs,
        }
    }
}

impl core::fmt::Debug for Sent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Sent({}, {} bytes)", self.tick, self.bytes.len())
    }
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
    /// (`u64::MAX` for none), with the bytes of the blobs in them: clients
    /// that acknowledged the same state share one.
    deltas: Vec<(u64, Rc<[u8]>, usize)>,
    /// The inputs the latest state was reached on.
    sent_inputs: Vec<TickInput>,
    /// The components sent to fewer than every client.
    tiers: Vec<(super::storage::ComponentId, Replicate)>,
    /// The fields sent to fewer than every client.
    fields: Vec<(
        super::storage::ComponentId,
        alloc::boxed::Box<str>,
        Replicate,
    )>,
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
            interest: None,
            regions: BTreeSet::new(),
            own: VecDeque::new(),
            own_until: None,
            sends: 0,
            sent_last: None,
        };
        let mut session = ServerSession {
            build: game.build(),
            content: game.content(),
            seats: vec![seat; config.players as usize],
            history: VecDeque::new(),
            sent: VecDeque::new(),
            deltas: Vec::new(),
            sent_inputs: vec![TickInput::default(); config.players as usize],
            tiers: Vec::new(),
            fields: Vec::new(),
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

    /// The bytes of the states kept to make `player`'s deltas against: its
    /// own while it has an interest, else the shared ones. The blobs they
    /// name are not counted: [`blobs_held`](Self::blobs_held) counts them
    /// once for every state and client.
    ///
    /// # Panics
    ///
    /// If `player` is no player of the game.
    pub fn held_bytes(&self, player: u32) -> usize {
        let seat = &self.seats[player as usize];
        let states = match seat.interest.is_some() && !seat.own.is_empty() {
            true => &seat.own,
            false => &self.sent,
        };
        states.iter().map(|s| s.bytes.len()).sum()
    }

    /// The bytes of the blobs the states kept to delta against name, each
    /// counted once.
    pub fn blobs_held(&self) -> usize {
        let mut seen = BTreeMap::new();
        let own = self.seats.iter().flat_map(|seat| &seat.own);
        for sent in self.sent.iter().chain(own) {
            for blob in sent.blobs.iter() {
                seen.insert(blob.hash, blob.bytes.len());
            }
        }
        seen.values().sum()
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

    /// Encodes the state at the current boundary as the latest sent, and
    /// each client with an interest its own.
    fn keep_state(&mut self) {
        let mut snapshot = self.game.snapshot();
        // Encoded once, the engine's state is shared by every client's.
        let engine_held = snapshot.settle_physics();
        for &(c, how) in &self.tiers {
            // A client with no interest has no place to measure from.
            if how == Replicate::Never {
                snapshot.strip(c, &|_| true);
            }
        }
        for (c, field, how) in &self.fields {
            if *how == Replicate::Never {
                snapshot.clear_field(*c, field, &|_| true);
            }
        }
        let encoded = snapshot.encode_segments(&**self.game.world().engine());
        let tick = self.tick();
        let keep = (self.config.history / self.config.send_every).max(2) as usize;
        self.sent.push_back(Sent::new(tick, encoded));
        self.deltas.clear();
        while self.sent.len() > keep {
            self.sent.pop_front();
        }
        let size = self.game.vm().module().cell_size().map(|c| c.get());
        let engine = self.game.world().engine();
        for seat in &mut self.seats {
            let Some(interest) = seat.interest else {
                continue;
            };
            let mut near = snapshot.clone();
            if let Some(size) = size {
                let far = |region: u32| match crate::storage::RegionGrid::cell(region) {
                    None => 0.0,
                    Some(cell) => interest.distance(size, cell),
                };
                let mut take = BTreeSet::new();
                let mut coming = Vec::new();
                for region in near.regions() {
                    let d = far(region);
                    if crate::storage::RegionGrid::cell(region).is_none() {
                        take.insert(region);
                    } else if seat.regions.contains(&region) {
                        if d <= interest.radius + interest.margin {
                            take.insert(region);
                        }
                    } else if d <= interest.radius {
                        coming.push((d, region));
                    }
                }
                // Nearest first, as many as the budget holds, one at least.
                coming.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let mut spent = 0usize;
                for (k, &(_, region)) in coming.iter().enumerate() {
                    let bytes = near.region_bytes(region);
                    if interest.budget > 0 && k > 0 && spent + bytes > interest.budget as usize {
                        self.stats.deferred += (coming.len() - k) as u64;
                        break;
                    }
                    spent += bytes;
                    take.insert(region);
                }
                // Regions already in whose rate's turn has not come: their
                // turns staggered by region, so a rate's regions spread out.
                let held: BTreeSet<u32> = match &seat.sent_last {
                    None => BTreeSet::new(),
                    Some(_) => take
                        .iter()
                        .copied()
                        .filter(|r| seat.regions.contains(r))
                        .filter(|&r| {
                            let every = u64::from(interest.every(far(r)));
                            every > 1 && !(seat.sends + u64::from(r)).is_multiple_of(every)
                        })
                        .collect(),
                };
                seat.regions =
                    near.keep_regions(|r| take.contains(&r), &**engine, engine_held.as_deref());
                for &(c, how) in &self.tiers {
                    if let Replicate::Within(metres) = how {
                        near.strip(c, &|region| far(region) > metres);
                    }
                }
                for (c, field, how) in &self.fields {
                    if let Replicate::Within(metres) = *how {
                        near.clear_field(*c, field, &|region| far(region) > metres);
                    }
                }
                if let (Some(last), false) = (&seat.sent_last, held.is_empty()) {
                    near.keep_values_from(last, &|r| held.contains(&r));
                    self.stats.held += held.len() as u64;
                }
            }
            seat.sends += 1;
            if interest.rates.iter().any(|&(_, e)| e > 1) {
                seat.sent_last = Some(near.clone());
            }
            seat.own
                .push_back(Sent::new(tick, near.encode_segments(&**engine)));
            while seat.own.len() > keep {
                seat.own.pop_front();
            }
        }
    }

    /// Sends `component` to the clients `how` names from the next state on:
    /// [`Replicate::All`] again by default. What a client is not sent of it
    /// its rows lack, as if never added.
    pub fn replicate(&mut self, component: super::storage::ComponentId, how: Replicate) {
        self.tiers.retain(|&(c, _)| c != component);
        if how != Replicate::All {
            self.tiers.push((component, how));
        }
    }

    /// Sends `component`'s field `field` to the clients `how` names from the
    /// next state on, the others reading it empty (zeros, an id naming
    /// nobody); [`Replicate::All`] again by default. False, and nothing
    /// changed, when the component has no such field.
    pub fn replicate_field(
        &mut self,
        component: super::storage::ComponentId,
        field: &str,
        how: Replicate,
    ) -> bool {
        let known = {
            let store = self.game.world().store();
            store.layouts().get(component.0 as usize).is_some()
                && store.layout(component).field(field).is_some()
        };
        if !known {
            return false;
        }
        self.fields
            .retain(|(c, f, _)| !(*c == component && &**f == field));
        if how != Replicate::All {
            self.fields.push((component, field.into(), how));
        }
        true
    }

    /// Has `player`'s client sent only the regions near where it looks from
    /// the next state on, or every region (`None`). What it acknowledged
    /// before stays a base its deltas are made against while kept.
    ///
    /// # Panics
    ///
    /// If `player` is no player of the game.
    pub fn set_interest(&mut self, player: u32, interest: Option<Interest>) {
        let seat = &mut self.seats[player as usize];
        if interest.is_none() {
            seat.own_until = seat.own.back().map(|s| s.tick).or(seat.own_until);
            seat.own.clear();
            seat.regions.clear();
            seat.sent_last = None;
        }
        seat.interest = interest;
    }

    /// The packet for `player`'s client: the latest state as a delta against
    /// the last it acknowledged, its inputs' acknowledgement and lead.
    ///
    /// # Panics
    ///
    /// If `player` is no player of the game.
    pub fn packet_for(&mut self, player: u32) -> Vec<u8> {
        let seat = &self.seats[player as usize];
        // A client with an interest has states of its own; the others share.
        let own = seat.interest.is_some() && !seat.own.is_empty();
        let states = if own { &seat.own } else { &self.sent };
        let latest = states.back().expect("a state is always kept");
        let (tick, state, segments) = (latest.tick, latest.bytes.clone(), latest.segments.clone());
        let (blobs, whole) = (latest.blobs.clone(), latest.blob_bytes + latest.bytes.len());
        // A state it had as its own is no base for a shared one.
        let base = seat
            .acked
            .filter(|&a| own || seat.own_until.is_none_or(|u| a > u))
            .and_then(|a| states.iter().position(|s| s.tick == a));
        let base_tick = base.map_or(u64::MAX, |b| states[b].tick);
        let shared = (!own)
            .then(|| self.deltas.iter().find(|(t, ..)| *t == base_tick))
            .flatten();
        let (delta, carried) = match shared {
            Some((_, delta, carried)) => (delta.clone(), *carried),
            None => {
                let mut enc = Encoder::new();
                match base {
                    Some(b) => {
                        let sent = &states[b];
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
                // The blobs it names that its base does not: what the
                // client's library lacks.
                let had: &[EngineBlob] = base.map_or(&[], |b| &states[b].blobs);
                let new = blobs
                    .iter()
                    .filter(|b| had.binary_search_by_key(&b.hash, |h| h.hash).is_err());
                let (count, size) = new
                    .clone()
                    .fold((0, 0), |(n, s), b| (n + 1, s + b.bytes.len()));
                enc.write_varint(count);
                for blob in new {
                    enc.write_u64(blob.hash);
                    enc.write_bytes(&blob.bytes);
                }
                let delta: Rc<[u8]> = enc.into_bytes().into();
                if !own {
                    self.deltas.push((base_tick, delta.clone(), size));
                }
                (delta, size)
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
        self.stats.state_bytes += whole as u64;
        self.stats.blob_bytes += carried as u64;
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
    /// States received, by tick, oldest first, each with the hashes of the
    /// blobs it names.
    states: VecDeque<(u64, Vec<u8>, Vec<u64>)>,
    /// The blobs the states kept name, by hash, each with how many of them
    /// name it, and their bytes all told: a blob no state kept names goes.
    library: BTreeMap<u64, (Arc<[u8]>, u32)>,
    library_bytes: usize,
    /// Whether a state named a blob it lacked: it then acknowledges no
    /// state, so the next comes whole with every blob, until one does.
    want_full: bool,
    /// The latest state restored.
    latest: Option<u64>,
    /// How far ahead the server last saw its inputs.
    lead: i64,
    /// The entities it predicts, the rest drawn between the server's last
    /// two states; `None`, it predicts every one.
    owned: Option<BTreeSet<EntityId>>,
    /// The roots' poses in the last two server states, by tick, each by
    /// id.
    poses: VecDeque<(u64, Vec<Pose>)>,
    /// Its tick when the latest of those came.
    received_at: u64,
    stats: ClientStats,
}

/// A root entity's place and turn in a server state.
type Pose = (EntityId, viso_math::Vec3, viso_math::Quat);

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
            library: BTreeMap::new(),
            library_bytes: 0,
            want_full: false,
            latest: None,
            lead: i64::from(config.lead),
            owned: None,
            poses: VecDeque::new(),
            received_at: 0,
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

    /// The bytes of the engine's blobs it keeps: those the states it keeps
    /// to patch deltas against name, each once.
    pub fn library_bytes(&self) -> usize {
        self.library_bytes
    }

    /// Predicts only `owned` (its player's entities) from the next state
    /// on, and draws every other root entity between the last two states
    /// the server sent, from the earlier to the later over the ticks between
    /// them: the others a send behind, but as the server ran them. `None`
    /// predicts every entity again.
    pub fn set_owned(&mut self, owned: Option<&[EntityId]>) {
        self.owned = owned.map(|o| o.iter().copied().collect());
        self.poses.clear();
    }

    /// The root entities' poses in the world as restored.
    fn poses_now(&self) -> Vec<Pose> {
        let store = self.game.world().store();
        let mut poses = Vec::new();
        store.each::<Transform>(|id, t| {
            if !store.has::<Parent>(id) {
                poses.push((id, t.at, t.rot));
            }
        });
        poses.sort_unstable_by_key(|p| p.0);
        poses
    }

    /// Puts every root entity it does not own where it is drawn now:
    /// between the last two server states, as far as the ticks since the
    /// later came cover the ticks between them.
    fn interpolate(&mut self) {
        let Some(owned) = &self.owned else {
            return;
        };
        let (Some((t0, a)), Some((t1, b))) = (self.poses.front(), self.poses.back()) else {
            return;
        };
        if t0 == t1 {
            return;
        }
        let span = (t1 - t0) as f32;
        let k = (self.tick().saturating_sub(self.received_at) as f32 / span).min(1.0);
        let mut places = Vec::new();
        for &(id, at, rot) in b {
            if owned.contains(&id) {
                continue;
            }
            let Ok(i) = a.binary_search_by_key(&id, |p| p.0) else {
                continue;
            };
            let (_, from, turn) = a[i];
            places.push((id, from.lerp(at, k), turn.slerp_portable(rot, k)));
        }
        let world = self.game.world();
        {
            let mut store = world.store_mut();
            for &(id, at, rot) in &places {
                if let Some(mut t) = store.get_mut::<Transform>(id) {
                    t.at = at;
                    t.rot = rot;
                }
                if let Some(mut g) = store.get_mut::<GlobalTransform>(id) {
                    g.at = at;
                    g.rot = rot;
                }
            }
        }
        world.resync();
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
        if run > 0 {
            self.interpolate();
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
    /// the latest state restored, or none while it waits for a whole one.
    pub fn packet(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        ProtocolTag::current().encode(&mut enc);
        enc.write_raw(&CLIENT_MAGIC);
        enc.write_u64(self.build);
        enc.write_u64(self.content);
        let latest = self.latest.filter(|_| !self.want_full);
        enc.write_varint(latest.map_or(0, |t| t + 1));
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
    /// it was. A state naming a blob it lacks is one too, and it then asks
    /// for a whole state.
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
        let whole = base.is_none();
        let base: &[u8] = match base {
            None => &[],
            Some(b) => match self.states.iter().find(|(t, ..)| *t == b) {
                Some((_, bytes, _)) => bytes,
                None => return Err(malformed(&dec).into()),
            },
        };
        let state = delta::patch(base, &mut dec)?;
        // The blobs it names that its base does not.
        let count_blobs = dec.read_count(PACKET_BLOBS)?;
        let mut sent: Vec<(u64, Arc<[u8]>)> = Vec::with_capacity(count_blobs);
        for _ in 0..count_blobs {
            let hash = dec.read_u64()?;
            sent.push((hash, Arc::from(dec.read_bytes()?)));
        }
        dec.finish()?;
        if count != self.others.len() {
            return Err(PacketError::Peer(count as u32));
        }
        // A newer state is read before anything changes, so bytes that are
        // no state leave the session as it was.
        let mut named = Vec::new();
        let snapshot = match self.latest.is_some_and(|l| l >= tick) {
            true => None,
            false => {
                let (library, mut lacked) = (&self.library, false);
                let read = GameSnapshot::decode_with(&state, &mut |hash| {
                    let found = sent
                        .iter()
                        .find(|(h, _)| *h == hash)
                        .map(|(_, b)| b.clone())
                        .or_else(|| library.get(&hash).map(|(b, _)| b.clone()));
                    match &found {
                        Some(_) => named.push(hash),
                        None => lacked = true,
                    }
                    found
                });
                if lacked {
                    self.want_full = true;
                }
                Some(read?)
            }
        };
        // The lead the server saw of the inputs before `acked`, and the
        // adjustments since, which moved the later ones.
        if acked >= self.acked {
            while self.adjusted.front().is_some_and(|&(t, _)| t < acked) {
                self.adjusted.pop_front();
            }
            self.lead = lead + self.adjusted.iter().map(|&(_, d)| d).sum::<i64>();
        }
        self.acked = self.acked.max(acked);
        let Some(snapshot) = snapshot else {
            return Ok(());
        };
        for &hash in &named {
            match self.library.get_mut(&hash) {
                Some((_, refs)) => *refs += 1,
                None => {
                    let bytes = sent
                        .iter()
                        .find(|(h, _)| *h == hash)
                        .expect("found")
                        .1
                        .clone();
                    self.library_bytes += bytes.len();
                    self.library.insert(hash, (bytes, 1));
                }
            }
        }
        self.states.push_back((tick, state, named));
        while self.states.len() > STATES_KEPT
            || (self.library_bytes > LIBRARY_BYTES && self.states.len() > 1)
        {
            let (_, _, named) = self.states.pop_front().expect("a state");
            for hash in named {
                let (bytes, refs) = self.library.get_mut(&hash).expect("a named blob");
                *refs -= 1;
                if *refs == 0 {
                    self.library_bytes -= bytes.len();
                    self.library.remove(&hash);
                }
            }
        }
        if whole {
            self.want_full = false;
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
        if self.owned.is_some() {
            let poses = self.poses_now();
            self.poses.push_back((tick, poses));
            while self.poses.len() > 2 {
                self.poses.pop_front();
            }
            self.received_at = now.max(tick);
        }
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
        self.interpolate();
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
    for word in input.analog_words() {
        enc.write_u64(word);
    }
}

fn read_input(dec: &mut Decoder<'_>) -> Result<TickInput, DecodeError> {
    let mut input = TickInput {
        held: dec.read_u64()?,
        pressed: dec.read_u64()?,
        released: dec.read_u64()?,
        axes: [dec.read_u64()?, dec.read_u64()?],
        ..TickInput::default()
    };
    input.set_analog_words([dec.read_u64()?, dec.read_u64()?, dec.read_u64()?]);
    Ok(input)
}
