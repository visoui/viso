//! Rollback netcode on the Simulation tier: every peer runs the whole game,
//! each feeding its own player's input and predicting the others', and
//! re-simulates from the last snapshot that is still right when a remote
//! input turns out to differ from its prediction.
//!
//! A [`RollbackSession`] wraps a [`Scheduler`]. Each tick it samples the
//! local device input for the tick `input_delay` ahead, runs the tick with
//! every player's input it knows and a prediction for the rest (the latest
//! known input of that player, still held, without edges), and keeps the
//! snapshot before it. Peers exchange [`packets`](RollbackSession::packet_for)
//! over any transport, lossy and reordering included: each packet repeats
//! every local input the peer has not acknowledged, acknowledges the peer's
//! inputs received, and carries recent confirmed snapshot hashes. A tick is
//! confirmed once every player's input of it is known; the snapshot at the
//! confirmed boundary is the last confirmed snapshot, and a peer whose hash of
//! a confirmed tick differs is a [`Desync`]. The game stalls rather than
//! predict more than `max_prediction` ticks past it.
//!
//! Re-simulation restores a snapshot and runs the ticks again on the same
//! scheduler, so a Presentation command of a tick already delivered is not
//! delivered again; only Simulation state is rolled back.

use alloc::borrow::ToOwned;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use viso_ende::{Decode, DecodeError, Decoder, Encode, Encoder, ProtocolTag};

use super::{GameSnapshot, MAX_PLAYERS, Saves, Scheduler, TickInput};
use viso_behavior::NetModel;
use viso_behavior::codec::malformed;

/// How a [`RollbackSession`] plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionConfig {
    /// The players in the game, every peer one of them.
    pub players: u32,
    /// The player this peer is.
    pub local: u32,
    /// The ticks a local input waits before its tick runs: the time it has
    /// to reach the other peers before they would predict it.
    pub input_delay: u32,
    /// The most ticks the game runs past the last confirmed tick before it
    /// stalls for the remote inputs.
    pub max_prediction: u32,
    /// Every how many ticks a confirmed snapshot's hash is exchanged.
    pub hash_interval: u32,
}

impl SessionConfig {
    /// `players` players, this peer `local`, two ticks of input delay, at
    /// most eight ticks of prediction, a hash every eight ticks.
    pub fn new(players: u32, local: u32) -> SessionConfig {
        SessionConfig {
            players,
            local,
            input_delay: 2,
            max_prediction: 8,
            hash_interval: 8,
        }
    }
}

/// Why a session could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// Fewer than 2 or more than [`MAX_PLAYERS`] players, or no tick of
    /// prediction or hash interval.
    Config(String),
    /// The game's input schema has more actions than a [`TickInput`] holds.
    Actions(usize),
    /// The build sets no `[simulation] net`, or not `rollback` (`E9114`):
    /// the net model is never inferred.
    Net(NetModel),
    /// A plugin saves its state only at confirmed ticks, or never, so a
    /// rollback cannot restore every tick of its window (`E9113`).
    Saves {
        /// The plugin, or the physics engine.
        plugin: String,
        /// When it saves.
        saves: Saves,
    },
}

impl SessionError {
    /// The stable diagnostic code, for the errors that have one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            SessionError::Net(_) => Some("E9114"),
            SessionError::Saves { .. } => Some("E9113"),
            SessionError::Config(_) | SessionError::Actions(_) => None,
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionError::Config(message) => f.write_str(message),
            SessionError::Actions(n) => write!(
                f,
                "the game's input schema has {n} actions; a rollback session sends at most 64"
            ),
            SessionError::Net(NetModel::None) => f.write_str(
                "E9114: the build sets no `[simulation] net`; a multiplayer session needs \
                 `net = \"rollback\"` (the net model is never inferred)",
            ),
            SessionError::Net(net) => write!(
                f,
                "E9114: the build sets `[simulation] net = \"{}\"`; a rollback session needs \
                 `net = \"rollback\"`",
                net.name()
            ),
            SessionError::Saves { plugin, saves } => write!(
                f,
                "E9113: `{plugin}` saves its state {}, but rollback restores any tick of its \
                 window; use `net = \"server\"` or a plugin that saves per tick",
                match saves {
                    Saves::Never => "never",
                    _ => "only at confirmed ticks",
                }
            ),
        }
    }
}

