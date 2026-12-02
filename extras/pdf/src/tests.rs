use viso::render::{
    AnalyticEllipse, AnalyticRRect, Border, Corners, ExtendMode, Gradient, GradientKind,
    GradientStop, InterpolationSpace, LayerClip, Path, Quad, RoundMask, Stroke,
};

use super::*;

/// Square glyphs a fifth of an em inset, and rasters of solid red.
struct Fake {
    rasters: usize,
}

impl PageSource for Fake {
    fn glyph(&mut self, _: u32, glyph: u16) -> Option<Glyph> {
        if glyph == 0 {
            return Some(Glyph {
                units_per_em: 1000.0,
                ascender: 800.0,
                descender: -200.0,
                advance: 250.0,
                shape: GlyphShape::Empty,
            });
        }
        let p = |x, y| Point { x, y };
        Some(Glyph {
            units_per_em: 1000.0,
            ascender: 800.0,
            descender: -200.0,
            advance: 600.0,
            shape: GlyphShape::Outline(vec![
                PathCmd::MoveTo(p(100.0, 0.0)),
                PathCmd::LineTo(p(500.0, 0.0)),
                PathCmd::LineTo(p(500.0, 700.0)),
                PathCmd::LineTo(p(100.0, 700.0)),
                PathCmd::Close,
            ]),
        })
    }

    fn raster(&mut self, _: &[Primitive], rect: Rect, scale: f32) -> Option<Raster> {
        self.rasters += 1;
        let (width, height) = (
            (rect.w * scale).ceil() as u32,
            (rect.h * scale).ceil() as u32,
        );
        Some(Raster {
            width,
            height,
            pixels: [255, 0, 0, 128].repeat((width * height) as usize),
        })
    }
}

const RED: Rgba = Rgba::new(1.0, 0.0, 0.0, 1.0);
const BLUE: Rgba = Rgba::new(0.0, 0.0, 1.0, 1.0);

fn sample() -> Vec<Primitive> {
    let stops = vec![
        GradientStop {
            offset: 0.0,
            color: RED,
        },
        GradientStop {
            offset: 1.0,
            color: Rgba::new(0.0, 0.0, 1.0, 0.2),
        },
    ];
    let gradient = |kind, p1| {
        Primitive::Gradient(Gradient {
            rect: Rect::new(20.0, 140.0, 120.0, 80.0),
            kind,
            extend: ExtendMode::Repeat,
            p0: Point { x: 80.0, y: 180.0 },
            p1,
            stops: stops.clone(),
            interp: InterpolationSpace::Srgb,
            mask: None,
        })
    };
    vec![
        Primitive::Quad(Quad {
            rect: Rect::new(10.0, 10.0, 200.0, 100.0),
            color: Rgba::new(0.9, 0.9, 0.9, 1.0),
            radius: 12.0,
            border: Border {
                width: 2.0,
                color: BLUE,
            },
        }),
        Primitive::AnalyticRRect(AnalyticRRect {
            rect: Rect::new(230.0, 10.0, 100.0, 100.0),
            color: Rgba::new(0.0, 0.5, 0.0, 0.5),
            radius: Corners {
                left_top: 30.0,
                right_top: 0.0,
                right_bottom: 10.0,
                left_bottom: 0.0,
                ..Corners::SHARP
            },
            border: Border::NONE,
        }),
        Primitive::AnalyticEllipse(AnalyticEllipse {
            rect: Rect::new(350.0, 10.0, 80.0, 60.0),
            color: RED,
            border: Border {
                width: 4.0,
                color: BLUE,
            },
        }),
        gradient(GradientKind::Linear, Point { x: 140.0, y: 180.0 }),
        Primitive::Layer(LayerClip {
            clip: Rect::new(60.0, 150.0, 140.0, 100.0),
            opacity: 0.5,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::ClipCorners(Corners::uniform(20.0)),
        gradient(GradientKind::Radial, Point { x: 60.0, y: 0.0 }),
        Primitive::LayerEnd,
        Primitive::Gradient(Gradient {
            rect: Rect::new(320.0, 140.0, 120.0, 80.0),
            kind: GradientKind::Sweep,
            extend: ExtendMode::Clamp,
            p0: Point { x: 380.0, y: 180.0 },
            p1: Point { x: 0.0, y: 0.0 },
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: RED,
                },
                GradientStop {
                    offset: 0.5,
                    color: Rgba::new(0.0, 1.0, 0.0, 1.0),
                },
                GradientStop {
                    offset: 1.0,
                    color: BLUE,
                },
            ],
            interp: InterpolationSpace::Srgb,
            mask: None,
        }),
        Primitive::Path(Box::new(Path {
            cmds: vec![
                PathCmd::MoveTo(Point { x: 20.0, y: 260.0 }),
                PathCmd::QuadTo(Point { x: 80.0, y: 230.0 }, Point { x: 140.0, y: 260.0 }),
                PathCmd::LineTo(Point { x: 80.0, y: 320.0 }),
                PathCmd::Close,
            ],
            fill: Some(BLUE),
            stroke: Some(Stroke::new(3.0, RED)),
            shadow: None,
            paint: Default::default(),
        })),
        Primitive::Image(viso::render::ImageDraw::new(
            Rect::new(200.0, 260.0, 60.0, 40.0),
            viso::render::TextureId::new(7),
        )),
    ]
}

