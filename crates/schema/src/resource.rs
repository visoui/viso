//! Resource identity: a resource is named by the [`ResourceId`] of its path
//! under the package's `assets/` directory, and every payload it takes on over
//! a session has its own [`ResourceRevision`].

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A resource, by its path under `assets/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId(pub u64);

impl ResourceId {
    /// The resource at `path`, already [normalized](normalize_path).
    pub const fn of(path: &str) -> ResourceId {
        let bytes = path.as_bytes();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut i = 0;
        while i < bytes.len() {
            h ^= bytes[i] as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
            i += 1;
        }
        ResourceId(h)
    }
}

/// One payload of a resource; every new payload takes the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ResourceRevision(pub u32);

/// `path` as one spelling of a file under `assets/`: `/`-separated, without
/// empty or `.` segments; `None` when it is absolute, climbs out with `..`, or
/// names nothing.
pub fn normalize_path(path: &str) -> Option<String> {
    if path.starts_with('/') || path.starts_with('\\') || path.contains(':') {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    for segment in path.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => return None,
            s => out.push(s),
        }
    }
    (!out.is_empty()).then(|| out.join("/"))
}

/// What an asset's bytes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AssetFormat {
    /// PNG, animated (APNG) too.
    Png,
    Jpeg,
    /// GIF, animated too.
    Gif,
    /// WebP, lossy or lossless, animated too.
    WebP,
    /// AVIF, animated too.
    Avif,
    Bmp,
    /// A Windows icon: the largest of the images it holds.
    Ico,
    Qoi,
    /// OpenEXR: high-dynamic-range float texels.
    Exr,
    /// Radiance RGBE (`.hdr`): high-dynamic-range texels, an environment
    /// map's usual format.
    Hdr,
    /// A KTX2 texture: GPU block formats or Basis Universal UASTC.
    Ktx2,
    Svg,
    /// MPEG-4 video: `.mp4`, `.m4v`.
    Mp4,
    /// QuickTime video.
    Mov,
    WebM,
    /// Matroska video.
    Mkv,
    /// A glTF 2.0 model: a binary `.glb`, or a `.gltf` document.
    Gltf,
    /// A RIFF WAVE sound: integer PCM or float samples.
    Wav,
    /// An Ogg sound: Vorbis or Opus.
    Ogg,
    /// An MPEG audio Layer III sound.
    Mp3,
    Flac,
    /// An Adobe `.cube` colour table: a 3D grid or a 1D curve over display
    /// colour, as text.
    Cube,
}

/// How an asset draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetKind {
    /// Pixels, sampled from a texture.
    Raster,
    /// Paths, placed into the box at any size.
    Vector,
    /// Pictures the platform's player decodes as it plays.
    Video,
    /// A 3D model a scene draws: meshes, materials, a node hierarchy and its
    /// animations.
    Model,
    /// Sound samples a player mixes; it draws nothing.
    Audio,
    /// A colour table a scene's picture is graded through; it draws nothing
    /// itself.
    Look,
}

impl AssetFormat {
    /// The format `bytes` are in, read from their signature: each raster
    /// format's magic number — an AVIF's `ftyp` brand, a BMP's header size, an
    /// icon's directory — a binary glTF's magic, a gzip stream (an SVGZ), or
    /// an SVG root element or a glTF document's top-level keys within the
    /// document's head.
    pub fn sniff(bytes: &[u8]) -> Option<AssetFormat> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(AssetFormat::Png);
        }
        if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            return Some(AssetFormat::Jpeg);
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            return Some(AssetFormat::Gif);
        }
        if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
            return Some(AssetFormat::WebP);
        }
        if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
            return Some(AssetFormat::Wav);
        }
        if bytes.starts_with(b"OggS") {
            return Some(AssetFormat::Ogg);
        }
        if bytes.starts_with(b"fLaC") {
            return Some(AssetFormat::Flac);
        }
        if bytes.starts_with(b"ID3") || is_mp3_frame(bytes) {
            return Some(AssetFormat::Mp3);
        }
        if is_avif(bytes) {
            return Some(AssetFormat::Avif);
        }
        if let Some(video) = video(bytes) {
            return Some(video);
        }
        if bytes.starts_with(b"qoif") {
            return Some(AssetFormat::Qoi);
        }
        if bytes.starts_with(&[0x76, 0x2f, 0x31, 0x01]) {
            return Some(AssetFormat::Exr);
        }
        if bytes.starts_with(&[
            0xab, 0x4b, 0x54, 0x58, 0x20, 0x32, 0x30, 0xbb, 0x0d, 0x0a, 0x1a, 0x0a,
        ]) {
            return Some(AssetFormat::Ktx2);
        }
        if is_radiance(bytes) {
            return Some(AssetFormat::Hdr);
        }
        if bytes.len() >= 12 && bytes.starts_with(b"glTF") {
            return Some(AssetFormat::Gltf);
        }
        // A BMP's info header is one of the sizes the versions use.
        if bytes.len() >= 18 && bytes.starts_with(b"BM") {
            let header = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
            if matches!(header, 12 | 16 | 40 | 52 | 56 | 64 | 108 | 124) {
                return Some(AssetFormat::Bmp);
            }
        }
        // An icon's directory: reserved zero, type one, at least one image.
        if bytes.len() >= 22 && bytes.starts_with(&[0, 0, 1, 0]) && (bytes[4] | bytes[5]) != 0 {
            return Some(AssetFormat::Ico);
        }
        // A gzip stream: an SVGZ, the one asset format that comes gzipped.
        if bytes.starts_with(&[0x1f, 0x8b, 0x08]) {
            return Some(AssetFormat::Svg);
        }
        let head = &bytes[..bytes.len().min(4096)];
        let text = match core::str::from_utf8(head) {
            Ok(text) => text,
            // The head may end inside a character.
            Err(e) if e.error_len().is_none() => {
                core::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or_default()
            }
            Err(_) => return None,
        };
        let text = text.trim_start_matches('\u{feff}').trim_start();
        if text.starts_with('<') && text.contains("<svg") {
            return Some(AssetFormat::Svg);
        }
        // A glTF document is a JSON object holding its `asset` record, most
        // often first; the arrays every model has stand in for one written
        // later.
        let gltf = ["\"asset\"", "\"accessors\"", "\"bufferViews\""];
        if text.starts_with('{') && gltf.iter().any(|key| text.contains(key)) {
            return Some(AssetFormat::Gltf);
        }
        // A colour table names its size on a line of its own, after a
        // title, comments and its domain if any.
        text.lines()
            .map(str::trim_start)
            .any(|line| line.starts_with("LUT_3D_SIZE") || line.starts_with("LUT_1D_SIZE"))
            .then_some(AssetFormat::Cube)
    }

    pub const fn kind(self) -> AssetKind {
        match self {
            AssetFormat::Svg => AssetKind::Vector,
            AssetFormat::Mp4 | AssetFormat::Mov | AssetFormat::WebM | AssetFormat::Mkv => {
                AssetKind::Video
            }
            AssetFormat::Gltf => AssetKind::Model,
            AssetFormat::Cube => AssetKind::Look,
            AssetFormat::Wav | AssetFormat::Ogg | AssetFormat::Mp3 | AssetFormat::Flac => {
                AssetKind::Audio
            }
            _ => AssetKind::Raster,
        }
    }

    /// Its common name, for messages.
    pub const fn name(self) -> &'static str {
        match self {
            AssetFormat::Png => "PNG",
            AssetFormat::Jpeg => "JPEG",
            AssetFormat::Gif => "GIF",
            AssetFormat::WebP => "WebP",
            AssetFormat::Avif => "AVIF",
            AssetFormat::Bmp => "BMP",
            AssetFormat::Ico => "ICO",
            AssetFormat::Qoi => "QOI",
            AssetFormat::Exr => "OpenEXR",
            AssetFormat::Hdr => "Radiance HDR",
            AssetFormat::Ktx2 => "KTX2",
            AssetFormat::Svg => "SVG",
            AssetFormat::Mp4 => "MP4",
            AssetFormat::Mov => "QuickTime",
            AssetFormat::WebM => "WebM",
            AssetFormat::Mkv => "Matroska",
            AssetFormat::Gltf => "glTF",
            AssetFormat::Wav => "WAV",
            AssetFormat::Ogg => "Ogg",
            AssetFormat::Mp3 => "MP3",
            AssetFormat::Flac => "FLAC",
            AssetFormat::Cube => "Cube LUT",
        }
    }
}

/// Whether `bytes` open with an MPEG audio Layer III frame header: the sync,
/// a known version, a bitrate that is not free or reserved, and a known
/// sample rate.
fn is_mp3_frame(bytes: &[u8]) -> bool {
    let &[0xff, b1, b2, ..] = bytes else {
        return false;
    };
    let version = (b1 >> 3) & 3;
    b1 & 0xe0 == 0xe0
        && version != 1
        && (b1 >> 1) & 3 == 1
        && !matches!(b2 >> 4, 0 | 15)
        && (b2 >> 2) & 3 != 3
}

/// Whether `bytes` open as a Radiance file: `#?`, a program name (`RADIANCE`,
/// `RGBE` or another) of at most 64 printable characters, and the end of the
/// line.
fn is_radiance(bytes: &[u8]) -> bool {
    let Some(rest) = bytes.strip_prefix(b"#?") else {
        return false;
    };
    let head = &rest[..rest.len().min(66)];
    let Some(end) = head.iter().position(|&b| b == b'\n') else {
        return false;
    };
    let name = &head[..end];
    let name = name.strip_suffix(b"\r").unwrap_or(name);
    !name.is_empty() && name.len() <= 64 && name.iter().all(u8::is_ascii_graphic)
}