impl core::error::Error for SessionError {}

/// Why a packet was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacketError {
    /// The bytes are not a packet.
    Decode(DecodeError),
    /// The packet came from a peer running another build.
    Build {
        /// This peer's build.
        expected: u64,
        /// The sender's.
        found: u64,
    },
    /// The packet came from a peer playing another level.
    Content {
        /// This peer's level hash.
        expected: u64,
        /// The sender's.
        found: u64,
    },
    /// The sender is not a remote player of this game.
    Peer(u32),
}

impl fmt::Display for PacketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PacketError::Decode(error) => write!(f, "not a session packet: {error}"),
            PacketError::Build { expected, found } => write!(
                f,
                "the packet is from build {found:#018x}, not this game's {expected:#018x}"
            ),
            PacketError::Content { expected, found } => write!(
                f,
                "the packet is from level {found:#018x}, not this game's {expected:#018x}"
            ),
            PacketError::Peer(peer) => write!(f, "player {peer} is no remote player of this game"),
        }
    }
}

impl core::error::Error for PacketError {}

impl From<DecodeError> for PacketError {
    fn from(error: DecodeError) -> PacketError {
        PacketError::Decode(error)
    }
}

/// A confirmed tick whose snapshot hash differs between this peer and
/// another: the two games diverged by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Desync {
    /// The tick boundary the hashes are of.
    pub tick: u64,
    /// The other peer.
    pub peer: u32,
    /// This peer's hash.
    pub local: u64,
    /// The other peer's.
    pub remote: u64,
}

/// What a session did so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionStats {
    /// Rollbacks: restores to an earlier tick.
    pub rollbacks: u64,
    /// Ticks run again after a rollback.
    pub resimulated: u64,
    /// Ticks owed that waited because the game ran `max_prediction` past
    /// the last confirmed tick.
    pub stalls: u64,
    /// Player-ticks run on a predicted input.
    pub predicted: u64,
    /// Ticks that ran on every player's known input with nothing
    /// unconfirmed before them, so kept no snapshot.
    pub unsaved: u64,
    /// Inputs, hashes and desyncs a peer sent past what the session keeps
    /// (beyond its horizon, or over a cap), dropped.
    pub dropped: u64,
    /// The peers, by player bit, whose acknowledgement fell more than the
    /// horizon behind the local inputs: the oldest they lack were dropped,
    /// so they cannot catch up.
    pub stalled: u32,
}

/// One player's inputs known, a contiguous run of ticks.
#[derive(Debug, Clone)]
struct Track {
    /// The tick of `inputs[0]`.
    start: u64,
    inputs: VecDeque<TickInput>,
    /// For a remote player: the first tick of the local input it lacks.
    acked: u64,
}

impl Track {
    /// The first tick whose input is not known.
    fn end(&self) -> u64 {
        self.start + self.inputs.len() as u64
    }

    fn get(&self, tick: u64) -> Option<TickInput> {
        let i = usize::try_from(tick.checked_sub(self.start)?).ok()?;
        self.inputs.get(i).copied()
    }

    /// The input of `tick`, or the prediction of it.
    fn best(&self, tick: u64) -> (TickInput, bool) {
        match self.get(tick) {
            Some(input) => (input, false),
            None => (
                self.inputs
                    .back()
                    .copied()
                    .map(TickInput::held_on)
                    .unwrap_or_default(),
                true,
            ),
        }
    }
}

