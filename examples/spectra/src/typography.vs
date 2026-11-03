// Typography: one variable face at seven weights, text from 6sp to display
// size, Latin, Greek, Cyrillic, Chinese, Japanese and emoji side by side, and
// words that turn, breathe and swing while staying sharp.

import viso::math::{sin, cos}

const INK: Color = #f2f4fb
const MUTED: Color = #8a93a6
const ACCENT: Color = #8ab4ff
const ROSE: Color = #d38bff

fn inter() -> FontFamily {
    FontFamily::named("Inter")
}

fn weights() -> List<FontWeight> {
    [
        FontWeight::thin,
        FontWeight::light,
        FontWeight::regular,
        FontWeight::medium,
        FontWeight::semibold,
        FontWeight::bold,
        FontWeight::heavy,
    ]
}

fn weight_name(w: FontWeight) -> String {
    match w {
        FontWeight::thin => "100"
        FontWeight::light => "300"
        FontWeight::regular => "400"
        FontWeight::medium => "500"
        FontWeight::semibold => "600"
        FontWeight::bold => "700"
        FontWeight::heavy => "900"
    }
}

fn sizes() -> List<F32> {
    [6.0, 8.0, 10.0, 12.0, 16.0, 22.0, 30.0, 40.0]
}

// The letters round the ring, a space between words.
fn letters() -> List<String> {
    ["S", "P", "E", "C", "T", "R", "A", "·", "T", "Y", "P", "E", "·", "I", "N", "·", "M", "O", "T", "I", "O", "N", "·"]
}

// Where letter `i` of `n` stands on a ring `r` across, about its middle.
fn ring_x(i: I64, n: I64, r: F32) -> F32 {
    let a = i as F64 / n as F64 * 6.283185
    (110.0 + r as F64 * sin(a)) as F32
}

fn ring_y(i: I64, n: I64, r: F32) -> F32 {
    let a = i as F64 / n as F64 * 6.283185
    (110.0 - r as F64 * cos(a)) as F32
}

// A line of a script, named.
component Script {
    input name: String
    input text: String
    input size: F32 = 18.0
    view {
        Row {
            width: fill
            gap: 14dp
            align: Align::center
            Text(name) { width: 62dp; font_size: 10sp; color: MUTED }
            Text(text) { font_size: size * 1sp; color: INK }
        }
    }
}

