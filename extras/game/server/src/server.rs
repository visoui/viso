//! The dedicated server and its clients over UDP.
//!
//! A client joins by sending its build and content hashes; the server
//! answers a first ask with a cookie of the address it came from, and
//! seats a client asking again with that cookie at the first free player,
//! or at its own seat again when it joined before: an ask from a forged
//! address seats nothing, so no state is sent to an address that did not
//! ask, and no answer outweighs its ask. From then on the server carries
//! the session's packets between them, cut into fragments a datagram each;
//! a client's packets and its leave carry the nonce it joined with, so one
//! forged from its address moves nothing.
//! A client not heard from for the timeout loses its seat; a packet that
//! cannot go to one client (too large, or its address unreachable) is
//! counted and skipped, never stopping the server.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use viso_game::{ClientSession, ServerSession};

use crate::wire::{self, Channel, FRAGMENT_HEADER, u32_at, u64_at};

/// A datagram's tag.
const MAGIC: [u8; 4] = *b"VGS1";
const JOIN: u8 = 1;
const SEAT: u8 = 2;
const REFUSE: u8 = 3;
const DATA: u8 = 4;
const LEAVE: u8 = 5;
const CHALLENGE: u8 = 6;

/// How long a join cookie holds: from its window to the end of the next.
const COOKIE_WINDOW: Duration = Duration::from_secs(30);
/// The bytes of the nonce a client's packets and leave begin with.
const NONCE: usize = 8;

/// Why a server refused a client.
const FULL: u8 = 1;
const OTHER_BUILD: u8 = 2;

/// What a transport counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TransportStats {
    pub datagrams_in: u64,
    pub datagrams_out: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// Datagrams or packets dropped as not this game's or malformed.
    pub dropped: u64,
    /// Packets that could not go to a client, skipped.
    pub unsent: u64,
}

/// A seated client.
struct Peer {
    addr: SocketAddr,
    nonce: u64,
    heard: Instant,
    channel: Channel,
}

/// A [`ServerSession`] served over a UDP socket.
pub struct GameServer {
    socket: UdpSocket,
    session: ServerSession,
    peers: Vec<Option<Peer>>,
    timeout: Duration,
    /// When ticks were last run, and the time owed since.
    last: Option<Instant>,
    owed: Duration,
    stats: TransportStats,
    buf: Vec<u8>,
    /// The key the join cookies are made with, and when they began.
    secret: RandomState,
    opened: Instant,
}