/// Whether `bytes` open with an ISO media `ftyp` box naming an AVIF brand —
/// `avif` or the image sequence's `avis` — as its major brand or a
/// compatible one.
fn is_avif(bytes: &[u8]) -> bool {
    if bytes.len() < 16 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = size.clamp(16, 64).min(bytes.len());
    let avif = |brand: &[u8; 4]| brand == b"avif" || brand == b"avis";
    let (brands, _) = bytes[16..end].as_chunks::<4>();
    // The major brand, the minor version, then the compatible brands.
    bytes[8..12].try_into().is_ok_and(avif) || brands.iter().any(avif)
}

/// The video container `bytes` open with: an ISO media `ftyp` box naming
/// no image brand — QuickTime's `qt  ` as its major brand — or an EBML
/// header, its doc type naming WebM or Matroska.
fn video(bytes: &[u8]) -> Option<AssetFormat> {
    if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        let head = &bytes[..bytes.len().min(64)];
        return Some(if head.windows(4).any(|w| w == b"webm") {
            AssetFormat::WebM
        } else {
            AssetFormat::Mkv
        });
    }
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    if &bytes[8..12] == b"qt  " {
        return Some(AssetFormat::Mov);
    }
    // HEIF stills and sequences share the box with video.
    let size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = size.clamp(12, 64).min(bytes.len());
    let image = |brand: &[u8; 4]| {
        matches!(
            brand,
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"
        )
    };
    let major: &[u8; 4] = bytes[8..12].try_into().ok()?;
    let (brands, _) = bytes[16.min(end)..end].as_chunks::<4>();
    (!image(major) && !brands.iter().any(image)).then_some(AssetFormat::Mp4)
}

