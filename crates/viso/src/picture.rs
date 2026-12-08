//! A view drawn off screen into an image: a card to share, a home screen
//! widget's picture, a thumbnail.
//!
//! [`render`] builds a [`Picture`]'s view, waits for its text and images,
//! draws it into a texture of its own and reads it back as an [`Image`]:
//! straight-alpha RGBA, rows top to bottom, which [`Image::to_png`] and
//! [`Image::to_jpeg`] (with [`JpegOptions`]) encode. The view is built like any other, with a
//! [`BuildCx`], in the app's first window: it has the window's fonts, theme
//! and images, and nothing of it shows there.
//!
//! ```no_run
//! use viso::picture::{self, Picture};
//! use viso::prelude::*;
//!
//! let reply = picture::render(Picture::new(320.0, |cx| {
//!     label("Shared from my app").font_size(20.0).build(cx);
//! }));
//! // `reply` resolves to the image a frame or a few later; then
//! // `image.to_png()` is the file.
//! # drop(reply);
//! ```
//!
//! The picture is as wide as asked and as tall as its content, or as tall
//! as asked, in dp; what the view leaves undrawn is transparent. It has
//! the window's scale of device pixels to a dp unless asked for another;
//! its text is drawn at the window's, and resampled to another.
//!
//! Drawing one costs about what a frame of the view on screen costs, and a
//! wait for the device to finish it: the frame it is read back in is later
//! by that much. Encoding the image is the caller's, on whatever thread it
//! picks. A picture is for now and then, not for every frame.

use std::time::Instant;

use viso_gpu::{GpuBackend, TextureDesc, TextureFormat};
pub use viso_image::Image;
pub use viso_image::encode::jpeg::{JpegError, JpegOptions, Subsampling};
use viso_services::{Completer, Reply, ServiceError, ServiceResult, reply};
use viso_ui::{BuildCx, Justify, TransformTable};

use crate::driver::WindowState;
use crate::paged::{self, Job, Laid, View};

/// A view to draw into an image, and its size.
pub struct Picture {
    view: View,
    width: f32,
    height: Option<f32>,
    scale: Option<f32>,
}

impl Picture {
    /// The view `view` builds, `width` dp wide and as tall as its content.
    pub fn new(width: f32, view: impl FnOnce(&mut BuildCx<'_>) + 'static) -> Picture {
        Picture {
            view: Box::new(view),
            width: width.max(1.0),
            height: None,
            scale: None,
        }
    }

    /// Makes it `height` dp tall, its content from the top.
    pub fn height(mut self, height: f32) -> Picture {
        self.height = Some(height.max(1.0));
        self
    }

    /// Draws it at `device_pixels_per_dp`, in place of the window's scale.
    pub fn scale(mut self, device_pixels_per_dp: f32) -> Picture {
        if device_pixels_per_dp.is_finite() && device_pixels_per_dp > 0.0 {
            self.scale = Some(device_pixels_per_dp);
        }
        self
    }
}

/// Draws `picture`, answering with its image once its view is laid out
/// with its text and images: a frame or a few after the call returns.
/// Callable from anywhere on the app's thread.
///
/// It fails with [`ServiceError::Unsupported`] with no window open, in one
/// with no device to draw on, and on the web, whose device reads nothing
/// back at once; with [`ServiceError::Failed`] for a picture past the
/// device's largest texture.
pub fn render(picture: Picture) -> Reply<Image> {
    let (done, answer) = reply();
    paged::ask(Box::new(Drawing {
        view: Some(picture.view),
        width: picture.width,
        height: picture.height,
        scale: picture.scale,
        done: Some(done),
        laid: None,
        frames: 0,
        since: Instant::now(),
    }));
    answer
}

/// A picture being drawn.
struct Drawing {
    view: Option<View>,
    width: f32,
    height: Option<f32>,
    scale: Option<f32>,
    done: Option<Completer<Image>>,
    laid: Option<Laid>,
    frames: u32,
    since: Instant,
}

impl Job for Drawing {
    fn step(&mut self, ws: &mut WindowState) -> bool {
        if let Some(view) = self.view.take() {
            if !reads_back() {
                self.finish(Err(ServiceError::Unsupported));
                return true;
            }
            self.laid = Some(paged::build(
                ws,
                self.width,
                self.height,
                Justify::Start,
                view,
            ));
        }
        let Some(laid) = self.laid.take() else {
            return true;
        };
        paged::lay(ws, &laid);
        let settled = paged::settled(ws, self.frames);
        self.frames += 1;
        if !settled && self.since.elapsed() < paged::PATIENCE {
            self.laid = Some(laid);
            return false;
        }
        let drawn = draw(ws, &laid, self.scale);
        ws.store
            .free_tree(laid.root, &mut ws.effects, &mut Vec::new());
        self.finish(drawn);
        true
    }

    fn fail(mut self: Box<Self>, error: ServiceError) {
        self.finish(Err(error));
    }
}

impl Drawing {
    fn finish(&mut self, result: ServiceResult<Image>) {
        if let Some(done) = self.done.take() {
            done.complete(result);
        }
    }
}

/// Whether this build's device reads a texture back at once.
fn reads_back() -> bool {
    viso_gpu::__per_backend!(
        msl: true,
        hlsl: true,
        spirv: true,
        glsl: true,
        wgsl: false,
        none: true,
    )
}

/// `laid` drawn through `ws`'s renderer at `scale`, or the window's, and
/// read back; the renderer then has the window's frame again.
fn draw(ws: &mut WindowState, laid: &Laid, scale: Option<f32>) -> ServiceResult<Image> {
    ws.resolve_style();
    let scale = scale.unwrap_or(ws.dpi);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let height = laid.height.unwrap_or_else(|| laid.content_height(ws));
    let (width, height) = (
        (laid.width * scale).ceil().max(1.0),
        (height * scale).ceil().max(1.0),
    );
    let mut prims = Vec::new();
    let mut table = TransformTable::default();
    viso_ui::paint_with_transforms(&ws.store, laid.root, &mut prims, &mut table);
    table.update(&ws.store);
    let Some(gpu) = ws.gpu.as_mut() else {
        return Err(ServiceError::Unsupported);
    };
    let largest = gpu.backend.caps().max_texture_size;
    if width > largest as f32 || height > largest as f32 {
        return Err(ServiceError::Failed(format!(
            "a picture of {width} × {height} device pixels is past the device's largest texture, \
             {largest} on a side"
        )));
    }
    let (width, height) = (width as u32, height as u32);
    let target = gpu.backend.create_texture(&TextureDesc {
        width,
        height,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "picture",
    });
    gpu.renderer
        .set_surface_size([width as f32, height as f32], scale);
    gpu.renderer
        .upload_with_transforms(&mut gpu.backend, &prims, table.places());
    gpu.renderer.render_to_texture(
        &mut gpu.backend,
        target,
        [0.0; 4],
        [width as f32 / scale, height as f32 / scale],
    );
    let read = paged::read_back(&mut gpu.backend, target);
    gpu.backend.destroy_texture(target);
    paged::restore(ws);
    let bgra = read.ok_or(ServiceError::Unsupported)?;
    let pixels = (width * height) as usize;
    let mut rgba = Vec::with_capacity(pixels * 4);
    for px in bgra.as_chunks::<4>().0.iter().take(pixels) {
        rgba.extend_from_slice(&paged::straight([px[2], px[1], px[0], px[3]]));
    }
    Ok(Image {
        width,
        height,
        rgba,
    })
}
