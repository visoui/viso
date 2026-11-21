//! An Opus packet's table-of-contents byte and its framing: one frame, two
//! of equal or of differing sizes, or up to 48 with optional padding.

/// The coding mode of a packet's frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Silk,
    Hybrid,
    Celt,
}

/// The audio bandwidth a packet codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bandwidth {
    /// 4 kHz.
    Narrow,
    /// 6 kHz.
    Medium,
    /// 8 kHz.
    Wide,
    /// 12 kHz.
    SuperWide,
    /// 20 kHz.
    Full,
}

/// The table-of-contents byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toc {
    /// The configuration number, 0 to 31.
    pub config: u8,
    pub stereo: bool,
    /// The framing code, 0 to 3.
    pub code: u8,
}

impl Toc {
    pub fn new(byte: u8) -> Toc {
        Toc {
            config: byte >> 3,
            stereo: byte & 0x4 != 0,
            code: byte & 0x3,
        }
    }

    pub fn mode(self) -> Mode {
        match self.config {
            0..=11 => Mode::Silk,
            12..=15 => Mode::Hybrid,
            _ => Mode::Celt,
        }
    }

    pub fn bandwidth(self) -> Bandwidth {
        match self.config {
            0..=3 => Bandwidth::Narrow,
            4..=7 => Bandwidth::Medium,
            8..=11 => Bandwidth::Wide,
            12..=13 => Bandwidth::SuperWide,
            14..=15 => Bandwidth::Full,
            16..=19 => Bandwidth::Narrow,
            20..=23 => Bandwidth::Wide,
            24..=27 => Bandwidth::SuperWide,
            _ => Bandwidth::Full,
        }
    }

    /// The samples one frame lasts at 48 kHz.
    pub fn frame_samples(self) -> usize {
        match self.config {
            0..=11 => [480, 960, 1920, 2880][usize::from(self.config & 3)],
            12..=15 => [480, 960][usize::from(self.config & 1)],
            _ => 120 << (self.config & 3),
        }
    }

    pub fn channels(self) -> usize {
        if self.stereo { 2 } else { 1 }
    }
}

/// The most frames a packet holds.
pub const MAX_FRAMES: usize = 48;
/// The most samples a packet lasts at 48 kHz: 120 ms.
pub const MAX_PACKET_SAMPLES: usize = 5760;
/// The longest frame.
const MAX_FRAME_BYTES: usize = 1275;

/// Why a packet does not parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPacket;

/// One parsed packet: its TOC and where each frame's bytes lie.
#[derive(Debug, Clone, Copy)]
pub struct Frames {
    pub toc: Toc,
    pub count: usize,
    /// Each frame's `(offset, len)` in the packet.
    pub frames: [(usize, usize); MAX_FRAMES],
    /// The bytes the packet takes, which for self-delimited framing ends
    /// before the end of the data.
    pub len: usize,
}

impl Frames {
    /// The samples the packet lasts at 48 kHz.
    pub fn samples(&self) -> usize {
        self.count * self.toc.frame_samples()
    }
}

/// The samples a packet lasts at 48 kHz, from its first two bytes alone;
/// `None` for an empty packet or one past 120 ms.
pub fn duration(data: &[u8]) -> Option<usize> {
    let toc = Toc::new(*data.first()?);
    let count = match toc.code {
        0 => 1,
        1 | 2 => 2,
        _ => usize::from(*data.get(1)? & 0x3f),
    };
    let n = count * toc.frame_samples();
    (count > 0 && n <= MAX_PACKET_SAMPLES).then_some(n)
}

/// A frame length: one byte below 252, else two.
fn parse_size(data: &[u8]) -> Option<(usize, usize)> {
    let &b0 = data.first()?;
    if b0 < 252 {
        Some((usize::from(b0), 1))
    } else {
        let &b1 = data.get(1)?;
        Some((4 * usize::from(b1) + usize::from(b0), 2))
    }
}

