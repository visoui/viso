//! Metadata blocks: STREAMINFO is required and first; every other block is
//! skipped by its length.

use super::super::CodecError;

pub const STREAMINFO_LEN: usize = 34;

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub max_blocksize: u16,
    pub min_framesize: u32,
    pub max_framesize: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: u8,
    pub total_samples: u64,
}

/// One stream's metadata, ending at the first frame byte.
pub struct Metadata {
    pub info: StreamInfo,
    /// Byte index of the first frame (immediately after the last metadata block).
    pub first_frame: usize,
}

/// `true` when `bytes` starts with the FLAC marker, optionally after an ID3v2
/// tag.
pub fn looks_like_flac(bytes: &[u8]) -> bool {
    let at = skip_id3(bytes);
    bytes.get(at..at + 4) == Some(&b"fLaC"[..])
}

pub fn skip_id3(bytes: &[u8]) -> usize {
    if bytes.len() < 10 || &bytes[0..3] != b"ID3" {
        return 0;
    }
    let size = ((bytes[6] as usize & 0x7f) << 21)
        | ((bytes[7] as usize & 0x7f) << 14)
        | ((bytes[8] as usize & 0x7f) << 7)
        | (bytes[9] as usize & 0x7f);
    10usize.saturating_add(size)
}

pub fn parse_metadata(bytes: &[u8], max_channels: usize) -> Result<Metadata, CodecError> {
    let mut at = skip_id3(bytes);
    if bytes.get(at..at + 4) != Some(&b"fLaC"[..]) {
        return Err(CodecError::BadHeader("flac marker"));
    }
    at += 4;

    let mut info: Option<StreamInfo> = None;
    let mut saw_streaminfo = false;

    loop {
        if at.saturating_add(4) > bytes.len() {
            return Err(CodecError::Truncated);
        }
        let last = bytes[at] & 0x80 != 0;
        let kind = bytes[at] & 0x7f;
        let len = ((bytes[at + 1] as usize) << 16)
            | ((bytes[at + 2] as usize) << 8)
            | bytes[at + 3] as usize;
        at += 4;
        let end = at.checked_add(len).ok_or(CodecError::Truncated)?;
        if end > bytes.len() {
            return Err(CodecError::Truncated);
        }
        let body = &bytes[at..end];

        if !saw_streaminfo {
            if kind != 0 {
                return Err(CodecError::BadHeader("flac streaminfo not first"));
            }
            saw_streaminfo = true;
        }

        match kind {
            0 => {
                if info.is_some() {
                    return Err(CodecError::BadHeader("flac duplicate streaminfo"));
                }
                info = Some(parse_streaminfo(body, max_channels)?);
            }
            127 => return Err(CodecError::BadHeader("flac metadata type 127")),
            _ => {}
        }

        at = end;
        if last {
            break;
        }
    }

    let info = info.ok_or(CodecError::BadHeader("flac streaminfo"))?;
    Ok(Metadata {
        info,
        first_frame: at,
    })
}

fn parse_streaminfo(body: &[u8], max_channels: usize) -> Result<StreamInfo, CodecError> {
    if body.len() != STREAMINFO_LEN {
        return Err(CodecError::BadHeader("flac streaminfo length"));
    }
    let min_blocksize = u16::from_be_bytes([body[0], body[1]]);
    let max_blocksize = u16::from_be_bytes([body[2], body[3]]);
    let min_framesize = ((body[4] as u32) << 16) | ((body[5] as u32) << 8) | body[6] as u32;
    let max_framesize = ((body[7] as u32) << 16) | ((body[8] as u32) << 8) | body[9] as u32;

    // 20 rate | 3 channels-1 | 5 bps-1 | 36 total samples, then 16-byte MD5.
    let w = u64::from_be_bytes([
        body[10], body[11], body[12], body[13], body[14], body[15], body[16], body[17],
    ]);
    let sample_rate = (w >> 44) as u32;
    let channels = ((w >> 41) as u8 & 0x07) + 1;
    let bits_per_sample = ((w >> 36) as u8 & 0x1f) + 1;
    let total_samples = w & ((1u64 << 36) - 1);

    if min_blocksize == 0 || min_blocksize > max_blocksize || max_blocksize == 0 {
        return Err(CodecError::BadHeader("flac block size"));
    }
    if min_framesize != 0 && max_framesize != 0 && min_framesize > max_framesize {
        return Err(CodecError::BadHeader("flac frame size range"));
    }
    // A last frame may be short, but STREAMINFO's minimum is 16 except when
    // the whole stream is shorter than that, which we still accept.
    if sample_rate == 0 || sample_rate > 655_350 {
        return Err(CodecError::BadHeader("flac sample rate"));
    }
    if channels as usize > max_channels {
        return Err(CodecError::TooLarge("flac channel count"));
    }
    if !(4..=32).contains(&bits_per_sample) {
        return Err(CodecError::BadHeader("flac sample size"));
    }
    Ok(StreamInfo {
        max_blocksize,
        min_framesize,
        max_framesize,
        sample_rate,
        channels,
        bits_per_sample,
        total_samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_like_flac_accepts_marker_and_id3() {
        assert!(looks_like_flac(b"fLaCxxxx"));
        assert!(!looks_like_flac(b"OggS"));
        assert!(!looks_like_flac(b""));
        let mut id3 = vec![b'I', b'D', b'3', 3, 0, 0, 0, 0, 0, 0];
        id3.extend_from_slice(b"fLaC");
        assert!(looks_like_flac(&id3));
        let mut id3_mp3 = vec![b'I', b'D', b'3', 3, 0, 0, 0, 0, 0, 0];
        id3_mp3.extend_from_slice(b"xxxx");
        assert!(!looks_like_flac(&id3_mp3));
    }

    #[test]
    fn streaminfo_fields_round_the_packed_word() {
        let mut body = [0u8; 34];
        body[0..2].copy_from_slice(&16u16.to_be_bytes());
        body[2..4].copy_from_slice(&4096u16.to_be_bytes());
        // rate 44100, 2ch, 16 bps, 1000 samples.
        let mut w = 0u64;
        w |= 44100u64 << 44;
        w |= 1u64 << 41; // channels-1 = 1
        w |= 15u64 << 36; // bps-1 = 15
        w |= 1000;
        body[10..18].copy_from_slice(&w.to_be_bytes());
        let info = parse_streaminfo(&body, 8).unwrap();
        assert_eq!(info.sample_rate, 44100);
        assert_eq!(info.channels, 2);
        assert_eq!(info.bits_per_sample, 16);
        assert_eq!(info.total_samples, 1000);
    }
}