/// An asset's encoded bytes: embedded in the binary, or loaded and shared.
#[derive(Clone)]
pub enum AssetBytes {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

impl core::ops::Deref for AssetBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            AssetBytes::Static(bytes) => bytes,
            AssetBytes::Shared(bytes) => bytes,
        }
    }
}

impl AsRef<[u8]> for AssetBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl PartialEq for AssetBytes {
    fn eq(&self, other: &AssetBytes) -> bool {
        **self == **other
    }
}

impl Eq for AssetBytes {}

impl core::fmt::Debug for AssetBytes {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "AssetBytes({} bytes)", self.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_raster_format_is_known_by_its_signature() {
        let sniff = AssetFormat::sniff;
        assert_eq!(sniff(b"GIF89a\x01\x00"), Some(AssetFormat::Gif));
        assert_eq!(sniff(b"GIF87a"), Some(AssetFormat::Gif));
        assert_eq!(sniff(b"RIFF\x10\0\0\0WEBPVP8L"), Some(AssetFormat::WebP));
        assert_eq!(sniff(b"RIFF\x10\0\0\0WAVEfmt "), Some(AssetFormat::Wav));
        assert_eq!(
            sniff(b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf"),
            Some(AssetFormat::Avif)
        );
        // A sequence names `avis`; HEIC is another brand.
        assert_eq!(
            sniff(b"\0\0\0\x18ftypmif1\0\0\0\0avismsf1"),
            Some(AssetFormat::Avif)
        );
        assert_eq!(sniff(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"), None);
        assert_eq!(sniff(b"qoif\0\0\0\x01"), Some(AssetFormat::Qoi));
        // A gzip stream is an SVGZ.
        assert_eq!(sniff(b"\x1f\x8b\x08\0\0\0\0\0"), Some(AssetFormat::Svg));
        let mut bmp = alloc::vec::Vec::from(&b"BM"[..]);
        bmp.extend_from_slice(&[0; 12]);
        bmp.extend_from_slice(&40u32.to_le_bytes());
        assert_eq!(sniff(&bmp), Some(AssetFormat::Bmp));
        assert_eq!(sniff(b"BMW is not a bitmap"), None);
        let mut ico = alloc::vec![0, 0, 1, 0, 1, 0];
        ico.extend_from_slice(&[0; 16]);
        assert_eq!(sniff(&ico), Some(AssetFormat::Ico));
        ico[4] = 0;
        assert_eq!(sniff(&ico), None, "no image in it");
        assert_eq!(AssetFormat::Avif.kind(), AssetKind::Raster);
        assert_eq!(sniff(b"v/1\x01\x02\0\0\0"), Some(AssetFormat::Exr));
        assert_eq!(
            sniff(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n"),
            Some(AssetFormat::Hdr)
        );
        assert_eq!(sniff(b"#?RGBE\r\n"), Some(AssetFormat::Hdr));
        assert_eq!(sniff(b"#? not a program\n"), None);
        assert_eq!(sniff(b"#?RADIANCE"), None, "no end of line");
        assert_eq!(
            sniff(b"\xabKTX 20\xbb\r\n\x1a\n\0\0\0\0"),
            Some(AssetFormat::Ktx2)
        );
        for format in [AssetFormat::Exr, AssetFormat::Hdr, AssetFormat::Ktx2] {
            assert_eq!(format.kind(), AssetKind::Raster);
        }
    }

    #[test]
    fn each_video_container_is_known_by_its_signature() {
        let sniff = AssetFormat::sniff;
        assert_eq!(
            sniff(b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41"),
            Some(AssetFormat::Mp4)
        );
        assert_eq!(sniff(b"\0\0\0\x14ftypM4V \0\0\0\0"), Some(AssetFormat::Mp4));
        assert_eq!(
            sniff(b"\0\0\0\x14ftypqt  \0\0\0\0qt  "),
            Some(AssetFormat::Mov)
        );
        assert_eq!(
            sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm"),
            Some(AssetFormat::WebM)
        );
        assert_eq!(
            sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x88matroska"),
            Some(AssetFormat::Mkv)
        );
        // A HEIF still or sequence is no video.
        assert_eq!(sniff(b"\0\0\0\x18ftypmsf1\0\0\0\0msf1hevc"), None);
        assert_eq!(sniff(b"\0\0\0\x0cftyp"), None, "no brand");
        assert_eq!(AssetFormat::WebM.kind(), AssetKind::Video);
    }

    #[test]
    fn a_gltf_model_is_known_by_its_magic_or_its_keys() {
        let sniff = AssetFormat::sniff;
        assert_eq!(sniff(b"glTF\x02\0\0\0\x20\0\0\0"), Some(AssetFormat::Gltf));
        assert_eq!(sniff(b"glTF"), None, "no header");
        assert_eq!(
            sniff(b"\xef\xbb\xbf {\"asset\":{\"version\":\"2.0\"}}"),
            Some(AssetFormat::Gltf)
        );
        assert_eq!(
            sniff(b"{\"scene\":0,\"accessors\":[]}"),
            Some(AssetFormat::Gltf)
        );
        assert_eq!(sniff(b"{\"name\":\"not a model\"}"), None);
        assert_eq!(AssetFormat::Gltf.kind(), AssetKind::Model);
        assert_eq!(sniff(b"RIFF\x24\0\0\0WAVEfmt "), Some(AssetFormat::Wav));
        assert_eq!(AssetFormat::Wav.kind(), AssetKind::Audio);
        assert_eq!(sniff(b"OggS\0\x02\0\0"), Some(AssetFormat::Ogg));
        assert_eq!(AssetFormat::Ogg.kind(), AssetKind::Audio);
        assert_eq!(sniff(b"fLaC\0\0\0\x22"), Some(AssetFormat::Flac));
        assert_eq!(sniff(b"ID3\x04\0\0\0\0\0\0"), Some(AssetFormat::Mp3));
        assert_eq!(sniff(&[0xff, 0xfb, 0x90, 0x64]), Some(AssetFormat::Mp3));
        assert_eq!(AssetFormat::Mp3.kind(), AssetKind::Audio);
        // A JPEG's marker and a free-format frame are not MP3.
        assert_eq!(sniff(&[0xff, 0xfb, 0x00, 0x64]), None);
        assert_ne!(sniff(&[0xff, 0xd8, 0xff, 0xe0]), Some(AssetFormat::Mp3));
    }

    #[test]
    fn a_colour_table_is_known_by_its_size_line() {
        let sniff = AssetFormat::sniff;
        let cube = b"TITLE \"warm\"\n# a comment\nDOMAIN_MIN 0 0 0\nLUT_3D_SIZE 2\n0 0 0\n";
        assert_eq!(sniff(cube), Some(AssetFormat::Cube));
        assert_eq!(sniff(b"LUT_1D_SIZE 4\n0 0 0\n"), Some(AssetFormat::Cube));
        assert_eq!(AssetFormat::Cube.kind(), AssetKind::Look);
        assert_eq!(sniff(b"TITLE \"no size\"\n0 0 0\n"), None);
    }
}