/// The tag a packet starts with after its protocol header.
const MAGIC: [u8; 4] = *b"GNP3";
/// The most inputs one packet repeats.
const PACKET_INPUTS: usize = 128;
/// The confirmed hashes kept, and how many recent ones a packet carries.
const HASHES_KEPT: usize = 64;
const PACKET_HASHES: usize = 4;
/// The bytes a packet's input takes: its held, pressed and released bits and
/// two words of move axes and three of analog axes.
const INPUT_BYTES: usize = 8 * 8;
/// The ticks past the current one a peer's inputs and hashes may reach:
/// later ones are dropped, so a peer cannot grow the session without bound.
const HORIZON: u64 = 1024;
/// The hashes of unconfirmed ticks kept per peer, and the desyncs kept.
const PENDING_PER_PEER: usize = 2 * HASHES_KEPT;
const DESYNCS_KEPT: usize = 256;

/// A game played by several peers with rollback, this peer one player.
pub struct RollbackSession {
    game: Scheduler,
    config: SessionConfig,
    build: u64,
    /// The level hash its peers must play too.
    content: u64,
    tracks: Vec<Track>,
    /// The snapshot at each tick boundary from the last confirmed one up to
    /// the current tick, exclusive.
    saved: VecDeque<GameSnapshot>,
    /// Snapshots out of the ring, reused for the next ones: no more than
    /// the ring can take, as each holds pages until reused.
    spare: Vec<GameSnapshot>,
    /// The inputs each of those ticks ran on, the first `players`.
    used: VecDeque<[TickInput; MAX_PLAYERS as usize]>,
    /// What hashing writes into.
    scratch: Encoder,
    hash_scratch: Vec<u8>,
    /// The last confirmed tick boundary.
    confirmed: u64,
    owed: u64,
    /// This peer's confirmed hashes, by tick, ascending.
    hashes: VecDeque<(u64, u64)>,
    /// Other peers' hashes of ticks not confirmed here yet.
    pending: Vec<(u32, u64, u64)>,
    desyncs: Vec<Desync>,
    stats: SessionStats,
}

impl RollbackSession {
    /// A session over `game`, from its current tick on: every peer starts
    /// its own copy of the same build and seed at the same tick, the first
    /// `input_delay` ticks of every player empty.
    ///
    /// # Errors
    ///
    /// A [`SessionError`] for a configuration out of range or a game whose
    /// input schema has more than 64 actions.
    pub fn new(
        mut game: Scheduler,
        config: SessionConfig,
    ) -> Result<RollbackSession, SessionError> {
        if !(2..=MAX_PLAYERS).contains(&config.players) || config.local >= config.players {
            return Err(SessionError::Config(format!(
                "a session has 2 to {MAX_PLAYERS} players and is one of them, not player {} of {}",
                config.local, config.players
            )));
        }
        if config.max_prediction == 0 || config.hash_interval == 0 {
            return Err(SessionError::Config(
                "a session predicts at least one tick and exchanges hashes".to_owned(),
            ));
        }
        let net = game.vm().module().net();
        if net != NetModel::Rollback {
            return Err(SessionError::Net(net));
        }
        if let Some(plugin) = game
            .plugins()
            .into_iter()
            .find(|p| p.saves != Saves::PerTick)
        {
            return Err(SessionError::Saves {
                plugin: plugin.name,
                saves: plugin.saves,
            });
        }
        if game.saves() != Saves::PerTick {
            return Err(SessionError::Saves {
                plugin: game.world().physics().0,
                saves: game.saves(),
            });
        }
        let actions = super::scheduler::actions(&game);
        if actions > 64 {
            return Err(SessionError::Actions(actions));
        }
        game.set_players(config.players);
        let start = game.clock().tick();
        let track = Track {
            start,
            inputs: vec![TickInput::default(); config.input_delay as usize].into(),
            acked: start,
        };
        Ok(RollbackSession {
            build: game.build(),
            content: game.content(),
            game,
            tracks: vec![track; config.players as usize],
            saved: VecDeque::new(),
            spare: Vec::new(),
            used: VecDeque::new(),
            scratch: Encoder::new(),
            hash_scratch: Vec::new(),
            confirmed: start,
            owed: 0,
            hashes: VecDeque::new(),
            pending: Vec::new(),
            desyncs: Vec::new(),
            stats: SessionStats::default(),
            config,
        })
    }

