//! Baseline JPEG: an 8-bit image encoded lossy, as the JFIF file every
//! viewer and browser opens.
//!
//! RGB pixels become full-range BT.601 YCbCr, the chrominance optionally
//! subsampled (the rounded mean of each 2×1 or 2×2 box); gray pixels code
//! luminance alone. Each 8×8 block is transformed by a floating-point DCT,
//! quantized by the standard's typical tables scaled to the quality, and
//! Huffman coded with the standard's typical tables or with ones built for
//! the image's own symbols. An image whose sides are not whole MCUs is
//! padded by repeating its last column and row.
//!
//! An image of more than half a million pixels or so is coded in bands of
//! MCU rows separated by restart markers, the bands on as many threads as
//! the machine has. Where the bands fall depends on the image's size alone,
//! so the same image encodes to the same bytes on any machine. One core
//! encodes several hundred megabytes of RGB a second at quality 90.
//!
//! For a lossy photo or a screenshot to share; a [snapshot](crate::snapshot)
//! image writes itself as one with [`Image::to_jpeg`](crate::Image::to_jpeg),
//! and as a lossless PNG with [`Image::to_png`](crate::Image::to_png).
//!
//! ```
//! use viso_image::encode::jpeg::{JpegOptions, PixelLayout, encode_jpeg};
//!
//! let rgb = vec![200u8; 16 * 16 * 3];
//! let jpeg = encode_jpeg(16, 16, &rgb, PixelLayout::Rgb, &JpegOptions::default()).unwrap();
//! assert_eq!(jpeg[..2], [0xff, 0xd8]);
//! ```

mod dct;
mod huffman;
mod scan;

#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicUsize, Ordering};

use dct::{Quantizer, ZIGZAG};
use huffman::{Codes, Table};
use scan::{Coding, Counts, Frame, Writer, code_band};

/// How the chrominance of an RGB image is sampled against its luminance.
/// A gray image has no chrominance and ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Subsampling {
    /// 4:4:4: every pixel keeps its own color. The largest files; for
    /// images with fine colored detail, such as text or UI.
    Full,
    /// 4:2:2: one color per two pixels across.
    Horizontal,
    /// 4:2:0: one color per 2×2 pixels. The smallest files and the fastest
    /// encode; what photos are normally saved with.
    #[default]
    Half,
}

/// How an image is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpegOptions {
    /// `1` (smallest, blockiest) to `100` (largest, closest to the source);
    /// a value outside that range is held to it. The standard's tables are
    /// used as given at 50.
    pub quality: u8,
    pub subsampling: Subsampling,
    /// Whether the Huffman tables are built for the image's own symbols
    /// rather than the standard's typical ones: some 5 to 10% smaller, for
    /// an encode that takes about 1.7 times as long (the image is
    /// transformed twice, once to count its symbols).
    pub optimize_huffman: bool,
}

impl Default for JpegOptions {
    /// Quality 90, 4:2:0, the standard Huffman tables: a photo's usual
    /// trade of size against fidelity, encoded fast.
    fn default() -> Self {
        JpegOptions {
            quality: 90,
            subsampling: Subsampling::Half,
            optimize_huffman: false,
        }
    }
}

/// How the pixels handed to [`encode_jpeg`] are laid out: tightly packed
/// rows top to bottom, 8 bits per channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelLayout {
    /// One byte per pixel: a gray image, encoded as one.
    Gray,
    /// Red, green, blue.
    Rgb,
    /// Red, green, blue, alpha; the alpha is dropped.
    Rgba,
}

impl PixelLayout {
    /// Bytes per pixel.
    pub fn channels(self) -> usize {
        match self {
            PixelLayout::Gray => 1,
            PixelLayout::Rgb => 3,
            PixelLayout::Rgba => 4,
        }
    }
}

/// Why an image could not be encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JpegError {
    /// A side is zero or longer than 65 535 pixels, the most a JPEG frame
    /// records.
    Size { width: u32, height: u32 },
    /// The pixel buffer is not `width × height` pixels of its layout;
    /// `expected` is `None` when that product does not fit in memory.
    Length {
        expected: Option<usize>,
        actual: usize,
    },
}