fn text() -> TextRun {
    TextRun {
        face: 3,
        size: 20.0,
        color: Rgba::new(0.0, 0.0, 0.0, 1.0),
        glyphs: "Hi there"
            .chars()
            .enumerate()
            .map(|(i, ch)| TextGlyph {
                glyph: if ch == ' ' { 0 } else { ch as u16 },
                origin: [20.0 + i as f32 * 12.0, 380.0],
                text: ch.to_string().into(),
            })
            .collect(),
    }
}

fn part<'a>(draws: &'a [Draw<'a>], origin_y: f32) -> PagePart<'a> {
    PagePart {
        area: Rect::new(36.0, 36.0, 523.0, 300.0),
        scale: 0.75,
        origin: [0.0, origin_y],
        draws,
        places: &[],
    }
}

fn document() -> (Vec<u8>, usize) {
    let prims = sample();
    let run = text();
    let mut draws: Vec<Draw<'_>> = prims.iter().map(Draw::Primitive).collect();
    draws.push(Draw::Text(&run));
    let mut source = Fake { rasters: 0 };
    let mut doc = Document::new(Info {
        title: Some("Viso – sample".into()),
        lang: Some("en".into()),
        ..Info::default()
    });
    let size = [595.0, 842.0];
    doc.page(size, &[part(&draws, 0.0)], &mut source);
    doc.page(size, &[part(&draws, 400.0)], &mut source);
    doc.page(size, &[part(&draws, 0.0)], &mut source);
    (doc.finish(), source.rasters)
}

#[test]
fn a_document_is_a_well_formed_file() {
    let (bytes, _) = document();
    if let Some(path) = std::env::var_os("VISO_PDF_OUT") {
        std::fs::write(path, &bytes).unwrap();
    }
    assert!(bytes.starts_with(b"%PDF-1.7"));
    assert!(bytes.ends_with(b"%%EOF\n"));
    // Every cross-reference entry points at its object's header.
    let find = |needle: &[u8]| {
        bytes
            .windows(needle.len())
            .rposition(|w| w == needle)
            .unwrap()
    };
    let xref = find(b"\nxref\n") + 1;
    let table = String::from_utf8(bytes[xref..].to_vec()).unwrap();
    let mut lines = table.lines().skip(1);
    let count: usize = lines.next().unwrap()[2..].parse().unwrap();
    lines.next();
    for n in 1..count {
        let offset: usize = lines.next().unwrap()[..10].parse().unwrap();
        assert!(
            bytes[offset..].starts_with(format!("{n} 0 obj").as_bytes()),
            "object {n} is where the table says"
        );
    }
    let startxref: usize = table[table.rfind("startxref\n").unwrap() + 10..]
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(startxref, xref);
}

#[test]
fn glyphs_and_rasters_are_written_once() {
    let (bytes, rasters) = document();
    let s = String::from_utf8_lossy(&bytes);
    assert_eq!(
        rasters, 1,
        "the image rasters once for both pages showing it"
    );
    assert_eq!(
        s.matches("/Subtype/Type3").count(),
        1,
        "one font for the face"
    );
    assert_eq!(s.matches("/Type/Page/").count(), 3);
}

#[test]
fn an_isolated_layer_is_an_isolated_group() {
    let masked = Primitive::Gradient(Gradient {
        rect: Rect::new(20.0, 20.0, 120.0, 80.0),
        kind: GradientKind::Linear,
        extend: ExtendMode::Clamp,
        p0: Point { x: 20.0, y: 20.0 },
        p1: Point { x: 140.0, y: 20.0 },
        stops: vec![
            GradientStop {
                offset: 0.0,
                color: RED,
            },
            GradientStop {
                offset: 1.0,
                color: BLUE,
            },
        ],
        interp: InterpolationSpace::Srgb,
        mask: Some(RoundMask {
            rect: Rect::new(30.0, 30.0, 100.0, 60.0),
            radius: Corners::uniform(12.0),
        }),
    });
    let prims = [
        Primitive::Layer(LayerClip {
            clip: Rect::new(10.0, 10.0, 200.0, 120.0),
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::Isolate,
        masked,
        Primitive::LayerEnd,
    ];
    let draws: Vec<Draw<'_>> = prims.iter().map(Draw::Primitive).collect();
    let mut doc = Document::new(Info::default());
    doc.page(
        [595.0, 842.0],
        &[part(&draws, 0.0)],
        &mut Fake { rasters: 0 },
    );
    let bytes = doc.finish();
    let s = String::from_utf8_lossy(&bytes);
    assert_eq!(
        s.matches("/Group<</S/Transparency/CS/DeviceRGB/I true>>/Resources")
            .count(),
        1,
        "the opaque layer still draws as a group of its own"
    );
}

#[test]
fn a_filtered_layer_draws_as_one_raster() {
    let prims = [
        Primitive::Layer(LayerClip {
            clip: Rect::new(10.0, 10.0, 200.0, 120.0),
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }),
        Primitive::LayerFilter(Box::new(viso::render::LayerFilter::Morphology {
            radius: [2.0, 2.0],
            dilate: true,
        })),
        Primitive::Quad(Quad {
            rect: Rect::new(20.0, 20.0, 100.0, 60.0),
            color: RED,
            radius: 0.0,
            border: Border {
                width: 0.0,
                color: BLUE,
            },
        }),
        Primitive::Quad(Quad {
            rect: Rect::new(60.0, 50.0, 100.0, 60.0),
            color: BLUE,
            radius: 0.0,
            border: Border {
                width: 0.0,
                color: BLUE,
            },
        }),
        Primitive::LayerEnd,
    ];
    let draws: Vec<Draw<'_>> = prims.iter().map(Draw::Primitive).collect();
    let mut doc = Document::new(Info::default());
    let mut source = Fake { rasters: 0 };
    doc.page([595.0, 842.0], &[part(&draws, 0.0)], &mut source);
    assert_eq!(source.rasters, 1, "the layer and its content in one raster");
    let bytes = doc.finish();
    let s = String::from_utf8_lossy(&bytes);
    assert!(!s.contains(" rg"), "no quad of it filled as a vector");
}

/// A run of `s` at `x`, `y`, a glyph every 12 pixels.
fn line(s: &str, x: f32, y: f32) -> TextRun {
    TextRun {
        face: 1,
        size: 20.0,
        color: Rgba::new(0.0, 0.0, 0.0, 1.0),
        glyphs: s
            .chars()
            .enumerate()
            .map(|(i, ch)| TextGlyph {
                glyph: if ch == ' ' { 0 } else { ch as u16 },
                origin: [x + i as f32 * 12.0, y],
                text: ch.to_string().into(),
            })
            .collect(),
    }
}

/// The bookmarks the tagged document is written with.
fn bookmarks() -> Vec<Outline> {
    vec![
        Outline::new("Title", Destination::at(0, 45.0)).children(vec![Outline {
            color: Some([0.5, 0.0, 1.0]),
            bold: true,
            ..Outline::new(
                "List",
                Destination {
                    page: 0,
                    fit: Fit::Xyz {
                        left: Some(20.0),
                        top: Some(135.0),
                        zoom: Some(2.0),
                    },
                },
            )
        }]),
        Outline {
            italic: true,
            ..Outline::new("Second", Destination::page(1))
        },
        Outline::new(
            "Figure",
            Destination {
                page: 0,
                fit: Fit::Rect(Rect::new(10.0, 20.0, 100.0, 50.0)),
            },
        ),
    ]
}

/// Two pages of headings, paragraphs, a list and a figure, tagged when
/// `tagged`, under a header no element holds.
fn report(tagged: bool) -> Vec<u8> {
    let page1 = [
        line("Report header", 20.0, 20.0),
        line("Title", 20.0, 60.0),
        line("First paragraph", 20.0, 100.0),
        line("Second para", 20.0, 140.0),
        line("1.", 20.0, 180.0),
        line("Apples", 60.0, 180.0),
        line("2.", 20.0, 220.0),
        line("Pears", 60.0, 220.0),
    ];
    let translucent = Primitive::Layer(LayerClip {
        clip: Rect::new(0.0, 120.0, 400.0, 40.0),
        opacity: 0.5,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    });
    let figure = Primitive::Quad(Quad {
        rect: Rect::new(20.0, 260.0, 80.0, 60.0),
        color: BLUE,
        radius: 0.0,
        border: Border::NONE,
    });
    let draws1 = [
        Draw::Text(&page1[0]),
        Draw::Text(&page1[1]),
        Draw::Text(&page1[2]),
        Draw::Primitive(&translucent),
        Draw::Text(&page1[3]),
        Draw::Primitive(&Primitive::LayerEnd),
        Draw::Text(&page1[4]),
        Draw::Text(&page1[5]),
        Draw::Text(&page1[6]),
        Draw::Text(&page1[7]),
        Draw::Primitive(&figure),
    ];
    let page2 = [line("Second", 20.0, 60.0), line("Last words", 20.0, 100.0)];
    let draws2 = [Draw::Text(&page2[0]), Draw::Text(&page2[1])];
    let mut doc = Document::new(Info {
        title: Some("Report".into()),
        lang: Some("en-GB".into()),
        ..Info::default()
    });
    let mut source = Fake { rasters: 0 };
    let size = [595.0, 842.0];
    if !tagged {
        doc.page(size, &[part(&draws1, 0.0)], &mut source);
        doc.page(size, &[part(&draws2, 0.0)], &mut source);
        return doc.finish();
    }
    let root = doc.tag(None, Tag::new(StructType::Document));
    let h1 = doc.tag(Some(root), Tag::new(StructType::H1).title("Title"));
    let p1 = doc.tag(Some(root), Tag::new(StructType::P));
    let p2 = doc.tag(Some(root), Tag::new(StructType::P).lang("en-US"));
    let list = doc.tag(Some(root), Tag::new(StructType::L));
    let mut items = Vec::new();
    for _ in 0..2 {
        let li = doc.tag(Some(list), Tag::new(StructType::Li));
        let lbl = doc.tag(Some(li), Tag::new(StructType::Lbl));
        let body = doc.tag(Some(li), Tag::new(StructType::LBody));
        items.push((lbl, body));
    }
    let fig = doc.tag(Some(root), Tag::new(StructType::Figure).alt("A blue box"));
    let h2 = doc.tag(Some(root), Tag::new(StructType::H2).role("SubHeading"));
    let p3 = doc.tag(Some(root), Tag::new(StructType::P));
    let mark = |draws: std::ops::Range<usize>, tag| Marked {
        part: 0,
        draws,
        tag,
    };
    doc.page_tagged(
        size,
        &[part(&draws1, 0.0)],
        &mut source,
        &[
            mark(1..2, h1),
            mark(2..3, p1),
            // Inside the translucent layer: its group's stream.
            mark(4..5, p2),
            mark(6..7, items[0].0),
            mark(7..8, items[0].1),
            mark(8..9, items[1].0),
            mark(9..10, items[1].1),
            mark(10..11, fig),
        ],
    );
    doc.page_tagged(
        size,
        &[part(&draws2, 0.0)],
        &mut source,
        &[mark(0..1, h2), mark(1..2, p3)],
    );
    doc.outline(bookmarks());
    doc.finish()
}

#[test]
fn a_tagged_document_reads_back_its_structure_outline_and_text() {
    let bytes = report(true);
    let s = String::from_utf8_lossy(&bytes);
    assert!(s.contains("/MarkInfo<</Marked true>>"));
    assert!(s.contains("/Lang(en-GB)"));
    assert!(s.contains("/RoleMap<</SubHeading/H2>>"));
    let doc = read::Document::parse(bytes).unwrap();

    let tree = doc.structure().expect("the document is tagged");
    assert_eq!(tree.roots, [0]);
    let kinds: Vec<&StructType> = tree.elements.iter().map(|e| &e.kind).collect();
    use StructType as S;
    assert_eq!(
        kinds,
        [
            &S::Document,
            &S::H1,
            &S::P,
            &S::P,
            &S::L,
            &S::Li,
            &S::Lbl,
            &S::LBody,
            &S::Li,
            &S::Lbl,
            &S::LBody,
            &S::Figure,
            &S::H2,
            &S::P
        ]
    );
    let h1 = &tree.elements[1];
    assert_eq!(h1.title.as_deref(), Some("Title"));
    assert_eq!(h1.page, Some(0));
    assert_eq!(h1.parent, Some(0));
    assert_eq!(tree.elements[3].lang.as_deref(), Some("en-US"));
    assert_eq!(tree.elements[11].alt.as_deref(), Some("A blue box"));
    let h2 = &tree.elements[12];
    assert_eq!(h2.role.as_deref(), Some("SubHeading"));
    assert_eq!(h2.page, Some(1));
    // The paragraph in the translucent layer is marked in its group's form.
    let read::StructKid::Content {
        stream: Some(form), ..
    } = tree.elements[3].kids[0]
    else {
        panic!(
            "the layer's paragraph is in a form: {:?}",
            tree.elements[3].kids
        );
    };
    // Every marked-content kid maps back to its element.
    for (i, e) in tree.elements.iter().enumerate() {
        for kid in &e.kids {
            if let read::StructKid::Content { page, stream, mcid } = *kid {
                assert_eq!(tree.owner(page.unwrap(), stream, mcid), Some(i));
            }
        }
    }

    let marked = doc.marked_text(0);
    let texts: Vec<(Option<u32>, u32, &str)> = marked
        .iter()
        .map(|m| (m.stream, m.mcid, m.text.as_str()))
        .collect();
    assert_eq!(
        texts,
        [
            (None, 0, "Title"),
            (None, 1, "First paragraph"),
            (Some(form), 0, "Second para"),
            (None, 2, "1."),
            (None, 3, "Apples"),
            (None, 4, "2."),
            (None, 5, "Pears"),
        ],
        "the header is an artifact, under no identifier"
    );

    let blocks = doc.text_blocks();
    let got: Vec<(&StructType, &str, Option<usize>)> = blocks
        .iter()
        .map(|b| (&b.kind, b.text.as_str(), b.page))
        .collect();
    assert_eq!(
        got,
        [
            (&S::H1, "Title", Some(0)),
            (&S::P, "First paragraph", Some(0)),
            (&S::P, "Second para", Some(0)),
            (&S::Li, "1. Apples", Some(0)),
            (&S::Li, "2. Pears", Some(0)),
            (&S::Figure, "A blue box", Some(0)),
            (&S::H2, "Second", Some(1)),
            (&S::P, "Last words", Some(1)),
        ]
    );
    assert_eq!(
        doc.text(),
        "Title\nFirst paragraph\nSecond para\n1. Apples\n2. Pears\nA blue box\nSecond\nLast words"
    );

    assert_eq!(doc.outline(), bookmarks());
}

#[test]
fn an_untagged_document_reads_in_page_order() {
    let doc = read::Document::parse(report(false)).unwrap();
    assert!(doc.structure().is_none());
    assert!(doc.outline().is_empty());
    let text = doc.text();
    assert!(
        text.starts_with("Report header\nTitle\nFirst paragraph\nSecond para\n1. Apples"),
        "{text}"
    );
}

/// A file of `objects`, numbered from 1, the first the catalog.
fn file(objects: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut at = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).as_bytes());
    for a in at {
        out.extend_from_slice(format!("{a:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn a_hand_written_tagged_file_reads_in_logical_order() {
    let content = "/Artifact BMC BT /F1 10 Tf 10 190 Td (Page 1) Tj ET EMC\n\
        /Para <</MCID 1>> BDC BT /F1 12 Tf 10 100 Td (second) Tj ET EMC\n\
        /Head <</MCID 0>> BDC BT /F1 12 Tf 10 150 Td (Heading) Tj ET EMC\n\
        /Span /Logo BDC BT /F1 12 Tf 10 80 Td (xyz) Tj ET EMC";
    let stream = format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let bytes = file(&[
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo << /Marked true >> \
         /Outlines 10 0 R /Names << /Dests 13 0 R >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
         /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> \
         /Properties << /Logo << /MCID 2 >> >> >> /StructParents 0 >>",
        &stream,
        "<< /Type /StructTreeRoot /K 6 0 R /ParentTree << /Nums [0 [7 0 R 8 0 R 9 0 R]] >> \
         /RoleMap << /Head /Title2 /Title2 /H1 /Para /P >> >>",
        "<< /Type /StructElem /S /Document /P 5 0 R /K [7 0 R 8 0 R 9 0 R] /Lang (en) >>",
        "<< /Type /StructElem /S /Head /P 6 0 R /Pg 3 0 R /K 0 /T (Intro) >>",
        "<< /Type /StructElem /S /Para /P 6 0 R /K << /Type /MCR /Pg 3 0 R /MCID 1 >> \
         /ActualText (Second paragraph) >>",
        "<< /Type /StructElem /S /Figure /P 6 0 R /Pg 3 0 R /K [2] /Alt (A logo) >>",
        "<< /Type /Outlines /First 11 0 R /Last 12 0 R /Count 2 >>",
        "<< /Title (Intro) /Parent 10 0 R /Next 12 0 R /Dest (intro) /C [1 0 0] /F 2 >>",
        "<< /Title (Body) /Parent 10 0 R /Prev 11 0 R /A << /S /GoTo /D [3 0 R /FitH 120] >> >>",
        "<< /Names [(intro) [3 0 R /XYZ 10 160 0]] >>",
    ]);
    let doc = read::Document::parse(bytes).unwrap();

    let tree = doc.structure().unwrap();
    use StructType as S;
    let head = &tree.elements[1];
    assert_eq!(head.kind, S::H1, "the role map is followed through");
    assert_eq!(head.role.as_deref(), Some("Head"));
    assert_eq!(head.title.as_deref(), Some("Intro"));
    assert_eq!(
        head.kids,
        [read::StructKid::Content {
            page: Some(0),
            stream: None,
            mcid: 0
        }]
    );
    assert_eq!(tree.elements[0].lang.as_deref(), Some("en"));
    assert_eq!(tree.elements[2].kind, S::P);
    assert_eq!(tree.owner(0, None, 2), Some(3));

    let marked: Vec<(u32, String)> = doc
        .marked_text(0)
        .into_iter()
        .map(|m| (m.mcid, m.text))
        .collect();
    assert_eq!(
        marked,
        [
            (1, "second".to_owned()),
            (0, "Heading".to_owned()),
            (2, "xyz".to_owned())
        ]
    );
    assert_eq!(doc.text(), "Heading\nSecond paragraph\nA logo");

    assert_eq!(
        doc.outline(),
        [
            Outline {
                title: "Intro".into(),
                dest: Some(Destination {
                    page: 0,
                    fit: Fit::Xyz {
                        left: Some(10.0),
                        top: Some(40.0),
                        zoom: None
                    }
                }),
                color: Some([1.0, 0.0, 0.0]),
                bold: true,
                ..Outline::default()
            },
            Outline {
                title: "Body".into(),
                dest: Some(Destination {
                    page: 0,
                    fit: Fit::Width { top: Some(80.0) }
                }),
                ..Outline::default()
            },
        ]
    );
}
