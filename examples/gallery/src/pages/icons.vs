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
            align: center
            padding: { top: 10dp, bottom: 8dp }
            corner_radius: 10dp
            background: theme.colors.background
            Svg(icon(name)) {
                width: size * 1dp
                height: size * 1dp
                tint: color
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

fn glyphs() -> List<IconName> {
    [
        IconName::check, IconName::cross, IconName::plus, IconName::minus,
        IconName::chevron_up, IconName::chevron_down, IconName::chevron_start,
        IconName::chevron_end, IconName::chevrons_up_down, IconName::search,
        IconName::calendar, IconName::dot, IconName::menu, IconName::more,
    ]
}

// What `glyph` is called.
fn glyph_name(glyph: IconName) -> String {
    match glyph {
        IconName::check => "check"
        IconName::cross => "cross"
        IconName::plus => "plus"
        IconName::minus => "minus"
        IconName::chevron_up => "chevron_up"
        IconName::chevron_down => "chevron_down"
        IconName::chevron_start => "chevron_start"
        IconName::chevron_end => "chevron_end"
        IconName::chevrons_up_down => "chevrons_up_down"
        IconName::search => "search"
        IconName::calendar => "calendar"
        IconName::dot => "dot"
        IconName::menu => "menu"
        IconName::more => "more"
    }
}

// The ink a glyph takes: the theme's foreground for the first swatch.
fn glyph_tint(at: U32) -> Option<Color> {
    if at == 0 { None } else { Some(swatch(at)) }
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
            page: icons
            Sample {
                title: "SVG icons"
                caption: "An Svg draws vector paths at any size without blurring; tint multiplies every fill and stroke, so icons drawn in white take the color given. These are the gallery's own, in its assets."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: center
                    Text("Size")
                    Slider { width: 200dp; min: 12.0; max: 48.0; step: 4.0; semantics.label: "Icon size"; bind value <=> size }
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
                caption: "An Icon draws one of the marks the controls draw for themselves — chevrons, checks, crosses, the search glass — filling its box, 16dp unless sized, its strokes growing with it. Untinted it takes the theme's foreground."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    for glyph in glyphs() key glyph {
                        Column {
                            width: 112dp
                            gap: 6dp
                            align: center
                            padding: { top: 10dp, bottom: 8dp }
                            corner_radius: 10dp
                            background: theme.colors.background
                            Icon(glyph) {
                                width: size * 1dp
                                height: size * 1dp
                                tint: glyph_tint(color_at)
                                semantics.label: glyph_name(glyph)
                            }
                            Text(glyph_name(glyph)) { font_size: 11sp; color: theme.colors.muted }
                        }
                    }
                }
            }
        }
    }
}
