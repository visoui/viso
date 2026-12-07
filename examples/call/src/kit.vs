// What the screens share: the app's colors, the round buttons of a call,
// the quality indicator and the pill a notice shows in.

import call::{Quality}

// The app's green, for calling and answering; the red of hanging up.
export const GREEN: Color = #2fbf71
export const RED: Color = #e5484d
export const AMBER: Color = #f5a524
// The dark the call screens sit on, and a glass over it.
export const NIGHT: Color = #0f1115
export const GLASS: Color = #ffffff24
export const GLASS_LIT: Color = #ffffffe6
// What lies over a row under the pointer, and while pressed.
export const HOVER: Color = #8080801a
export const PRESS: Color = #80808030

// A round button with an icon, its name under it: the controls of a call.
// `lit` shows it switched on (white, its icon dark); `tint` colors it
// outright, as hanging up and answering are.
export component RoundButton {
    input icon: SvgAsset
    input label: String
    input caption: String = ""
    input lit: Bool = false
    input tint: Option<Color> = None
    input size: Dp = 60dp
    input enabled: Bool = true
    event pressed()

    view {
        Column {
            gap: 6dp
            align: center
            opacity: if enabled { 1.0 } else { 0.4 }
            Stack {
                styles: [Dim]
                width: size
                height: size
                corner_radius: size
                content_align: center
                background: match tint {
                    Some(c) => c
                    None => if lit { GLASS_LIT } else { GLASS }
                }
                focusable: enabled
                cursor: if enabled { pointer } else { default }
                semantics.role: button
                semantics.label: label
                on click {
                    if enabled { emit pressed() }
                }
                Svg(icon) {
                    width: size * 0.45
                    height: size * 0.45
                    tint: if lit && tint == None { NIGHT } else { #ffffff }
                }
            }
            if caption != "" {
                Text(caption) { font_size: 12sp; color: #ffffffcc }
            }
        }
    }
}

// How many of the three bars a quality lights, and their color.
fn bars(q: Quality) -> I64 {
    match q {
        Quality::good => 3
        Quality::poor => 2
        Quality::bad => 1
    }
}

export fn quality_color(q: Quality) -> Color {
    match q {
        Quality::good => GREEN
        Quality::poor => AMBER
        Quality::bad => RED
    }
}

export fn quality_name(q: Quality) -> String {
    match q {
        Quality::good => "Good connection"
        Quality::poor => "Poor connection"
        Quality::bad => "Bad connection"
    }
}

// Three bars rising, as many lit as the call's path deserves.
export component QualityBars {
    input quality: Quality

    view {
        Row {
            gap: 2dp
            align: end
            semantics.role: image
            semantics.label: quality_name(quality)
            for i in [1, 2, 3] key i {
                Stack {
                    width: 4dp
                    height: 4dp + 4dp * i as F32
                    corner_radius: 1dp
                    background: if i <= bars(quality) { quality_color(quality) } else { #ffffff40 }
                }
            }
        }
    }
}

// A row of the people list: who, and the buttons that call them.
export component PersonRow {
    input name: String
    input video: Bool
    input busy: Bool
    event voice()
    event film()

    view {
        Row {
            styles: [Hover]
            width: fill
            gap: 12dp
            padding: axes(inline: 12dp, block: 10dp)
            corner_radius: 12dp
            align: center
            Stack {
                Avatar { name: name; width: 44dp; height: 44dp }
                Stack {
                    stack.align: bottom_end
                    width: 12dp
                    height: 12dp
                    corner_radius: 6dp
                    background: GREEN
                    border: { width: 2dp, color: theme.colors.surface }
                }
            }
            Column {
                width: fill
                gap: 2dp
                Text(name) {
                    font_size: 16sp
                    font_weight: medium
                    max_lines: 1
                    overflow: ellipsis
                }
                Text("Online") { font_size: 12sp; color: theme.colors.muted }
            }
            IconButton {
                icon: asset("icons/phone.svg")
                label: "Call {name}"
                enabled: !busy
                on pressed { emit voice() }
            }
            if video {
                IconButton {
                    icon: asset("icons/video.svg")
                    label: "Video call {name}"
                    enabled: !busy
                    on pressed { emit film() }
                }
            }
        }
    }
}

// A small round button in the app's green, an icon alone.
export component IconButton {
    input icon: SvgAsset
    input label: String
    input enabled: Bool = true
    event pressed()

    view {
        Stack {
            styles: [Dim]
            width: 40dp
            height: 40dp
            corner_radius: 20dp
            content_align: center
            background: if enabled { #2fbf711f } else { #80808014 }
            opacity: if enabled { 1.0 } else { 0.5 }
            focusable: enabled
            cursor: if enabled { pointer } else { default }
            semantics.role: button
            semantics.label: label
            on click {
                if enabled { emit pressed() }
            }
            Svg(icon) { width: 20dp; height: 20dp; tint: GREEN }
        }
    }
}

// A notice, in a pill at the top of the window.
export component Notice {
    input text: String
    input open: Bool

    view {
        Toast {
            open: open
            content_align: top
            Row {
                width: fit
                margin: { top: env.safe_area.top + 16dp }
                padding: axes(inline: 16dp, block: 10dp)
                corner_radius: 20dp
                background: #222529e6
                semantics.live: polite
                Text(text) { color: #ffffff; font_size: 14sp }
            }
        }
    }
}

export style Dim for Stack {
    when hover {
        opacity: 0.85
    }
    when pressed {
        opacity: 0.7
    }
}

export style Hover for Row {
    when hover {
        background: HOVER
    }
    when pressed {
        background: PRESS
    }
}

// A field on a well, ringed in green while it has the focus.
export style Field for TextInput {
    background: theme.colors.background
    corner_radius: 10dp
    padding: axes(inline: 12dp, block: 10dp)
    border: { width: 1dp, color: theme.colors.outline }

    when focused {
        border: { width: 1.5dp, color: GREEN }
    }
}