/// Splits `data` into its frames. A self-delimited packet, as every stream
/// but the last of a multistream packet is, also codes its last frame's
/// length.
pub fn parse(data: &[u8], self_delimited: bool) -> Result<Frames, BadPacket> {
    let &toc_byte = data.first().ok_or(BadPacket)?;
    let toc = Toc::new(toc_byte);
    let mut at = 1usize;
    let mut len = data.len() - 1;
    let mut sizes = [0usize; MAX_FRAMES];
    let mut last_size = len;
    let mut cbr = false;
    let count;
    match toc.code {
        0 => count = 1,
        1 => {
            count = 2;
            cbr = true;
            if !self_delimited {
                if len & 1 != 0 {
                    return Err(BadPacket);
                }
                last_size = len / 2;
                sizes[0] = last_size;
            }
        }
        2 => {
            count = 2;
            let (size, bytes) = parse_size(&data[at..]).ok_or(BadPacket)?;
            len -= bytes;
            if size > len {
                return Err(BadPacket);
            }
            sizes[0] = size;
            at += bytes;
            last_size = len - size;
        }
        _ => {
            if len < 1 {
                return Err(BadPacket);
            }
            let ch = data[at];
            at += 1;
            len -= 1;
            count = usize::from(ch & 0x3f);
            if count == 0 || toc.frame_samples() * count > MAX_PACKET_SAMPLES {
                return Err(BadPacket);
            }
            if ch & 0x40 != 0 {
                loop {
                    if len == 0 {
                        return Err(BadPacket);
                    }
                    let p = data[at];
                    at += 1;
                    len -= 1;
                    let pad = if p == 255 { 254 } else { usize::from(p) };
                    len = len.checked_sub(pad).ok_or(BadPacket)?;
                    if p != 255 {
                        break;
                    }
                }
            }
            cbr = ch & 0x80 == 0;
            if !cbr {
                last_size = len;
                for size in sizes.iter_mut().take(count - 1) {
                    let (s, bytes) = parse_size(&data[at..at + len]).ok_or(BadPacket)?;
                    len -= bytes;
                    if s > len {
                        return Err(BadPacket);
                    }
                    *size = s;
                    at += bytes;
                    last_size = last_size.checked_sub(bytes + s).ok_or(BadPacket)?;
                }
            } else if !self_delimited {
                last_size = len / count;
                if last_size * count != len {
                    return Err(BadPacket);
                }
                for size in sizes.iter_mut().take(count - 1) {
                    *size = last_size;
                }
            }
        }
    }
    if self_delimited {
        let (s, bytes) = parse_size(&data[at..at + len]).ok_or(BadPacket)?;
        len -= bytes;
        if s > len {
            return Err(BadPacket);
        }
        at += bytes;
        sizes[count - 1] = s;
        if cbr {
            if s * count > len {
                return Err(BadPacket);
            }
            for size in sizes.iter_mut().take(count - 1) {
                *size = s;
            }
        } else if s > last_size {
            return Err(BadPacket);
        }
    } else {
        if last_size > MAX_FRAME_BYTES {
            return Err(BadPacket);
        }
        sizes[count - 1] = last_size;
    }
    let mut frames = [(0usize, 0usize); MAX_FRAMES];
    for (slot, &size) in frames.iter_mut().zip(&sizes).take(count) {
        if size > MAX_FRAME_BYTES || at + size > data.len() {
            return Err(BadPacket);
        }
        *slot = (at, size);
        at += size;
    }
    Ok(Frames {
        toc,
        count,
        frames,
        len: if self_delimited { at } else { data.len() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn the_toc_byte_names_mode_bandwidth_and_duration() {
        // Every configuration, from the table of the format.
        let expect: [(Mode, Bandwidth, usize); 32] = [
            (Mode::Silk, Bandwidth::Narrow, 480),
            (Mode::Silk, Bandwidth::Narrow, 960),
            (Mode::Silk, Bandwidth::Narrow, 1920),
            (Mode::Silk, Bandwidth::Narrow, 2880),
            (Mode::Silk, Bandwidth::Medium, 480),
            (Mode::Silk, Bandwidth::Medium, 960),
            (Mode::Silk, Bandwidth::Medium, 1920),
            (Mode::Silk, Bandwidth::Medium, 2880),
            (Mode::Silk, Bandwidth::Wide, 480),
            (Mode::Silk, Bandwidth::Wide, 960),
            (Mode::Silk, Bandwidth::Wide, 1920),
            (Mode::Silk, Bandwidth::Wide, 2880),
            (Mode::Hybrid, Bandwidth::SuperWide, 480),
            (Mode::Hybrid, Bandwidth::SuperWide, 960),
            (Mode::Hybrid, Bandwidth::Full, 480),
            (Mode::Hybrid, Bandwidth::Full, 960),
            (Mode::Celt, Bandwidth::Narrow, 120),
            (Mode::Celt, Bandwidth::Narrow, 240),
            (Mode::Celt, Bandwidth::Narrow, 480),
            (Mode::Celt, Bandwidth::Narrow, 960),
            (Mode::Celt, Bandwidth::Wide, 120),
            (Mode::Celt, Bandwidth::Wide, 240),
            (Mode::Celt, Bandwidth::Wide, 480),
            (Mode::Celt, Bandwidth::Wide, 960),
            (Mode::Celt, Bandwidth::SuperWide, 120),
            (Mode::Celt, Bandwidth::SuperWide, 240),
            (Mode::Celt, Bandwidth::SuperWide, 480),
            (Mode::Celt, Bandwidth::SuperWide, 960),
            (Mode::Celt, Bandwidth::Full, 120),
            (Mode::Celt, Bandwidth::Full, 240),
            (Mode::Celt, Bandwidth::Full, 480),
            (Mode::Celt, Bandwidth::Full, 960),
        ];
        for (config, &(mode, bw, samples)) in expect.iter().enumerate() {
            let toc = Toc::new((config as u8) << 3 | 0x4 | 2);
            assert_eq!(toc.config as usize, config);
            assert_eq!(
                (toc.mode(), toc.bandwidth(), toc.frame_samples()),
                (mode, bw, samples)
            );
            assert!(toc.stereo);
            assert_eq!(toc.code, 2);
            assert_eq!(Toc::new((config as u8) << 3).channels(), 1);
        }
    }

    fn frames_of(p: &Frames, data: &[u8]) -> Vec<Vec<u8>> {
        p.frames[..p.count]
            .iter()
            .map(|&(a, n)| data[a..a + n].to_vec())
            .collect()
    }

    #[test]
    fn code_0_is_one_frame() {
        let data = [0x08 << 3, 1, 2, 3];
        let p = parse(&data, false).unwrap();
        assert_eq!(p.count, 1);
        assert_eq!(frames_of(&p, &data), vec![vec![1, 2, 3]]);
        assert_eq!(p.samples(), 480);
        // A frame of nothing is a lost frame, and still a frame.
        let p = parse(&[0], false).unwrap();
        assert_eq!((p.count, p.frames[0].1), (1, 0));
    }

    #[test]
    fn code_1_is_two_equal_frames() {
        let data = [(31 << 3) | 1, 1, 2, 3, 4];
        let p = parse(&data, false).unwrap();
        assert_eq!(frames_of(&p, &data), vec![vec![1, 2], vec![3, 4]]);
        assert_eq!(p.samples(), 1920);
        assert_eq!(
            parse(&[(31 << 3) | 1, 1, 2, 3], false).err(),
            Some(BadPacket)
        );
    }

    #[test]
    fn code_2_is_two_frames_the_first_sized() {
        let data = [(31 << 3) | 2, 1, 9, 7, 7];
        let p = parse(&data, false).unwrap();
        assert_eq!(frames_of(&p, &data), vec![vec![9], vec![7, 7]]);
        // A two-byte length: 252 + 4 * 1 = 256 bytes in the first frame.
        let mut data = vec![(31 << 3) | 2, 252, 1];
        data.extend(vec![5u8; 256]);
        data.extend([6, 6]);
        let p = parse(&data, false).unwrap();
        assert_eq!((p.frames[0].1, p.frames[1].1), (256, 2));
        // A first frame longer than the packet.
        assert_eq!(parse(&[(31 << 3) | 2, 9, 1], false).err(), Some(BadPacket));
    }

    #[test]
    fn code_3_counts_frames_and_skips_padding() {
        // CBR, three frames of two, with three bytes of padding.
        let data = [(16 << 3) | 3, 0x40 | 3, 3, 1, 1, 2, 2, 3, 3, 0, 0, 0];
        let p = parse(&data, false).unwrap();
        assert_eq!(
            frames_of(&p, &data),
            vec![vec![1, 1], vec![2, 2], vec![3, 3]]
        );
        assert_eq!(p.samples(), 360);
        // VBR, two frames: the first sized 1.
        let data = [(16 << 3) | 3, 0x80 | 2, 1, 4, 5, 5];
        let p = parse(&data, false).unwrap();
        assert_eq!(frames_of(&p, &data), vec![vec![4], vec![5, 5]]);
        // Padding of 255 means 254 bytes and another padding byte.
        let mut data = vec![(16 << 3) | 3, 0x40 | 1, 255, 1];
        data.extend([8u8; 2]);
        data.extend(vec![0u8; 255]);
        let p = parse(&data, false).unwrap();
        assert_eq!(frames_of(&p, &data), vec![vec![8, 8]]);
        // No frames, more than 120 ms, or padding past the end.
        assert!(parse(&[(16 << 3) | 3, 0], false).is_err());
        assert!(parse(&[(3 << 3) | 3, 3, 0, 0, 0], false).is_err());
        assert!(parse(&[(16 << 3) | 3, 0x40 | 1, 9, 1], false).is_err());
        assert!(parse(&[(16 << 3) | 3, 0x40 | 1, 255], false).is_err());
    }

    #[test]
    fn self_delimited_framing_codes_the_last_length() {
        // Code 0, a 2-byte frame, then the next stream's bytes.
        let data = [16 << 3, 2, 7, 7, 0xaa, 0xbb];
        let p = parse(&data, true).unwrap();
        assert_eq!(frames_of(&p, &data), vec![vec![7, 7]]);
        assert_eq!(p.len, 4);
        // Code 1: the one length applies to both.
        let data = [(16 << 3) | 1, 1, 3, 4, 0xaa];
        let p = parse(&data, true).unwrap();
        assert_eq!(frames_of(&p, &data), vec![vec![3], vec![4]]);
        assert_eq!(p.len, 4);
    }

    #[test]
    fn a_frame_past_1275_bytes_is_refused() {
        let mut data = vec![16 << 3];
        data.extend(vec![0u8; 1276]);
        assert!(parse(&data, false).is_err());
        assert!(parse(&[], false).is_err());
    }
}