    /// The game. Its device input is the local player's; the session runs
    /// its ticks, so the host does not step it.
    pub fn game(&self) -> &Scheduler {
        &self.game
    }

    /// The game, to report the local player's device input to.
    pub fn game_mut(&mut self) -> &mut Scheduler {
        &mut self.game
    }

    /// How it plays.
    pub fn config(&self) -> SessionConfig {
        self.config
    }

    /// The last tick boundary every player's input before which is known.
    pub fn confirmed_tick(&self) -> u64 {
        self.confirmed
    }

    /// The snapshot at the last confirmed tick boundary.
    pub fn confirmed_snapshot(&self) -> GameSnapshot {
        match self.saved.front() {
            Some(snapshot) => snapshot.clone(),
            None => self.game.snapshot(),
        }
    }

    /// This peer's hash of the confirmed tick boundary `tick`, while kept.
    pub fn confirmed_hash(&self, tick: u64) -> Option<u64> {
        self.hashes.iter().find(|h| h.0 == tick).map(|h| h.1)
    }

    /// The desyncs found so far.
    pub fn desyncs(&self) -> &[Desync] {
        &self.desyncs
    }

    /// The bytes the rollback ring's revisions hold beyond the live world:
    /// per revision the pages the next one, or the world for the newest, does
    /// not share, and per spare the pages the world does not.
    pub fn ring_bytes(&self) -> usize {
        let world = self.game.world().store();
        let newer = self
            .saved
            .iter()
            .skip(1)
            .map(GameSnapshot::store)
            .chain([&*world]);
        let ring: usize = self
            .saved
            .iter()
            .zip(newer)
            .map(|(s, n)| s.store().unshared_bytes(n))
            .sum();
        let spare: usize = self
            .spare
            .iter()
            .map(|s| s.store().unshared_bytes(&world))
            .sum();
        ring + spare
    }

    /// Keeps `snapshot` for reuse, unless the ring and the spares already
    /// hold as many as the ring can: the prediction window, the snapshot
    /// before it, and one to hash with.
    fn keep_spare(&mut self, snapshot: GameSnapshot) {
        let most = self.config.max_prediction as usize + 2;
        if self.saved.len() + self.spare.len() < most {
            self.spare.push(snapshot);
        }
    }

    /// What it did so far.
    pub fn stats(&self) -> SessionStats {
        self.stats
    }

    /// Runs one frame of `wall_dt` seconds: the ticks the clock owes, as
    /// many as prediction allows, then the presentation.
    pub fn frame(&mut self, wall_dt: f64) -> u32 {
        let owed = self.game.clock_mut().advance(wall_dt);
        let ran = self.advance(owed);
        self.game.present(wall_dt);
        ran
    }

    /// Owes `ticks` more ticks and runs as many owed as prediction allows;
    /// returns those run. What waits runs once inputs arrive, at most
    /// `max_prediction` ticks of it.
    pub fn advance(&mut self, ticks: u32) -> u32 {
        self.owed = (self.owed + u64::from(ticks)).min(u64::from(self.config.max_prediction));
        let mut ran = 0;
        while self.owed > 0 {
            self.confirm();
            if self.game.clock().tick() - self.confirmed >= u64::from(self.config.max_prediction) {
                self.stats.stalls += self.owed;
                break;
            }
            let input = self.game.sample_input();
            self.tracks[self.config.local as usize]
                .inputs
                .push_back(input);
            self.run_tick();
            self.owed -= 1;
            ran += 1;
        }
        self.confirm();
        ran
    }