impl std::fmt::Display for JpegError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JpegError::Size { width, height } => write!(
                f,
                "a {width}×{height} image cannot be a JPEG: each side must be 1 to 65535 pixels"
            ),
            JpegError::Length {
                expected: Some(expected),
                actual,
            } => write!(
                f,
                "the pixels are {actual} bytes, not the {expected} the size needs"
            ),
            JpegError::Length {
                expected: None,
                actual,
            } => write!(
                f,
                "the pixels are {actual} bytes, and the size needs more than memory holds"
            ),
        }
    }
}

impl std::error::Error for JpegError {}

/// Encodes `pixels`, `width × height` of `layout`, as a baseline JFIF file.
///
/// Fails only on a side of zero or over 65 535, or a buffer of the wrong
/// length. Large images use every core; see the [module docs](self).
pub fn encode_jpeg(
    width: u32,
    height: u32,
    pixels: &[u8],
    layout: PixelLayout,
    options: &JpegOptions,
) -> Result<Vec<u8>, JpegError> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    encode(width, height, pixels, layout, options, threads, None)
}

/// The pixels per band an image is cut into: enough that a band's thread
/// outweighs its start-up and its restart marker, few enough that the
/// bands of a large image spread over many cores.
const BAND_PIXELS: usize = 1 << 19;

/// [`encode_jpeg`] on at most `threads` threads, the bands `band_rows` MCU
/// rows high when given.
fn encode(
    width: u32,
    height: u32,
    pixels: &[u8],
    layout: PixelLayout,
    options: &JpegOptions,
    threads: usize,
    band_rows: Option<usize>,
) -> Result<Vec<u8>, JpegError> {
    if !(1..=65_535).contains(&width) || !(1..=65_535).contains(&height) {
        return Err(JpegError::Size { width, height });
    }
    let channels = layout.channels();
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(channels));
    if expected != Some(pixels.len()) {
        return Err(JpegError::Length {
            expected,
            actual: pixels.len(),
        });
    }

    let gray = layout == PixelLayout::Gray;
    let (h, v) = match options.subsampling {
        _ if gray => (1, 1),
        Subsampling::Full => (1, 1),
        Subsampling::Horizontal => (2, 1),
        Subsampling::Half => (2, 2),
    };
    let (width, height) = (width as usize, height as usize);
    let frame = Frame {
        pixels,
        width,
        height,
        channels,
        gray,
        h,
        v,
        mcu_cols: width.div_ceil(8 * h),
        mcu_rows: height.div_ceil(8 * v),
    };
    let quality = options.quality.clamp(1, 100);
    let quant = [Quantizer::luma(quality), Quantizer::chroma(quality)];

    // Bands of whole MCU rows, a restart interval (in MCUs) the file can
    // record.
    let row_pixels = frame.mcu_cols * frame.mcu_width() * frame.mcu_height();
    let rows = band_rows
        .unwrap_or_else(|| BAND_PIXELS.div_ceil(row_pixels))
        .clamp(1, 65_535 / frame.mcu_cols);
    let bands: Vec<_> = (0..frame.mcu_rows)
        .step_by(rows)
        .map(|r| r..(r + rows).min(frame.mcu_rows))
        .collect();
    let workers = threads.clamp(1, bands.len());

    let tables = if options.optimize_huffman {
        let counts = run(workers, bands.len(), |i| {
            let mut c = Counts::default();
            code_band(&frame, &quant, bands[i].clone(), &mut c);
            c
        });
        let mut total = Counts::default();
        for c in &counts {
            total.add(c);
        }
        [
            Table::optimal(&total.dc[0]),
            Table::optimal(&total.ac[0]),
            Table::optimal(&total.dc[1]),
            Table::optimal(&total.ac[1]),
        ]
    } else {
        [
            Table::luma_dc(),
            Table::luma_ac(),
            Table::chroma_dc(),
            Table::chroma_ac(),
        ]
    };
    let coding = Coding {
        dc: [Codes::of(&tables[0]), Codes::of(&tables[2])],
        ac: [Codes::of(&tables[1]), Codes::of(&tables[3])],
    };
    // A guess at a band's coded size: under half a byte per pixel, less at
    // low quality.
    let band_bytes = rows.min(frame.mcu_rows) * row_pixels * (16 + usize::from(quality)) / 256;
    let coded = run(workers, bands.len(), |i| {
        let mut w = Writer::new(&coding, band_bytes);
        code_band(&frame, &quant, bands[i].clone(), &mut w);
        w.finish()
    });

    let restart = (bands.len() > 1).then_some((rows * frame.mcu_cols) as u16);
    let mut out = Vec::with_capacity(1024 + coded.iter().map(|c| c.len() + 2).sum::<usize>());
    header(&mut out, &frame, &quant, &tables, restart);
    for (i, c) in coded.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(&[0xff, 0xd0 + ((i - 1) % 8) as u8]);
        }
        out.extend_from_slice(c);
    }
    out.extend_from_slice(&[0xff, 0xd9]);
    Ok(out)
}

