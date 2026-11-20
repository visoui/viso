//! `viso-image` — raster images on the CPU: an encoded asset — PNG, JPEG, GIF,
//! WebP, AVIF, BMP, ICO, QOI, OpenEXR or Radiance HDR — decoded to the
//! texture convention, a KTX2 texture read in the format the device samples
//! ([`ktx2`]), or an image the build converted read in place ([`raster`],
//! [`texture`]); an animated one's frames decoded as it plays
//! ([`animation`]); the build-time conversion itself — the texel codecs, BC,
//! ETC2, ASTC and UASTC among them ([`codec`]), the scaling to the display
//! ([`resample`]), the choice of
//! format per target ([`convert`]) and SVG rasterized into an image
//! ([`vector`]); the high-dynamic-range OpenEXR and Radiance images decoded
//! to linear float texels for HDR textures and environment maps ([`hdr`]);
//! the straight-alpha image a headless snapshot captures, its PNG file and
//! its comparison with a golden ([`snapshot`]); and a finished image encoded
//! as a JPEG file ([`encode`]).
//!
//! The renderer decodes assets with it; the CLI converts assets, checks them,
//! writes icons and compares snapshots with it without linking a renderer.

pub mod animation;
pub mod codec;
pub mod convert;
mod decode;
pub mod encode;
pub mod glb;
pub mod hdr;
pub mod ktx2;
pub mod mips;
pub mod raster;
pub mod resample;
pub mod snapshot;
pub mod texture;
pub mod vector;
mod zstd;

pub use animation::{Animation, Frame, Loops, is_animated};
pub use encode::jpeg::{JpegError, JpegOptions, PixelLayout, Subsampling, encode_jpeg};
pub use hdr::{HdrImage, decode_hdr};
pub use ktx2::{Ktx2, Ktx2Content, decode_ktx2, decode_ktx2_images};
pub use raster::{
    AssetError, MAX_DIMENSION, MAX_PIXELS, RasterImage, Texels, decode_raster, decode_raster_asset,
    decode_raster_for,
};
pub use snapshot::{Comparison, Image, Tolerance, compare, diff};