    /// Runs the current tick on the best inputs known, keeping the snapshot
    /// before it and the inputs it ran on.
    fn run_tick(&mut self) {
        let tick = self.game.clock().tick();
        let mut inputs = [TickInput::default(); MAX_PLAYERS as usize];
        let mut guessed = false;
        for (input, track) in inputs.iter_mut().zip(&self.tracks) {
            let (best, predicted) = track.best(tick);
            self.stats.predicted += u64::from(predicted);
            guessed |= predicted;
            *input = best;
        }
        let players = self.tracks.len();
        if !guessed && tick == self.confirmed {
            // Every input known and nothing unconfirmed before: this tick can
            // never be rolled back, so it keeps no snapshot.
            self.stats.unsaved += 1;
            self.game.step_with(&inputs[..players]);
            // The boundary moves past it now, so the ring stays aligned with
            // the ticks from the confirmed one.
            self.confirm();
            return;
        }
        let snapshot = match self.spare.pop() {
            Some(mut s) => {
                self.game.snapshot_into(&mut s);
                s
            }
            None => self.game.snapshot(),
        };
        self.saved.push_back(snapshot);
        self.game.step_with(&inputs[..players]);
        self.used.push_back(inputs);
    }

    /// The packet for `peer`: every local input it has not acknowledged, the
    /// acknowledgement of its inputs, and recent confirmed hashes.
    ///
    /// # Panics
    ///
    /// If `peer` is this peer or no player of the game.
    pub fn packet_for(&self, peer: u32) -> Vec<u8> {
        let mut enc = Encoder::new();
        self.write_packet_for(peer, &mut enc);
        enc.into_bytes()
    }

    /// Writes [the packet for `peer`](Self::packet_for) after whatever `enc`
    /// holds. An encoder [cleared](Encoder::clear) and written each tick
    /// allocates nothing once it has held the largest packet.
    ///
    /// # Panics
    ///
    /// If `peer` is this peer or no player of the game.
    pub fn write_packet_for(&self, peer: u32, enc: &mut Encoder) {
        assert!(
            peer != self.config.local && peer < self.config.players,
            "player {peer} is no remote player"
        );
        let local = &self.tracks[self.config.local as usize];
        let from = self.tracks[peer as usize].acked.max(local.start);
        let skip = (from - local.start) as usize;
        ProtocolTag::current().encode(enc);
        enc.write_raw(&MAGIC);
        enc.write_u64(self.build);
        enc.write_u64(self.content);
        enc.write_varint(u64::from(self.config.local));
        enc.write_varint(self.tracks[peer as usize].end());
        enc.write_varint(from);
        let inputs = local.inputs.iter().skip(skip).take(PACKET_INPUTS);
        enc.write_varint(inputs.len() as u64);
        for input in inputs {
            enc.write_u64(input.held);
            enc.write_u64(input.pressed);
            enc.write_u64(input.released);
            enc.write_u64(input.axes[0]);
            enc.write_u64(input.axes[1]);
            for word in input.analog_words() {
                enc.write_u64(word);
            }
        }
        let hashes = self.hashes.iter().rev().take(PACKET_HASHES);
        enc.write_varint(hashes.len() as u64);
        for (tick, hash) in hashes {
            enc.write_varint(*tick);
            enc.write_u64(*hash);
        }
    }

