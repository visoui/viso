// The color picker: a square of saturation and value beside hue and
// opacity bars, or a wheel of hue around the square.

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
        }
    }
}
