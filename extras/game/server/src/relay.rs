//! A relay: peers that cannot reach each other directly each open a room
//! on it by a code they share, and it forwards what one sends to another.
//! It reads nothing of what it forwards, so a rollback session's peers and
//! a server session's clients and server alike run over it.

use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use crate::server::JoinError;
use crate::wire::{self, Channel, FRAGMENT_HEADER, u64_at};

/// A datagram's tag.
const MAGIC: [u8; 4] = *b"VGR1";
const OPEN: u8 = 1;
const MEMBER: u8 = 2;
const SEND: u8 = 3;
const FROM: u8 = 4;
const FULL: u8 = 5;

/// The most members a room holds.
pub const ROOM_MEMBERS: usize = 16;
/// The most rooms a relay holds.
const ROOMS: usize = 4096;

/// A room's member.
struct Member {
    addr: SocketAddr,
    heard: Instant,
}

/// What a relay counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayStats {
    pub forwarded: u64,
    pub bytes: u64,
    /// Datagrams dropped: malformed, from no member, to none, or that the
    /// socket could not send on.
    pub dropped: u64,
}

/// The relay itself, on a UDP socket.
pub struct Relay {
    socket: UdpSocket,
    rooms: HashMap<u64, Vec<Option<Member>>>,
    timeout: Duration,
    stats: RelayStats,
    buf: Vec<u8>,
}

