// Icons: SVG marks drawn white and tinted to any color at any size, and the
// framework's own glyphs.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

// One icon, captioned with its name.
component IconCell {
    input name: String
    input color: Color
    input size: F32

    view {
        Column {
            width: 88dp
            gap: 6dp
            align: Align::center
            padding: EdgeInsets { top: 10dp, bottom: 8dp }
            corner_radius: 10dp
            background: theme.colors.background
            Svg(icon(name)) {
                width: size * 1dp
                height: size * 1dp
                tint: Option::Some(color)
                semantics.label: name
            }
            Text(name) { font_size: 11sp; color: theme.colors.muted }
        }
    }
}

// The icon named `name`.
fn icon(name: String) -> SvgAsset {
    match name {
        "home" => asset("icons/home.svg")
        "search" => asset("icons/search.svg")
        "heart" => asset("icons/heart.svg")
        "star" => asset("icons/star.svg")
        "bell" => asset("icons/bell.svg")
        "gear" => asset("icons/gear.svg")
        "user" => asset("icons/user.svg")
        "mail" => asset("icons/mail.svg")
        "trash" => asset("icons/trash.svg")
        "plus" => asset("icons/plus.svg")
        "check" => asset("icons/check.svg")
        "close" => asset("icons/close.svg")
        "menu" => asset("icons/menu.svg")
        "sun" => asset("icons/sun.svg")
        "moon" => asset("icons/moon.svg")
        "download" => asset("icons/download.svg")
        "share" => asset("icons/share.svg")
        "edit" => asset("icons/edit.svg")
        "folder" => asset("icons/folder.svg")
        _ => asset("icons/grip.svg")
    }
}

fn names() -> List<String> {
    ["home", "search", "heart", "star", "bell", "gear", "user", "mail", "trash", "plus", "check", "close", "menu", "sun", "moon", "download", "share", "edit", "folder", "grip"]
}

fn swatch(at: U32) -> Color {
    match at {
        0 => #1f2328
        1 => #3b6cf0
        2 => #0ca678
        _ => #e64980
    }
}

export component IconsPage {
    state size: F32 = 24.0
    state color_at: U32 = 0

    view {
        Page {
            page: Route::icons
            Sample {
                title: "SVG icons"
                caption: "An Svg draws vector paths at any size without blurring; tint multiplies every fill and stroke, so icons drawn in white take the color given. These are the gallery's own, in its assets."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Text("Size")
                    Slider { width: 200dp; min: 12.0; max: 48.0; step: Option::Some(4.0); semantics.label: "Icon size"; bind value <=> size }
                    Readout { label: "size"; value: "{size as I64}dp" }
                    SegmentedControl {
                        width: 240dp
                        max_width: 100%
                        semantics.label: "Color"
                        bind selected <=> color_at
                        Text("Ink")
                        Text("Blue")
                        Text("Green")
                        Text("Pink")
                    }
                }
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    for name in names() key name {
                        IconCell { name: name; color: swatch(color_at); size: size }
                    }
                }
            }
            Sample {
                title: "Built-in glyphs"
                caption: "The marks controls draw for themselves — chevrons, checks, crosses, the search glass — are vector glyphs in viso::ui::glyphs, sized to the text beside them."
                GlyphsSample { size: size as F64 }
            }
        }
    }
}
