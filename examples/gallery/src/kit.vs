// The pieces every page is built from: the page with its header, a sample
// card with its caption, readouts of live values, notes, and the button
// styles the samples share.

import gallery::Route
import catalog::{title, summary, category, category_title}
import viso::math::{round}

// A page's header: where it files, its title and what it shows.
component PageHeader {
    input page: Route

    view {
        Column {
            width: fill
            gap: 6dp
            padding: EdgeInsets { bottom: 4dp }
            Text(category_title(category(page))) {
                font_size: 12sp
                font_weight: FontWeight::semibold
                color: theme.colors.primary
            }
            Text(title(page)) {
                font_size: 28sp
                font_weight: FontWeight::bold
                semantics.role: Role::heading
                semantics.heading_level: 1
            }
            Text(summary(page)) {
                width: fill
                font_size: 15sp
                color: theme.colors.muted
                soft_wrap: true
            }
        }
    }
}

// A page of samples that scrolls: its header, then what its caller puts in
// it, one sample under another.
export component Page {
    input page: Route

    view {
        Scroll {
            width: fill
            height: fill
            Column {
                width: fill
                align: Align::center
                padding: EdgeInsets { start: 24dp, end: 24dp, top: 24dp, bottom: 40dp }
                Column {
                    width: fill
                    max_width: 960dp
                    gap: 20dp
                    PageHeader { page: page }
                    slot
                }
            }
        }
    }
}

// A page whose sample fills it: its header over one sample that takes the
// rest of the height.
export component FullPage {
    input page: Route

    view {
        Column {
            width: fill
            height: fill
            gap: 16dp
            padding: EdgeInsets { start: 24dp, end: 24dp, top: 24dp, bottom: 24dp }
            PageHeader { page: page }
            slot
        }
    }
}

// One sample: its title and caption over a stage holding the live sample.
export component Sample {
    input title: String
    input caption: String = ""
    input fills: Bool = false

    view {
        Column {
            width: fill
            height: if fills { Sizing::fill } else { Sizing::fit }
            corner_radius: 14dp
            background: theme.colors.surface
            border: Border { width: 1dp, color: theme.colors.outline }
            clip: true
            Column {
                width: fill
                gap: 4dp
                padding: EdgeInsets { start: 18dp, end: 18dp, top: 14dp, bottom: 12dp }
                Text(title) {
                    font_size: 15sp
                    font_weight: FontWeight::semibold
                    semantics.role: Role::heading
                    semantics.heading_level: 2
                }
                if caption != "" {
                    Text(caption) {
                        width: fill
                        font_size: 13sp
                        line_height: 1.4em
                        color: theme.colors.muted
                        soft_wrap: true
                    }
                }
            }
            Column {
                width: fill
                height: if fills { Sizing::fill } else { Sizing::fit }
                gap: 12dp
                padding: EdgeInsets { start: 18dp, end: 18dp, top: 6dp, bottom: 18dp }
                slot
            }
        }
    }
}

// A live value: what it is and what it reads now.
export component Readout {
    input label: String
    input value: String

    view {
        Row {
            gap: 6dp
            align: Align::center
            padding: EdgeInsets { start: 10dp, end: 10dp, top: 5dp, bottom: 5dp }
            corner_radius: 8dp
            background: theme.colors.background
            border: Border { width: 1dp, color: theme.colors.outline }
            semantics.merge: true
            Text(label) { font_size: 12sp; color: theme.colors.muted }
            Text(value) {
                font_size: 12sp
                font_weight: FontWeight::semibold
                font_family: FontFamily::monospace
            }
        }
    }
}

// A remark under a sample: how to try it, or what it leaves out.
export component Note {
    input text: String

    view {
        Row {
            width: fill
            gap: 8dp
            padding: EdgeInsets { start: 12dp, end: 12dp, top: 8dp, bottom: 8dp }
            corner_radius: 8dp
            background: theme.colors.background
            Text("i") {
                font_size: 12sp
                font_weight: FontWeight::bold
                color: theme.colors.primary
                semantics.hidden: true
            }
            Text(text) {
                width: fill
                font_size: 12sp
                line_height: 1.4em
                color: theme.colors.muted
                soft_wrap: true
            }
        }
    }
}

// A label over the control it names, in a sample's row of controls.
export component Labelled {
    input label: String

    view {
        Column {
            gap: 6dp
            Text(label) { font_size: 12sp; color: theme.colors.muted }
            slot
        }
    }
}