    /// Takes a packet from another peer: its new inputs, rolling back and
    /// re-simulating from the first tick one changes; its acknowledgement;
    /// and its hashes, checked against this peer's. The packet names the
    /// player it is from; a transport that knows its sender passes it to
    /// [`receive_from`](Self::receive_from) instead.
    ///
    /// # Errors
    ///
    /// A [`PacketError`] for bytes that are no packet of this game: the
    /// session is left as it was.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), PacketError> {
        self.take_packet(None, bytes)
    }

    /// [Takes a packet](Self::receive) that came from `player`, as the
    /// transport knows its sender: one naming another player is refused, so
    /// a peer cannot feed inputs as another.
    ///
    /// # Errors
    ///
    /// A [`PacketError`] for bytes that are no packet of this game or not
    /// from `player` ([`PacketError::Peer`] with the player it names): the
    /// session is left as it was.
    pub fn receive_from(&mut self, player: u32, bytes: &[u8]) -> Result<(), PacketError> {
        self.take_packet(Some(player), bytes)
    }

    fn take_packet(&mut self, sender: Option<u32>, bytes: &[u8]) -> Result<(), PacketError> {
        let mut dec = Decoder::new(bytes);
        let offset = dec.position();
        if !ProtocolTag::decode(&mut dec)?.is_compatible() || dec.read_raw(MAGIC.len())? != MAGIC {
            return Err(DecodeError::Malformed { offset }.into());
        }
        let build = dec.read_u64()?;
        let content = dec.read_u64()?;
        let from = dec.read_varint()?;
        let ack = dec.read_varint()?;
        let first = dec.read_varint()?;
        let count = dec.read_count(usize::MAX)?;
        if count > PACKET_INPUTS {
            return Err(malformed(&dec).into());
        }
        let inputs = dec.read_raw(count * INPUT_BYTES)?;
        let hash_count = dec.read_count(PACKET_HASHES)?;
        let mut hashes = [(0, 0); PACKET_HASHES];
        for hash in &mut hashes[..hash_count] {
            *hash = (dec.read_varint()?, dec.read_u64()?);
        }
        dec.finish()?;
        if build != self.build {
            return Err(PacketError::Build {
                expected: self.build,
                found: build,
            });
        }
        if content != self.content {
            return Err(PacketError::Content {
                expected: self.content,
                found: content,
            });
        }
        let peer = u32::try_from(from)
            .ok()
            .filter(|&p| p < self.config.players && p != self.config.local)
            .filter(|&p| sender.is_none_or(|s| s == p))
            .ok_or(PacketError::Peer(from.min(u64::from(u32::MAX)) as u32))?;
        let local_end = self.tracks[self.config.local as usize].end();
        let horizon = self.game.clock().tick() + HORIZON;
        let track = &mut self.tracks[peer as usize];
        track.acked = track.acked.max(ack.min(local_end));
        let known = track.end();
        // The inputs from the first this peer lacks on; a packet starting past
        // it leaves a gap and adds none.
        if let Some(skip) = known.checked_sub(first) {
            let skip = usize::try_from(skip).unwrap_or(usize::MAX);
            // Nothing past the horizon: a peer cannot grow the track at will.
            let room = horizon.saturating_sub(known);
            let room = usize::try_from(room).unwrap_or(usize::MAX);
            let new = inputs.as_chunks::<INPUT_BYTES>().0.iter().skip(skip);
            let offered = new.len();
            track.inputs.extend(new.take(room).map(tick_input));
            let dropped = offered.saturating_sub(room) as u64;
            self.stats.dropped += dropped;
        }
        if track.end() > known {
            self.reconcile(peer as usize, known);
        }
        for &(tick, hash) in &hashes[..hash_count] {
            self.check_hash(peer, tick, hash);
        }
        self.confirm();
        Ok(())
    }

    /// Re-simulates from the first tick from `known` on that ran on an input
    /// of `player` other than the best known now.
    fn reconcile(&mut self, player: usize, known: u64) {
        let now = self.game.clock().tick();
        let track = &self.tracks[player];
        let wrong = (known.max(self.confirmed)..now).find(|&tick| {
            let used = &self.used[(tick - self.confirmed) as usize];
            used[player] != track.best(tick).0
        });
        let Some(tick) = wrong else {
            return;
        };
        let at = (tick - self.confirmed) as usize;
        while self.saved.len() > at + 1 {
            let s = self.saved.pop_back().expect("a snapshot past `at`");
            self.keep_spare(s);
        }
        let snapshot = self.saved.pop_back().expect("the snapshot of `at`");
        self.used.truncate(at);
        self.game.restore(&snapshot);
        self.keep_spare(snapshot);
        self.stats.rollbacks += 1;
        for _ in tick..now {
            self.run_tick();
            self.stats.resimulated += 1;
        }
    }

    /// Moves the confirmed boundary up to the first tick some player's input
    /// of is unknown, hashing the confirmed boundaries on the interval.
    fn confirm(&mut self) {
        let now = self.game.clock().tick();
        let known = self.tracks.iter().map(Track::end).min().unwrap_or(now);
        let target = known.min(now);
        while self.confirmed < target {
            if let Some(s) = self.saved.pop_front() {
                self.keep_spare(s);
            }
            self.used.pop_front();
            self.confirmed += 1;
            self.game.world().confirm_tick(self.confirmed);
            if self
                .confirmed
                .is_multiple_of(u64::from(self.config.hash_interval))
            {
                let hash = match self.saved.front() {
                    Some(snapshot) => snapshot.hash_with(&mut self.scratch, &mut self.hash_scratch),
                    None => {
                        let mut s = self.spare.pop().unwrap_or_else(|| self.game.snapshot());
                        self.game.snapshot_into(&mut s);
                        let hash = s.hash_with(&mut self.scratch, &mut self.hash_scratch);
                        self.keep_spare(s);
                        hash
                    }
                };
                self.hashes.push_back((self.confirmed, hash));
                if self.hashes.len() > HASHES_KEPT {
                    self.hashes.pop_front();
                }
                let tick = self.confirmed;
                let mut i = 0;
                while i < self.pending.len() {
                    if self.pending[i].1 == tick {
                        let (peer, _, remote) = self.pending.swap_remove(i);
                        self.compare(peer, tick, hash, remote);
                    } else {
                        i += 1;
                    }
                }
            }
        }
        // What re-simulation and the peers still need.
        let confirmed = self.confirmed;
        let local = self.config.local as usize;
        let acked = (0..self.tracks.len())
            .filter(|&p| p != local)
            .map(|p| self.tracks[p].acked)
            .min()
            .unwrap_or(confirmed);
        for (p, track) in self.tracks.iter_mut().enumerate() {
            let keep = if p == local {
                // A peer that never acknowledges holds no more than the
                // horizon.
                confirmed
                    .min(acked)
                    .max(track.end().saturating_sub(HORIZON))
            } else {
                confirmed
            };
            while track.start < keep && track.inputs.len() > 1 {
                track.inputs.pop_front();
                track.start += 1;
            }
        }
        self.pending.retain(|p| p.1 > confirmed);
        let start = self.tracks[local].start;
        for (p, track) in self.tracks.iter().enumerate() {
            if p != local && track.acked < start {
                self.stats.stalled |= 1 << p;
            }
        }
    }

    /// Checks `peer`'s `hash` of `tick` against this peer's, now or once
    /// confirmed here.
    fn check_hash(&mut self, peer: u32, tick: u64, hash: u64) {
        if let Some(local) = self.confirmed_hash(tick) {
            self.compare(peer, tick, local, hash);
        } else if tick > self.confirmed && tick <= self.game.clock().tick() + HORIZON {
            let mut from_peer = 0;
            for p in &self.pending {
                if p.0 == peer {
                    if p.1 == tick {
                        return;
                    }
                    from_peer += 1;
                }
            }
            if from_peer >= PENDING_PER_PEER {
                self.stats.dropped += 1;
                return;
            }
            self.pending.push((peer, tick, hash));
        } else if tick > self.confirmed {
            self.stats.dropped += 1;
        }
    }

    fn compare(&mut self, peer: u32, tick: u64, local: u64, remote: u64) {
        if local != remote
            && !self
                .desyncs
                .iter()
                .any(|d| d.peer == peer && d.tick == tick)
        {
            if self.desyncs.len() >= DESYNCS_KEPT {
                self.stats.dropped += 1;
                return;
            }
            self.desyncs.push(Desync {
                tick,
                peer,
                local,
                remote,
            });
        }
    }
}

impl fmt::Debug for RollbackSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RollbackSession")
            .field("config", &self.config)
            .field("tick", &self.game.clock().tick())
            .field("confirmed", &self.confirmed)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

/// A packet's input from its [`INPUT_BYTES`] bytes.
fn tick_input(bytes: &[u8; INPUT_BYTES]) -> TickInput {
    let words = bytes.as_chunks::<8>().0;
    let word = |i: usize| u64::from_le_bytes(words[i]);
    let mut input = TickInput {
        held: word(0),
        pressed: word(1),
        released: word(2),
        axes: [word(3), word(4)],
        ..TickInput::default()
    };
    input.set_analog_words([word(5), word(6), word(7)]);
    input
}
