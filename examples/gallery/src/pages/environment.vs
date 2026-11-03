// The environment: what a view knows about the window, the device and the
// reader, live.

import gallery::Route
import kit::{Page, Sample, Readout, Note}
import kit::{one_place}

fn class_name(c: SizeClass) -> String {
    match c {
        SizeClass::Compact => "Compact"
        SizeClass::Medium => "Medium"
        SizeClass::Expanded => "Expanded"
    }
}

fn precision(p: PointerPrecision) -> String {
    match p {
        PointerPrecision::fine => "fine"
        PointerPrecision::coarse => "coarse"
        PointerPrecision::unavailable => "none"
    }
}

export component EnvironmentPage {
    computed orientation: String = match env.orientation {
        Orientation::Portrait => "portrait"
        Orientation::Landscape => "landscape"
    }
    computed direction: String = match env.layout_direction {
        LayoutDirection::ltr => "ltr"
        LayoutDirection::rtl => "rtl"
    }
    computed scheme: String = match env.color_scheme {
        ColorScheme::light => "light"
        ColorScheme::dark => "dark"
    }

    view {
        Page {
            page: Route::environment
            Sample {
                title: "The window"
                caption: "env is typed and read-only; a binding that reads a field re-evaluates when that field changes, and nothing else does. Resize the window to watch these."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "size_class"; value: class_name(env.size_class) }
                    Readout { label: "logical_size"; value: "{env.window.logical_size.width} × {env.window.logical_size.height}" }
                    Readout { label: "scale_factor"; value: one_place(env.window.scale_factor as F64) }
                    Readout { label: "orientation"; value: orientation }
                    Readout { label: "constraints.min_width"; value: "{env.constraints.min_width}" }
                }
            }
            Sample {
                title: "Safe area and keyboard"
                caption: "safe_area is what notches, rounded corners and system bars leave of the window; keyboard_inset is the height an on-screen keyboard covers. A SafeArea or KeyboardAvoiding container pads by them for you."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "safe_area.top"; value: "{env.safe_area.top}" }
                    Readout { label: "right"; value: "{env.safe_area.right}" }
                    Readout { label: "bottom"; value: "{env.safe_area.bottom}" }
                    Readout { label: "left"; value: "{env.safe_area.left}" }
                    Readout { label: "keyboard_inset"; value: "{env.keyboard_inset.height}" }
                    Readout { label: "display_features"; value: "{env.display_features.len()}" }
                }
            }
            Sample {
                title: "Input"
                caption: "What the device offers, revised as input arrives: a touch on a laptop's screen turns touch on."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "pointer"; value: precision(env.input.primary_pointer_precision) }
                    Readout { label: "hover"; value: "{env.input.hover_available}" }
                    Readout { label: "keyboard"; value: "{env.input.keyboard_available}" }
                    Readout { label: "touch"; value: "{env.input.touch_available}" }
                    Readout { label: "pen"; value: "{env.input.pen_available}" }
                    Readout { label: "gamepad"; value: "{env.input.gamepad_available}" }
                }
            }
            Sample {
                title: "The reader"
                caption: "The reader's settings: text scale, reduced motion and transparency, high contrast, the locale and its direction, and the color scheme in effect."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "text_scale"; value: one_place(env.text_scale as F64) }
                    Readout { label: "reduced_motion"; value: "{env.reduced_motion}" }
                    Readout { label: "reduced_transparency"; value: "{env.reduced_transparency}" }
                    Readout { label: "high_contrast"; value: "{env.high_contrast}" }
                    Readout { label: "locale"; value: env.locale.tag }
                    Readout { label: "layout_direction"; value: direction }
                    Readout { label: "color_scheme"; value: scheme }
                }
            }
        }
    }
}