impl GameServer {
    /// Serves `session` on a UDP socket bound to `addr`.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn bind(addr: impl ToSocketAddrs, session: ServerSession) -> io::Result<GameServer> {
        let socket = UdpSocket::bind(addr)?;
        socket.set_nonblocking(true)?;
        let players = session.config().players as usize;
        Ok(GameServer {
            socket,
            session,
            peers: (0..players).map(|_| None).collect(),
            timeout: Duration::from_secs(10),
            last: None,
            owed: Duration::ZERO,
            stats: TransportStats::default(),
            buf: vec![0; 2048],
            secret: RandomState::new(),
            opened: Instant::now(),
        })
    }

    /// The cookie of an ask from `from` with `nonce`, `back` windows ago.
    fn cookie(&self, from: SocketAddr, nonce: u64, now: Instant, back: u64) -> u64 {
        let window = now.saturating_duration_since(self.opened).as_secs() / COOKIE_WINDOW.as_secs();
        self.secret
            .hash_one((from, nonce, window.saturating_sub(back)))
    }

    /// A client not heard from for `timeout` loses its seat; 10 s unless set.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// # Errors
    ///
    /// The socket's.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn session(&self) -> &ServerSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut ServerSession {
        &mut self.session
    }

    pub fn stats(&self) -> TransportStats {
        self.stats
    }

    /// The players with a client seated.
    pub fn seated(&self) -> impl Iterator<Item = u32> + '_ {
        self.peers
            .iter()
            .enumerate()
            .filter(|(_, p)| p.is_some())
            .map(|(i, _)| i as u32)
    }

    /// Takes every datagram waiting: joins, leaves and the clients' packets.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn receive(&mut self, now: Instant) -> io::Result<()> {
        let mut buf = std::mem::take(&mut self.buf);
        let mut got = Vec::new();
        wire::drain(&self.socket, &mut buf, |from, d| {
            got.push((from, d.to_vec()))
        })?;
        self.buf = buf;
        for (from, datagram) in got {
            self.stats.datagrams_in += 1;
            self.stats.bytes_in += datagram.len() as u64;
            self.take(from, &datagram, now)?;
        }
        for peer in &mut self.peers {
            if peer
                .as_ref()
                .is_some_and(|p| now.saturating_duration_since(p.heard) > self.timeout)
            {
                *peer = None;
            }
        }
        Ok(())
    }

    fn take(&mut self, from: SocketAddr, datagram: &[u8], now: Instant) -> io::Result<()> {
        if datagram.len() < 5 || datagram[..4] != MAGIC {
            self.stats.dropped += 1;
            return Ok(());
        }
        let body = &datagram[5..];
        let seat = self
            .peers
            .iter()
            .position(|p| p.as_ref().is_some_and(|p| p.addr == from));
        // The seat at that address, when the datagram names the nonce its
        // client joined with.
        let owner = seat.filter(|&s| {
            self.peers[s]
                .as_ref()
                .is_some_and(|p| u64_at(body, 0) == Some(p.nonce))
        });
        match datagram[4] {
            JOIN => {
                let (Some(nonce), Some(build), Some(content)) =
                    (u64_at(body, 0), u64_at(body, 8), u64_at(body, 16))
                else {
                    self.stats.dropped += 1;
                    return Ok(());
                };
                let game = self.session.game();
                if build != game.build() || content != game.content() {
                    return self.reply(from, REFUSE, nonce, &[OTHER_BUILD]);
                }
                // Seated only once the address proves it hears the server.
                let cookie = u64_at(body, 24);
                if !cookie
                    .is_some_and(|c| (0..2).any(|back| self.cookie(from, nonce, now, back) == c))
                {
                    let cookie = self.cookie(from, nonce, now, 0);
                    return self.reply(from, CHALLENGE, nonce, &cookie.to_le_bytes());
                }
                let player = match seat {
                    // The same client asking again, its answer lost.
                    Some(s) if self.peers[s].as_ref().is_some_and(|p| p.nonce == nonce) => s,
                    _ => {
                        if let Some(s) = seat {
                            self.peers[s] = None;
                        }
                        let Some(free) = self.peers.iter().position(Option::is_none) else {
                            return self.reply(from, REFUSE, nonce, &[FULL]);
                        };
                        self.session.rejoin(free as u32);
                        self.peers[free] = Some(Peer {
                            addr: from,
                            nonce,
                            heard: now,
                            channel: Channel::default(),
                        });
                        free
                    }
                };
                let players = self.peers.len() as u32;
                let mut tail = [0u8; 8];
                tail[..4].copy_from_slice(&(player as u32).to_le_bytes());
                tail[4..].copy_from_slice(&players.to_le_bytes());
                self.reply(from, SEAT, nonce, &tail)
            }
            DATA if body.len() >= NONCE + FRAGMENT_HEADER => {
                let Some(s) = owner else {
                    self.stats.dropped += 1;
                    return Ok(());
                };
                let peer = self.peers[s].as_mut().expect("seated");
                peer.heard = now;
                if let Some(packet) = peer.channel.take(&body[NONCE..])
                    && self.session.receive(s as u32, &packet).is_err()
                {
                    self.stats.dropped += 1;
                }
                Ok(())
            }
            LEAVE => {
                if let Some(s) = owner {
                    self.peers[s] = None;
                }
                Ok(())
            }
            _ => {
                self.stats.dropped += 1;
                Ok(())
            }
        }
    }

    fn reply(&mut self, to: SocketAddr, kind: u8, nonce: u64, tail: &[u8]) -> io::Result<()> {
        let mut d = Vec::with_capacity(13 + tail.len());
        d.extend_from_slice(&MAGIC);
        d.push(kind);
        d.extend_from_slice(&nonce.to_le_bytes());
        d.extend_from_slice(tail);
        self.count_out(d.len(), 1);
        if self.socket.send_to(&d, to).is_err() {
            // An answer to an address that cannot take it goes nowhere.
            self.stats.unsent += 1;
        }
        Ok(())
    }

    fn count_out(&mut self, bytes: usize, datagrams: usize) {
        self.stats.datagrams_out += datagrams as u64;
        self.stats.bytes_out += bytes as u64;
    }

    /// Takes what arrived, runs one tick, and on a sending tick sends each
    /// seated client its packet.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn step(&mut self, now: Instant) -> io::Result<()> {
        self.receive(now)?;
        self.session.advance(1);
        let every = u64::from(self.session.config().send_every);
        if self.session.tick().is_multiple_of(every) {
            let prefix = [MAGIC[0], MAGIC[1], MAGIC[2], MAGIC[3], DATA];
            for s in 0..self.peers.len() {
                let Some(peer) = self.peers[s].as_mut() else {
                    continue;
                };
                let packet = self.session.packet_for(s as u32);
                match peer
                    .channel
                    .send(&self.socket, Some(peer.addr), &prefix, &packet)
                {
                    Ok(sent) => {
                        self.count_out(
                            packet.len() + sent * (prefix.len() + FRAGMENT_HEADER),
                            sent,
                        );
                    }
                    // Too large, or the client's address unreachable: that
                    // client misses this state, the rest get theirs.
                    Err(_) => self.stats.unsent += 1,
                }
            }
        }
        Ok(())
    }

    /// Runs the ticks due at the game's fixed rate since the last poll, at
    /// most `catch_up`; returns those run.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn poll(&mut self, now: Instant, catch_up: u32) -> io::Result<u32> {
        let dt = Duration::from_secs_f64(self.session.game().clock().fixed_dt());
        let last = *self.last.get_or_insert(now);
        self.owed += now.saturating_duration_since(last);
        self.last = Some(now);
        let mut run = 0;
        while self.owed >= dt && run < catch_up {
            self.owed -= dt;
            self.step(now)?;
            run += 1;
        }
        if run == catch_up {
            // Behind beyond catching up: the time is dropped, not owed.
            self.owed = self.owed.min(dt);
        }
        if run == 0 {
            self.receive(now)?;
        }
        Ok(run)
    }

    /// Serves at the game's rate until `stop` says so, sleeping between
    /// ticks.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn serve(&mut self, mut stop: impl FnMut(&GameServer) -> bool) -> io::Result<()> {
        let dt = Duration::from_secs_f64(self.session.game().clock().fixed_dt());
        while !stop(self) {
            self.poll(Instant::now(), 8)?;
            let wait = dt.saturating_sub(self.owed);
            std::thread::sleep(wait.min(Duration::from_millis(2)));
        }
        Ok(())
    }
}

