//! Datagrams: a packet of any length cut into fragments that each fit one
//! datagram, and put back together on the other side.

use std::io;
use std::net::{SocketAddr, UdpSocket};

/// The most bytes of a packet one datagram carries, leaving room for the
/// headers under a 1280-byte path.
pub(crate) const CHUNK: usize = 1100;
/// The longest packet sent: a state of a large world as a whole.
pub(crate) const MAX_PACKET: usize = CHUNK * 4096;
/// The packets a channel puts together at once, for reordering.
const PENDING: usize = 4;

/// A packet being put back together.
struct Partial {
    seq: u32,
    parts: Vec<Option<Vec<u8>>>,
    got: usize,
}

/// One side's numbering of the packets it sends and the fragments it has
/// of those it receives.
#[derive(Default)]
pub(crate) struct Channel {
    next: u32,
    pending: Vec<Partial>,
}

/// A fragment's header: the packet's number, the fragment's place and the
/// fragments there are.
pub(crate) const FRAGMENT_HEADER: usize = 8;

impl Channel {
    /// Writes `packet` as fragments, each `prefix` then its header and part,
    /// to `to` (or the socket's peer). Returns the datagrams sent.
    pub(crate) fn send(
        &mut self,
        socket: &UdpSocket,
        to: Option<SocketAddr>,
        prefix: &[u8],
        packet: &[u8],
    ) -> io::Result<usize> {
        if packet.len() > MAX_PACKET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a packet of {} bytes, more than {MAX_PACKET}", packet.len()),
            ));
        }
        let seq = self.next;
        self.next = self.next.wrapping_add(1);
        let count = packet.len().div_ceil(CHUNK).max(1);
        let mut datagram = Vec::with_capacity(prefix.len() + FRAGMENT_HEADER + CHUNK);
        for index in 0..count {
            let part = &packet[index * CHUNK..((index + 1) * CHUNK).min(packet.len())];
            datagram.clear();
            datagram.extend_from_slice(prefix);
            datagram.extend_from_slice(&seq.to_le_bytes());
            datagram.extend_from_slice(&(index as u16).to_le_bytes());
            datagram.extend_from_slice(&(count as u16).to_le_bytes());
            datagram.extend_from_slice(part);
            let sent = match to {
                Some(addr) => socket.send_to(&datagram, addr),
                None => socket.send(&datagram),
            };
            match sent {
                Ok(_) => {}
                // A full buffer loses the datagram, as the network may.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        Ok(count)
    }

    /// Takes a fragment (its header and part); the packet, once it has them
    /// all. A malformed fragment is dropped.
    pub(crate) fn take(&mut self, fragment: &[u8]) -> Option<Vec<u8>> {
        let (header, part) = fragment.split_at_checked(FRAGMENT_HEADER)?;
        let seq = u32::from_le_bytes(header[..4].try_into().ok()?);
        let index = usize::from(u16::from_le_bytes(header[4..6].try_into().ok()?));
        let count = usize::from(u16::from_le_bytes(header[6..8].try_into().ok()?));
        if count == 0 || index >= count || count * CHUNK > MAX_PACKET {
            return None;
        }
        if count == 1 {
            return Some(part.to_vec());
        }
        let at = match self.pending.iter().position(|p| p.seq == seq) {
            Some(at) => at,
            None => {
                if self.pending.len() == PENDING {
                    // The oldest goes: a later state supersedes it.
                    let oldest = (0..PENDING)
                        .max_by_key(|&i| seq.wrapping_sub(self.pending[i].seq))
                        .unwrap_or(0);
                    self.pending.swap_remove(oldest);
                }
                self.pending.push(Partial {
                    seq,
                    parts: vec![None; count],
                    got: 0,
                });
                self.pending.len() - 1
            }
        };
        let p = &mut self.pending[at];
        if p.parts.len() != count {
            self.pending.swap_remove(at);
            return None;
        }
        if p.parts[index].is_none() {
            p.parts[index] = Some(part.to_vec());
            p.got += 1;
        }
        if p.got < count {
            return None;
        }
        let p = self.pending.swap_remove(at);
        Some(p.parts.into_iter().flatten().flatten().collect())
    }
}

/// Reads a little-endian integer `N` bytes wide at `at`.
pub(crate) fn read<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at + N)?.try_into().ok()
}

pub(crate) fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    read::<8>(bytes, at).map(u64::from_le_bytes)
}

pub(crate) fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    read::<4>(bytes, at).map(u32::from_le_bytes)
}

/// A number no other client picks at the same moment: the time and the
/// socket's port mixed.
pub(crate) fn nonce(socket: &UdpSocket) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let port = socket.local_addr().map_or(0, |a| u64::from(a.port()));
    let mut x = nanos ^ (port << 48) ^ 0x9e37_79b9_7f4a_7c15;
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x
}

/// Every datagram waiting on `socket`, with its sender, into `out`.
pub(crate) fn drain(
    socket: &UdpSocket,
    buf: &mut [u8],
    mut each: impl FnMut(SocketAddr, &[u8]),
) -> io::Result<()> {
    loop {
        match socket.recv_from(buf) {
            Ok((n, from)) => each(from, &buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            // A port the last send reached was closed (Windows reports it
            // on the next receive): nothing to read from it.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_comes_back_from_its_fragments_in_any_order() {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        b.set_nonblocking(true).unwrap();
        let packet: Vec<u8> = (0..5000u32).map(|i| (i * 7 + i / 300) as u8).collect();
        let mut out = Channel::default();
        assert_eq!(
            out.send(&a, Some(b.local_addr().unwrap()), b"P", &packet)
                .unwrap(),
            5
        );
        out.send(&a, Some(b.local_addr().unwrap()), b"P", &[])
            .unwrap();
        let mut frags = Vec::new();
        let mut buf = [0u8; 2048];
        while frags.len() < 6 {
            drain(&b, &mut buf, |_, d| frags.push(d[1..].to_vec())).unwrap();
        }
        frags.swap(0, 3);
        frags.swap(1, 4);
        let mut back = Channel::default();
        let got: Vec<Vec<u8>> = frags.iter().filter_map(|f| back.take(f)).collect();
        assert_eq!(got.len(), 2);
        assert!(got.contains(&packet) && got.contains(&Vec::new()));
        assert!(
            back.take(&[0, 0, 0, 0, 3, 0, 2, 0]).is_none(),
            "out of range"
        );
        assert!(back.take(&[1, 2]).is_none(), "short");
    }
}
