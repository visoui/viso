//! PDF documents of views: a view laid out at the width of a page and cut
//! into pages, drawn as vectors with its text as text.
//!
//! [`export`] takes a [`Pdf`] — the view, built like any other with a
//! [`BuildCx`], the paper it goes on and what the document says about
//! itself — and answers with the file's bytes once the view's text and
//! images are ready, a frame or a few later. The window it is built in lends
//! it its fonts, theme and images; nothing of it shows there.
//!
//! ```no_run
//! use viso::ui::{BuildCx, FlexStyle};
//! use viso_pdf::{Margins, PageSize, Pdf};
//!
//! fn invoice(cx: &mut BuildCx<'_>) {
//!     cx.flex(FlexStyle::default(), |_cx| {
//!         // The lines of the invoice.
//!     });
//! }
//!
//! let reply = viso_pdf::export(
//!     Pdf::new(invoice)
//!         .size(PageSize::A4)
//!         .margins(Margins::all(48.0))
//!         .title("Invoice 42")
//!         .footer(|cx, page| {
//!             let _ = (cx, page.number, page.count);
//!         }),
//! );
//! // `reply` resolves to the bytes: write them to a file, share them, or
//! // hand them to the system's print dialog.
//! # drop(reply);
//! ```
//!
//! The pages are the view's [paged capture](viso::paged): it holds the view
//! at [`Pdf::scale`] points per pixel, 0.75 by default, breaks pages between
//! lines of text and around images and other leaves, at each
//! [`page_break`] and around each box under [`keep_together`], and builds a
//! header and a footer for each page in its margins.
//!
//! What draws as vectors: boxes and their borders, paths, gradients, meshes,
//! clips, translucent and blended groups, color effects; text as glyph
//! outlines a reader selects, searches and copies. Images, shadows, shader
//! brushes and 3D scenes draw as rasters at [`Pdf::raster_dpi`], 300 by
//! default; a frosted surface shows its border alone, having no backdrop to
//! blur. On the web, and on a GLES device, the rasters are left out.

use viso::paged::{self, Paged};
use viso::services::Reply;
use viso::ui::BuildCx;

pub use viso::paged::{Margins, PageNumber, PageSize, keep_together, page_break};

use crate::{Document, Info, RASTER_DPI};

/// A document to write: a view, the paper it goes on and what it says about
/// itself.
pub struct Pdf {
    paged: Paged,
    raster_dpi: f32,
    info: Info,
}

impl Pdf {
    /// A document of the view `view` builds, on A4 with half-inch margins.
    pub fn new(view: impl FnOnce(&mut BuildCx<'_>) + 'static) -> Pdf {
        Pdf {
            paged: Paged::new(view),
            raster_dpi: RASTER_DPI,
            info: Info::default(),
        }
    }

    pub fn size(mut self, size: PageSize) -> Pdf {
        self.paged = self.paged.size(size);
        self
    }

    pub fn margins(mut self, margins: Margins) -> Pdf {
        self.paged = self.paged.margins(margins);
        self
    }

    /// How many points a pixel of the view takes on paper; 0.75 by default.
    pub fn scale(mut self, points_per_pixel: f32) -> Pdf {
        self.paged = self.paged.scale(points_per_pixel);
        self
    }

    /// The resolution what has no vector form draws at, in pixels per inch.
    pub fn raster_dpi(mut self, dpi: f32) -> Pdf {
        self.raster_dpi = dpi;
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Pdf {
        self.info.title = Some(title.into());
        self
    }

    pub fn author(mut self, author: impl Into<String>) -> Pdf {
        self.info.author = Some(author.into());
        self
    }

    pub fn subject(mut self, subject: impl Into<String>) -> Pdf {
        self.info.subject = Some(subject.into());
        self
    }

    pub fn keywords(mut self, keywords: impl Into<String>) -> Pdf {
        self.info.keywords = Some(keywords.into());
        self
    }

    /// The app that made it.
    pub fn creator(mut self, creator: impl Into<String>) -> Pdf {
        self.info.creator = Some(creator.into());
        self
    }

    /// The language the document is written in, a BCP 47 tag.
    pub fn lang(mut self, lang: impl Into<String>) -> Pdf {
        self.info.lang = Some(lang.into());
        self
    }

    /// Builds a header in each page's top margin.
    pub fn header(mut self, header: impl Fn(&mut BuildCx<'_>, PageNumber) + 'static) -> Pdf {
        self.paged = self.paged.header(header);
        self
    }

    /// Builds a footer in each page's bottom margin.
    pub fn footer(mut self, footer: impl Fn(&mut BuildCx<'_>, PageNumber) + 'static) -> Pdf {
        self.paged = self.paged.footer(footer);
        self
    }
}

/// Writes `pdf`, answering with the file's bytes once its view is laid out
/// with its text and images: a frame or a few after the call returns.
/// Callable from anywhere on the app's thread. It is built in the app's
/// first window; with none open it fails with
/// [`ServiceError::Unsupported`](viso::services::ServiceError::Unsupported).
pub fn export(pdf: Pdf) -> Reply<Vec<u8>> {
    let Pdf {
        paged,
        raster_dpi,
        info,
    } = pdf;
    paged::capture(paged, move |capture| {
        let mut doc = Document::new(info);
        doc.set_raster_dpi(raster_dpi);
        for page in capture.pages() {
            doc.page(page.size, &page.parts, capture);
        }
        doc.finish()
    })
}
