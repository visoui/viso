// Images: how a picture fits its box, tints, rounded corners, the fills a
// box paints with — gradients and tiled images — and a QR code drawn from
// text.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

fn fit_of(at: U32) -> ImageFit {
    match at {
        0 => contain
        1 => cover
        2 => fill
        _ => tile
    }
}

// A picture in a box, captioned.
component Framed {
    input caption: String
    input fit: ImageFit
    input source: ImageAsset = asset("photos/portrait.png")

    view {
        Column {
            gap: 6dp
            align: center
            Stack {
                width: 180dp
                height: 120dp
                corner_radius: 10dp
                background: image { asset: asset("photos/checker.png"), fit: tile, opacity: 0.35 }
                border: { width: 1dp, color: theme.colors.outline }
                clip: true
                Image(source) {
                    width: fill
                    height: fill
                    fit: fit
                    semantics.label: caption
                }
            }
            Text(caption) { font_size: 12sp; color: theme.colors.muted }
        }
    }
}

export component ImagesPage {
    state fit_at: U32 = 1
    state tinted = false
    state qr_text = "https://viso.dev"

    view {
        Page {
            page: images
            Sample {
                title: "Fit"
                caption: "A square picture in a wide box: contain shows all of it, cover fills the box and crops, fill stretches; tile repeats a picture at its own size."
                Wrap {
                    width: fill
                    gap: 14dp
                    row_gap: 14dp
                    Framed { caption: "contain"; fit: contain }
                    Framed { caption: "cover"; fit: cover }
                    Framed { caption: "fill"; fit: fill }
                    Framed { caption: "tile, a small pattern"; fit: tile; source: asset("photos/checker.png") }
                }
            }
            Sample {
                title: "A photo, rounded and tinted"
                caption: "corner_radius clips the picture with the box; tint multiplies its pixels, so a white mark takes any color."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: center
                    SegmentedControl {
                        width: 300dp
                        max_width: 100%
                        semantics.label: "Fit"
                        bind selected <=> fit_at
                        Text("contain")
                        Text("cover")
                        Text("fill")
                        Text("tile")
                    }
                    CheckBox("Tint") { bind checked <=> tinted }
                }
                Image(asset("photos/landscape.png")) {
                    width: fill
                    height: 240dp
                    corner_radius: 16dp
                    fit: fit_of(fit_at)
                    tint: if tinted { Some(#ffb07a) } else { None }
                    semantics.label: "A landscape at dusk"
                }
            }
            Sample {
                title: "Fills"
                caption: "A box's background is a list of layers, bottom first: a color, a linear or radial gradient with stops, an image fitted or tiled. Gradients interpolate in linear RGB."
                Wrap {
                    width: fill
                    gap: 12dp
                    row_gap: 12dp
                    Stack { width: 150dp; height: 100dp; corner_radius: 12dp; background: linear { angle: 90deg, colors: [#3b6cf0, #e64980] } }
                    Stack { width: 150dp; height: 100dp; corner_radius: 12dp; background: linear { angle: 180deg, colors: [#ffd43b, #f08c00, #e8590c], stops: [0.0, 0.6, 1.0] } }
                    Stack { width: 150dp; height: 100dp; corner_radius: 12dp; background: radial { x: 0.3, y: 0.3, colors: [#ffffff, #7048e8] } }
                    Stack {
                        width: 150dp
                        height: 100dp
                        corner_radius: 12dp
                        background: [
                            #1098ad,
                            image { asset: asset("photos/checker.png"), fit: tile, opacity: 0.25 },
                            linear { colors: [#ffffffb0, #ffffff20, #ffffff00], stops: [0.0, 0.5, 0.5], inset: { top: 1dp, start: 2dp, end: 2dp } },
                        ]
                    }
                }
                Note { text: "The last box has three layers: a color, a tiled image at a quarter opacity, and a hard-stopped gloss on its upper half." }
            }
            Sample {
                title: "QR code"
                caption: "A QrCode encodes its text as it changes, in black on white with its quiet zone, or in the theme's colors when themed."
                TextInput { width: 320dp; semantics.label: "QR text"; bind value <=> qr_text }
                Row {
                    gap: 14dp
                    QrCode(qr_text) { width: 140dp; height: 140dp; label: "QR code of the text" }
                    QrCode(qr_text) { width: 140dp; height: 140dp; themed: true; label: "Themed QR code of the text" }
                }
            }
        }
    }
}
