//! An SVGZ: the document as a gzip stream (RFC 1952), inflated before it is
//! read.

/// The most bytes a stream may inflate to: an SVG past it is refused, not
/// held, so a small file cannot claim the memory of a large one.
const MOST: usize = 64 << 20;

/// Whether `data` opens as a gzip stream of deflated data.
pub(crate) fn is_gzip(data: &[u8]) -> bool {
    data.starts_with(&[0x1f, 0x8b, 0x08])
}

/// The bytes the gzip stream `data` holds; `None` for a stream that is cut
/// short, corrupt, or holds more than [`MOST`].
pub(crate) fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let flags = *data.get(3)?;
    let mut at = 10;
    // FEXTRA: a length, then that many bytes.
    if flags & 0x04 != 0 {
        let len = u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize;
        at += 2 + len;
    }
    // FNAME and FCOMMENT: zero-terminated.
    for bit in [0x08, 0x10] {
        if flags & bit != 0 {
            at += data.get(at..)?.iter().position(|&b| b == 0)? + 1;
        }
    }
    // FHCRC: the header's CRC-16.
    if flags & 0x02 != 0 {
        at += 2;
    }
    let body = data.get(at..)?;
    let out = miniz_oxide::inflate::decompress_to_vec_with_limit(body, MOST).ok()?;
    // The trailer's size, modulo 2^32, of what it inflates to.
    let size = data.get(data.len().checked_sub(4)?..)?;
    (u32::from_le_bytes(size.try_into().ok()?) == out.len() as u32).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` as a gzip stream with a file name, stored in one uncompressed
    /// deflate block.
    fn gzip(text: &[u8]) -> Vec<u8> {
        let mut out = vec![0x1f, 0x8b, 0x08, 0x08, 0, 0, 0, 0, 0, 0xff];
        out.extend_from_slice(b"a.svg\0");
        let len = text.len() as u16;
        out.push(1);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(text);
        // The CRC is not checked; the size is.
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out
    }

    #[test]
    fn a_gzip_stream_inflates_to_what_it_holds() {
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2'/>";
        let z = gzip(svg);
        assert!(is_gzip(&z));
        assert_eq!(inflate(&z).as_deref(), Some(&svg[..]));
        assert_eq!(inflate(&z[..z.len() - 6]), None, "cut short");
        let tree = crate::parse(&z).expect("an SVGZ parses");
        assert_eq!(tree.size, (4.0, 2.0));
        assert!(crate::parse(&z[..z.len() - 6]).is_err());
    }
}