/// Why a client could not join.
#[derive(Debug)]
pub enum JoinError {
    Io(io::Error),
    /// Every seat is taken.
    Full,
    /// The server runs another build or level.
    OtherBuild,
    /// No answer within the time given.
    TimedOut,
}

impl From<io::Error> for JoinError {
    fn from(e: io::Error) -> JoinError {
        JoinError::Io(e)
    }
}

impl core::fmt::Display for JoinError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            JoinError::Io(e) => write!(f, "{e}"),
            JoinError::Full => f.write_str("the server has no free seat"),
            JoinError::OtherBuild => f.write_str("the server runs another build or level"),
            JoinError::TimedOut => f.write_str("the server did not answer"),
        }
    }
}

impl std::error::Error for JoinError {}

/// A client's link to a [`GameServer`].
pub struct GameClient {
    socket: UdpSocket,
    /// The nonce it joined with, which its packets and leave carry.
    nonce: u64,
    seat: u32,
    players: u32,
    channel: Channel,
    stats: TransportStats,
    buf: Vec<u8>,
}

impl GameClient {
    /// Joins the server at `server` with the client's build and content
    /// hashes (its game's [`build`](viso_game::Scheduler::build) and
    /// [`content`](viso_game::Scheduler::content)), asking again every
    /// 100 ms until `timeout`.
    ///
    /// # Errors
    ///
    /// A refusal, no answer, or the socket's.
    pub fn join(
        server: impl ToSocketAddrs,
        build: u64,
        content: u64,
        timeout: Duration,
    ) -> Result<GameClient, JoinError> {
        let server = server
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))?;
        let any: SocketAddr = if server.is_ipv4() {
            "0.0.0.0:0".parse().expect("an address")
        } else {
            "[::]:0".parse().expect("an address")
        };
        let socket = UdpSocket::bind(any)?;
        socket.connect(server)?;
        let nonce = wire::nonce(&socket);
        let mut ask = Vec::with_capacity(37);
        ask.extend_from_slice(&MAGIC);
        ask.push(JOIN);
        for v in [nonce, build, content] {
            ask.extend_from_slice(&v.to_le_bytes());
        }
        let until = Instant::now() + timeout;
        let mut buf = vec![0u8; 2048];
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(JoinError::TimedOut);
            }
            socket.send(&ask)?;
            socket.set_read_timeout(Some(left.min(Duration::from_millis(100))))?;
            let n = match socket.recv(&mut buf) {
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    // Nothing yet, or no server up yet: ask again.
                    if e.kind() != io::ErrorKind::WouldBlock && e.kind() != io::ErrorKind::TimedOut
                    {
                        std::thread::sleep(left.min(Duration::from_millis(100)));
                    }
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let d = &buf[..n];
            if n < 13 || d[..4] != MAGIC || u64_at(d, 5) != Some(nonce) {
                continue;
            }
            match d[4] {
                // The server's cookie: asked again with it.
                CHALLENGE => {
                    let Some(cookie) = u64_at(d, 13) else {
                        continue;
                    };
                    ask.truncate(29);
                    ask.extend_from_slice(&cookie.to_le_bytes());
                    continue;
                }
                SEAT => {
                    let (Some(seat), Some(players)) = (u32_at(d, 13), u32_at(d, 17)) else {
                        continue;
                    };
                    socket.set_read_timeout(None)?;
                    socket.set_nonblocking(true)?;
                    return Ok(GameClient {
                        socket,
                        nonce,
                        seat,
                        players,
                        channel: Channel::default(),
                        stats: TransportStats::default(),
                        buf,
                    });
                }
                REFUSE => {
                    return Err(match d.get(13) {
                        Some(&FULL) => JoinError::Full,
                        _ => JoinError::OtherBuild,
                    });
                }
                _ => {}
            }
        }
    }

    /// The player it was seated as: the `local` of its
    /// [`ClientConfig`](viso_game::ClientConfig).
    pub fn seat(&self) -> u32 {
        self.seat
    }

    /// The players of the game.
    pub fn players(&self) -> u32 {
        self.players
    }

    pub fn stats(&self) -> TransportStats {
        self.stats
    }

    /// Sends `session`'s packet.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn send(&mut self, session: &ClientSession) -> io::Result<()> {
        let packet = session.packet();
        let mut prefix = [0u8; 5 + NONCE];
        prefix[..4].copy_from_slice(&MAGIC);
        prefix[4] = DATA;
        prefix[5..].copy_from_slice(&self.nonce.to_le_bytes());
        let sent = self.channel.send(&self.socket, None, &prefix, &packet)?;
        self.stats.datagrams_out += sent as u64;
        self.stats.bytes_out += (packet.len() + sent * (prefix.len() + FRAGMENT_HEADER)) as u64;
        Ok(())
    }

    /// Hands `session` every packet that arrived; returns how many.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn receive(&mut self, session: &mut ClientSession) -> io::Result<u32> {
        let mut got = 0;
        let (channel, stats) = (&mut self.channel, &mut self.stats);
        wire::drain(&self.socket, &mut self.buf, |_, d| {
            stats.datagrams_in += 1;
            stats.bytes_in += d.len() as u64;
            if d.len() < 5 || d[..4] != MAGIC || d[4] != DATA {
                stats.dropped += 1;
                return;
            }
            if let Some(packet) = channel.take(&d[5..]) {
                if session.receive(&packet).is_ok() {
                    got += 1;
                } else {
                    stats.dropped += 1;
                }
            }
        })?;
        Ok(got)
    }

    /// Gives up the seat.
    pub fn leave(self) {
        let mut d = MAGIC.to_vec();
        d.push(LEAVE);
        d.extend_from_slice(&self.nonce.to_le_bytes());
        let _ = self.socket.send(&d);
    }
}
