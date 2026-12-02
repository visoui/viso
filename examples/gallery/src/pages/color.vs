// The color picker: a square of saturation and value beside hue and
// opacity bars, or a wheel of hue around the square; and colors past what
// sRGB shows.

import viso::color
import gallery::Route
import kit::{Page, Sample, Note}

// A swatch of color on a checkerboard, so its opacity shows.
component Swatch {
    input color: Color
    input label: String

    view {
        Column {
            gap: 6dp
            align: Align::center
            Stack {
                width: 72dp
                height: 72dp
                corner_radius: 12dp
                clip: true
                border: Border { width: 1dp, color: theme.colors.outline }
                Column {
                    width: fill
                    height: fill
                    background: Fill::image { asset: asset("photos/checker.png"), fit: ImageFit::tile }
                }
                Column { width: fill; height: fill; background: color }
            }
            Text(label) { font_size: 12sp; color: theme.colors.muted }
        }
    }
}

export component ColorPage {
    state accent: Color = #3b6cf0
    state paint: Color = #e8590c
    state ink: Color = #2b8a3e

    view {
        Page {
            page: Route::color_picking
            Sample {
                title: "Square and bars"
                caption: "ColorPicker binds value both ways. Its parts are built inside it: the square, a hue bar, an opacity bar, and a hex field beside a swatch. Each is a slider or a text field to assistive technology."
                Row {
                    gap: 24dp
                    align: Align::start
                    ColorPicker { label: "Accent"; bind value <=> accent }
                    Swatch { color: accent; label: "Accent" }
                }
            }
            Sample {
                title: "Wheel, no opacity"
                caption: "wheel: true rings the square with a wheel of hue in place of the bar; alpha: false keeps the color opaque and drops the opacity bar."
                Row {
                    gap: 24dp
                    align: Align::start
                    ColorPicker { label: "Paint"; wheel: true; alpha: false; bind value <=> paint }
                    Swatch { color: paint; label: "Paint" }
                }
            }
            Sample {
                title: "Bound to the page"
                caption: "The chosen color is a state like any other: here it fills the card below and the text on it."
                ColorPicker { label: "Ink"; width: 320dp; max_width: 100%; bind value <=> ink }
                Row {
                    width: fill
                    padding: 16dp
                    corner_radius: 12dp
                    background: ink
                    Text("A card in the chosen color") { color: #ffffff; font_weight: FontWeight::semibold }
                }
                Note { text: "Drag on the square or the bars, or type a hex color such as #ff8800 into the field and press Enter." }
            }
            Sample {
                title: "Past sRGB"
                caption: "color::p3 names Display P3's wider gamut and color::linear light past SDR white. While one is on screen the window draws into an extended-range surface; on an HDR or EDR display the bright swatches glow past the white beside them, and elsewhere they are mapped into what the display shows, their hue kept."
                Wrap {
                    gap: 16dp
                    row_gap: 12dp
                    Swatch { color: #ff0000; label: "sRGB red" }
                    Swatch { color: color::p3(1.0, 0.0, 0.0); label: "P3 red" }
                    Swatch { color: #00ff00; label: "sRGB green" }
                    Swatch { color: color::p3(0.0, 1.0, 0.0); label: "P3 green" }
                }
                Wrap {
                    gap: 16dp
                    row_gap: 12dp
                    Swatch { color: #ffffff; label: "SDR white" }
                    Swatch { color: color::linear(2.0, 2.0, 2.0); label: "2× white" }
                    Swatch { color: color::linear(4.0, 4.0, 4.0); label: "4× white" }
                    Swatch { color: color::linear(4.0, 1.6, 0.4); label: "4× amber" }
                }
                Image(asset("photos/light_ramp.hdr")) {
                    width: fill
                    height: 96dp
                    corner_radius: 12dp
                    fit: ImageFit::fill
                    semantics.label: "Ramps of white, amber and blue light from black to eight times SDR white"
                }
                Note { text: "An HDR picture (Radiance .hdr or OpenEXR) is drawn the same way: these ramps climb to eight times SDR white, a tick at each whole multiple, and what passes the display's headroom rolls off into it." }
            }
        }
    }
}