impl Relay {
    /// A relay on a UDP socket bound to `addr`.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn bind(addr: impl ToSocketAddrs) -> io::Result<Relay> {
        let socket = UdpSocket::bind(addr)?;
        socket.set_nonblocking(true)?;
        Ok(Relay {
            socket,
            rooms: HashMap::new(),
            timeout: Duration::from_secs(30),
            stats: RelayStats::default(),
            buf: vec![0; 2048],
        })
    }

    /// A member not heard from for `timeout` leaves its room; 30 s unless
    /// set.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// # Errors
    ///
    /// The socket's.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn stats(&self) -> RelayStats {
        self.stats
    }

    /// The rooms open.
    pub fn rooms(&self) -> usize {
        self.rooms.len()
    }

    /// Forwards every datagram waiting, then lets members not heard from
    /// go.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn pump(&mut self, now: Instant) -> io::Result<()> {
        let mut buf = std::mem::take(&mut self.buf);
        let mut got = Vec::new();
        wire::drain(&self.socket, &mut buf, |from, d| {
            got.push((from, d.to_vec()))
        })?;
        self.buf = buf;
        for (from, d) in got {
            self.take(from, d, now)?;
        }
        let timeout = self.timeout;
        self.rooms.retain(|_, members| {
            for m in members.iter_mut() {
                if m.as_ref()
                    .is_some_and(|m| now.saturating_duration_since(m.heard) > timeout)
                {
                    *m = None;
                }
            }
            members.iter().any(Option::is_some)
        });
        Ok(())
    }

    fn take(&mut self, from: SocketAddr, mut d: Vec<u8>, now: Instant) -> io::Result<()> {
        let Some(room) = (d.len() >= 13 && d[..4] == MAGIC)
            .then(|| u64_at(&d, 5))
            .flatten()
        else {
            self.stats.dropped += 1;
            return Ok(());
        };
        match d[4] {
            OPEN => {
                if !self.rooms.contains_key(&room) && self.rooms.len() >= ROOMS {
                    return self.answer(from, FULL, room, 0);
                }
                let members = self.rooms.entry(room).or_default();
                let me = match members
                    .iter()
                    .position(|m| m.as_ref().is_some_and(|m| m.addr == from))
                {
                    Some(me) => me,
                    None => match members.iter().position(Option::is_none) {
                        Some(free) => free,
                        None if members.len() < ROOM_MEMBERS => {
                            members.push(None);
                            members.len() - 1
                        }
                        None => return self.answer(from, FULL, room, 0),
                    },
                };
                members[me] = Some(Member {
                    addr: from,
                    heard: now,
                });
                self.answer(from, MEMBER, room, me as u8)
            }
            SEND if d.len() >= 14 => {
                let to = usize::from(d[13]);
                let Some(members) = self.rooms.get_mut(&room) else {
                    self.stats.dropped += 1;
                    return Ok(());
                };
                let Some(me) = members
                    .iter()
                    .position(|m| m.as_ref().is_some_and(|m| m.addr == from))
                else {
                    self.stats.dropped += 1;
                    return Ok(());
                };
                members[me].as_mut().expect("a member").heard = now;
                let Some(Some(target)) = members.get(to) else {
                    self.stats.dropped += 1;
                    return Ok(());
                };
                // The same datagram, now naming its sender.
                d[4] = FROM;
                d[13] = me as u8;
                match self.socket.send_to(&d, target.addr) {
                    Ok(_) => {
                        self.stats.forwarded += 1;
                        self.stats.bytes += d.len() as u64;
                    }
                    // A full buffer, or a member's address that cannot take
                    // it: the datagram is lost, as the network may lose it,
                    // and the relay goes on.
                    Err(_) => self.stats.dropped += 1,
                }
                Ok(())
            }
            _ => {
                self.stats.dropped += 1;
                Ok(())
            }
        }
    }

    fn answer(&mut self, to: SocketAddr, kind: u8, room: u64, me: u8) -> io::Result<()> {
        let mut d = MAGIC.to_vec();
        d.push(kind);
        d.extend_from_slice(&room.to_le_bytes());
        d.push(me);
        if self.socket.send_to(&d, to).is_err() {
            // An answer to an address that cannot take it goes nowhere.
            self.stats.dropped += 1;
        }
        Ok(())
    }

    /// Relays until `stop` says so.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn serve(&mut self, mut stop: impl FnMut(&Relay) -> bool) -> io::Result<()> {
        while !stop(self) {
            self.pump(Instant::now())?;
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

/// A member's link through a [`Relay`]: packets to and from the room's
/// other members by their number.
pub struct RelayLink {
    socket: UdpSocket,
    room: u64,
    me: u8,
    out: Channel,
    /// Each sender's fragments.
    from: Vec<Channel>,
    buf: Vec<u8>,
    last_sent: Instant,
}

impl RelayLink {
    /// Opens `room` on the relay at `relay`, asking again every 100 ms until
    /// `timeout`.
    ///
    /// # Errors
    ///
    /// A full room or relay ([`JoinError::Full`]), no answer, or the
    /// socket's.
    pub fn open(
        relay: impl ToSocketAddrs,
        room: u64,
        timeout: Duration,
    ) -> Result<RelayLink, JoinError> {
        let relay = relay
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))?;
        let any: SocketAddr = if relay.is_ipv4() {
            "0.0.0.0:0".parse().expect("an address")
        } else {
            "[::]:0".parse().expect("an address")
        };
        let socket = UdpSocket::bind(any)?;
        socket.connect(relay)?;
        let mut ask = MAGIC.to_vec();
        ask.push(OPEN);
        ask.extend_from_slice(&room.to_le_bytes());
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
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    std::thread::sleep(left.min(Duration::from_millis(100)));
                    continue;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let d = &buf[..n];
            if n < 14 || d[..4] != MAGIC || u64_at(d, 5) != Some(room) {
                continue;
            }
            match d[4] {
                MEMBER => {
                    socket.set_read_timeout(None)?;
                    socket.set_nonblocking(true)?;
                    return Ok(RelayLink {
                        socket,
                        room,
                        me: d[13],
                        out: Channel::default(),
                        from: (0..ROOM_MEMBERS).map(|_| Channel::default()).collect(),
                        buf,
                        last_sent: Instant::now(),
                    });
                }
                FULL => return Err(JoinError::Full),
                _ => {}
            }
        }
    }

    /// Its number in the room: the order it opened the room in.
    pub fn me(&self) -> u8 {
        self.me
    }

    /// Sends `packet` to member `to`.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn send_to(&mut self, to: u8, packet: &[u8]) -> io::Result<()> {
        let mut prefix = MAGIC.to_vec();
        prefix.push(SEND);
        prefix.extend_from_slice(&self.room.to_le_bytes());
        prefix.push(to);
        self.out.send(&self.socket, None, &prefix, packet)?;
        self.last_sent = Instant::now();
        Ok(())
    }

    /// Tells the relay it is still there when it has sent nothing for a
    /// second, so a member that only listens keeps its place.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn keep_alive(&mut self) -> io::Result<()> {
        if self.last_sent.elapsed() < Duration::from_secs(1) {
            return Ok(());
        }
        let mut ask = MAGIC.to_vec();
        ask.push(OPEN);
        ask.extend_from_slice(&self.room.to_le_bytes());
        self.socket.send(&ask)?;
        self.last_sent = Instant::now();
        Ok(())
    }

    /// Every packet that arrived, with its sender.
    ///
    /// # Errors
    ///
    /// The socket's.
    pub fn receive(&mut self) -> io::Result<Vec<(u8, Vec<u8>)>> {
        let mut got = Vec::new();
        let (from, room) = (&mut self.from, self.room);
        wire::drain(&self.socket, &mut self.buf, |_, d| {
            if d.len() < 14 + FRAGMENT_HEADER
                || d[..4] != MAGIC
                || d[4] != FROM
                || u64_at(d, 5) != Some(room)
            {
                return;
            }
            let sender = d[13];
            if let Some(packet) = from
                .get_mut(usize::from(sender))
                .and_then(|c| c.take(&d[14..]))
            {
                got.push((sender, packet));
            }
        })?;
        Ok(got)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_the_socket_cannot_send_to_stops_no_relaying() {
        let mut relay = Relay::bind("127.0.0.1:0").unwrap();
        let now = Instant::now();
        let from: SocketAddr = "127.0.0.1:1".parse().unwrap();
        // An address of another family: every send to it fails.
        let unreachable: SocketAddr = "[::1]:9".parse().unwrap();
        relay.rooms.insert(
            7,
            vec![
                Some(Member {
                    addr: from,
                    heard: now,
                }),
                Some(Member {
                    addr: unreachable,
                    heard: now,
                }),
            ],
        );
        let mut d = MAGIC.to_vec();
        d.push(SEND);
        d.extend_from_slice(&7u64.to_le_bytes());
        d.push(1);
        d.extend_from_slice(b"state");
        relay.take(from, d, now).unwrap();
        relay.answer(unreachable, MEMBER, 7, 1).unwrap();
        assert_eq!(relay.stats().forwarded, 0);
        assert_eq!(relay.stats().dropped, 2);
    }
}