// A thin rule between groups.
export component Divider {
    view {
        Column { width: fill; height: 1dp; background: theme.colors.outline }
    }
}

// The primary action: filled with the theme's primary color.
export style Filled for Button {
    background: theme.colors.primary
    color: theme.colors.on_primary
    corner_radius: 10dp
    padding: EdgeInsets { start: 16dp, end: 16dp, top: 9dp, bottom: 9dp }
    font_weight: FontWeight::semibold
    transition.background: Transition { duration: 120ms }

    when hover {
        background: theme.colors.primary_hover
    }
    when pressed {
        background: theme.colors.primary_hover
        scale: 0.97
    }
    when disabled {
        background: theme.colors.outline
        color: theme.colors.muted
    }
}

// A secondary action: a tint of the primary color.
export style Tonal for Button {
    background: #3b6cf024
    color: theme.colors.primary
    corner_radius: 10dp
    padding: EdgeInsets { start: 16dp, end: 16dp, top: 9dp, bottom: 9dp }
    font_weight: FontWeight::semibold

    when hover {
        background: #3b6cf038
    }
    when pressed {
        background: #3b6cf04c
    }
    when disabled {
        background: #0000000d
        color: theme.colors.muted
    }
}

// An action beside the main one: an outline.
export style Outlined for Button {
    background: #00000000
    color: theme.colors.foreground
    corner_radius: 10dp
    border: Border { width: 1dp, color: theme.colors.outline }
    padding: EdgeInsets { start: 16dp, end: 16dp, top: 9dp, bottom: 9dp }

    when hover {
        background: theme.colors.background
    }
    when pressed {
        border: Border { width: 1dp, color: theme.colors.primary }
    }
    when disabled {
        color: theme.colors.muted
    }
}

// The quietest action: text alone.
export style Plain for Button {
    background: #00000000
    color: theme.colors.primary
    corner_radius: 10dp
    padding: EdgeInsets { start: 12dp, end: 12dp, top: 9dp, bottom: 9dp }

    when hover {
        background: #3b6cf014
    }
    when disabled {
        color: theme.colors.muted
    }
}

// A field on a well, ringed while it has the focus, red while invalid.
export style Field for TextInput {
    background: theme.colors.background
    corner_radius: 8dp
    padding: EdgeInsets { start: 10dp, end: 10dp, top: 8dp, bottom: 8dp }
    border: Border { width: 1dp, color: theme.colors.outline }

    when focused {
        border: Border { width: 2dp, color: theme.colors.primary }
    }
    when invalid {
        border: Border { width: 2dp, color: theme.colors.error }
    }
}

// A number field, as a `Field` is.
export style NumberWell for NumberField {
    background: theme.colors.background
    corner_radius: 8dp
    padding: EdgeInsets { start: 10dp, end: 10dp, top: 8dp, bottom: 8dp }
    border: Border { width: 1dp, color: theme.colors.outline }

    when focused {
        border: Border { width: 2dp, color: theme.colors.primary }
    }
}

// `v` with one decimal place: `0.3`, `-1.5`, `12.0`.
export fn one_place(v: F64) -> String {
    let tenths = round(v * 10.0) as I64
    let sign = if tenths < 0 { "-" } else { "" }
    let n = if tenths < 0 { 0 - tenths } else { tenths }
    "{sign}{n / 10}.{n % 10}"
}

// `v`, a share of one, as a whole percentage: `30%`.
export fn percent(v: F64) -> String {
    let n = round(v * 100.0) as I64
    "{n}%"
}

// A tinted block with a label: the boxes the layout samples arrange.
export component Block {
    input label: String
    input hue: I64 = 0
    input fills: Bool = false

    view {
        Stack {
            width: if fills { Sizing::fill } else { Sizing::fit }
            min_width: 44dp
            min_height: 36dp
            padding: EdgeInsets { start: 12dp, end: 12dp, top: 8dp, bottom: 8dp }
            content_align: Alignment2D::center
            corner_radius: 8dp
            background: tint(hue)
            Text(label) { font_size: 13sp; font_weight: FontWeight::semibold; color: #ffffff }
        }
    }
}

// One of six tints, by `hue`.
export fn tint(hue: I64) -> Color {
    match hue % 6 {
        0 => #3b6cf0
        1 => #7048e8
        2 => #0ca678
        3 => #f08c00
        4 => #e64980
        _ => #1098ad
    }
}