export component TypePage {
    state pose = false

    view {
        Stack {
            width: fill
            height: fill
            background: [#07080f, Fill::radial { x: 0.8, y: 0.15, colors: [#2a1a4a, #07080f], stops: [0.0, 0.7] }]
            Beat {
                width: 0dp
                height: 0dp
                every: 2.2
                on beat(n) {
                    if n == 0 {
                        ring.play(Keyframes {
                            stops: [Keyframe { at: 1.0, value: Animate::rotation(360deg) }],
                            duration: 24s,
                            repeat: Repeat::forever,
                            reduced: ReducedMotion::keep,
                        })
                        glyph.play(Keyframes {
                            stops: [
                                Keyframe { at: 0.0, value: Animate::scale(0.86), easing: Easing::in_out_sine },
                                Keyframe { at: 1.0, value: Animate::scale(1.12), easing: Easing::in_out_sine },
                            ],
                            duration: 1800ms,
                            repeat: Repeat::forever,
                            direction: PlayDirection::alternate,
                        })
                    }
                    pose = n % 2 == 1
                }
            }
            Column {
                width: fill
                height: fill
                padding: 28dp
                gap: 18dp
                Row {
                    width: fill
                    height: 220dp
                    gap: 24dp
                    Column {
                        width: fill
                        height: fill
                        gap: 10dp
                        justify: Justify::center
                        Text("Typography") {
                            font_family: inter()
                            font_size: 68sp
                            font_weight: FontWeight::heavy
                            spans: [
                                Span { text: "Typo", color: Option::Some(ACCENT) },
                                Span { text: "graphy", color: Option::Some(ROSE) },
                            ]
                            text_shadow: TextShadow { y: 0dp, blur: 24dp, color: #8ab4ff55 }
                            semantics.label: "Typography"
                        }
                        Row {
                            gap: 12dp
                            align: Align::center
                            Text("in motion") {
                                font_family: inter()
                                font_size: 30sp
                                font_weight: FontWeight::light
                                color: INK
                                rotation: if pose { -6deg } else { 0deg }
                                scale: if pose { 1.18 } else { 1.0 }
                                transition.rotation: Transition { easing: Easing::spring(170.0, 12.0, 1.0) }
                                transition.scale: Transition { easing: Easing::spring(170.0, 12.0, 1.0) }
                                semantics.label: "In motion"
                            }
                        }
                        Text("Every glyph is drawn from a distance field: sharp at 6sp and at display size, turned, scaled and on the move.") {
                            width: fill
                            soft_wrap: true
                            font_size: 13sp
                            color: MUTED
                        }
                    }
                    Stack {
                        width: 220dp
                        height: 220dp
                        node ring: Absolute {
                            width: 220dp
                            height: 220dp
                            semantics.label: "Letter ring"
                            for (i, c) in letters().enumerate() key i {
                                Text(c) {
                                    absolute.start: (ring_x(i, 23, 96.0) - 7.0) * 1dp
                                    absolute.top: (ring_y(i, 23, 96.0) - 10.0) * 1dp
                                    width: 14dp
                                    align: TextAlign::center
                                    font_family: inter()
                                    font_size: 15sp
                                    font_weight: FontWeight::semibold
                                    color: if c == "·" { ROSE } else { INK }
                                    rotation: (i as F32 * 360.0 / 23.0) * 1deg
                                }
                            }
                        }
                        node glyph: Text("光") {
                            stack.align: Option::Some(Alignment2D::center)
                            font_size: 84sp
                            color: INK
                            text_shadow: [
                                TextShadow { blur: 18dp, color: #d38bff90 },
                                TextShadow { blur: 40dp, color: #8ab4ff60 },
                            ]
                            semantics.label: "Glyph"
                        }
                    }
                }
                // One variable face, seven weights.
                Row {
                    width: fill
                    gap: 10dp
                    for (i, w) in weights().enumerate() key i {
                        Column {
                            width: fill
                            padding: EdgeInsets::axes(inline: 10dp, block: 8dp)
                            gap: 2dp
                            corner_radius: 12dp
                            background: #ffffff0a
                            border: Border { width: 1dp, color: #ffffff12 }
                            Text("Ag") { font_family: inter(); font_size: 38sp; font_weight: w; color: INK }
                            Text(weight_name(w)) { font_family: inter(); font_size: 10sp; color: MUTED }
                        }
                    }
                }
                Row {
                    width: fill
                    height: fill
                    gap: 18dp
                    // From fine print to display.
                    Column {
                        width: fill
                        height: fill
                        padding: 18dp
                        gap: 6dp
                        corner_radius: 16dp
                        background: #ffffff08
                        border: Border { width: 1dp, color: #ffffff10 }
                        clip: true
                        for (i, s) in sizes().enumerate() key i {
                            Row {
                                gap: 10dp
                                align: Align::center
                                Text("{s}") { width: 22dp; font_size: 9sp; color: MUTED }
                                Text("Sharp at any size") { font_family: inter(); font_size: s * 1sp; color: INK }
                            }
                        }
                    }
                    // Scripts, side by side.
                    Column {
                        width: fill
                        height: fill
                        padding: 18dp
                        gap: 10dp
                        corner_radius: 16dp
                        background: #ffffff08
                        border: Border { width: 1dp, color: #ffffff10 }
                        clip: true
                        semantics.label: "Scripts"
                        Script { name: "Latin"; text: "Quick zephyrs blow, vexing Jim." }
                        Script { name: "Greek"; text: "Καλημέρα, κόσμε" }
                        Script { name: "Cyrillic"; text: "Съешь же ещё этих булок" }
                        Script { name: "Chinese"; text: "光与影，在这里相遇。"; size: 22.0 }
                        Script { name: "Japanese"; text: "こんにちは、世界"; size: 20.0 }
                        Script { name: "Emoji"; text: "🌈 ✨ 🚀 🎨 🔥 💜 🌊 🍄 🪐 🌙"; size: 20.0 }
                    }
                }
            }
        }
    }
}