/// `job(i)` for each `i` below `jobs`, on up to `workers` threads, the
/// results in order.
fn run<T: Send>(workers: usize, jobs: usize, job: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if workers <= 1 {
        return (0..jobs).map(job).collect();
    }
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, T)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= jobs {
                            break mine;
                        }
                        mine.push((i, job(i)));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    done.sort_unstable_by_key(|&(i, _)| i);
    done.into_iter().map(|(_, t)| t).collect()
}

/// The markers before the scan's data: start of image, the JFIF header,
/// the quantization tables, the frame, the Huffman tables, the restart
/// interval when there is one, and the scan header.
fn header(
    out: &mut Vec<u8>,
    frame: &Frame,
    quant: &[Quantizer; 2],
    tables: &[Table; 4],
    restart: Option<u16>,
) {
    let components = if frame.gray { 1 } else { 3 };
    out.extend_from_slice(&[0xff, 0xd8]);
    // JFIF 1.01, no density unit, a 1:1 pixel aspect, no thumbnail.
    segment(
        out,
        0xe0,
        &[b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0],
    );

    let mut body = Vec::with_capacity(130);
    for (id, q) in quant.iter().take(components.min(2)).enumerate() {
        body.push(id as u8);
        body.extend(ZIGZAG.map(|n| q.table[usize::from(n)]));
    }
    segment(out, 0xdb, &body);

    body.clear();
    body.push(8);
    body.extend_from_slice(&(frame.height as u16).to_be_bytes());
    body.extend_from_slice(&(frame.width as u16).to_be_bytes());
    body.push(components as u8);
    for c in 0..components {
        let (sampling, table) = if c == 0 {
            ((frame.h << 4 | frame.v) as u8, 0)
        } else {
            (0x11, 1)
        };
        body.extend_from_slice(&[c as u8 + 1, sampling, table]);
    }
    segment(out, 0xc0, &body);

    body.clear();
    for (i, t) in tables.iter().take(2 * components.min(2)).enumerate() {
        // Class (0 DC, 1 AC) in the high nibble, the table's slot below.
        body.push(((i & 1) << 4 | i >> 1) as u8);
        body.extend_from_slice(&t.lengths);
        body.extend_from_slice(&t.symbols);
    }
    segment(out, 0xc4, &body);

    if let Some(interval) = restart {
        segment(out, 0xdd, &interval.to_be_bytes());
    }

    body.clear();
    body.push(components as u8);
    for c in 0..components {
        let t = if c == 0 { 0x00 } else { 0x11 };
        body.extend_from_slice(&[c as u8 + 1, t]);
    }
    // Spectral selection 0..=63, no successive approximation.
    body.extend_from_slice(&[0, 63, 0]);
    segment(out, 0xda, &body);
}

/// A marker segment: the marker, its length (counting itself), its body.
fn segment(out: &mut Vec<u8>, marker: u8, body: &[u8]) {
    out.extend_from_slice(&[0xff, marker]);
    out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(body);
}
