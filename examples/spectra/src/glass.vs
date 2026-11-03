// Glass & light: frosted, liquid and acrylic glass over a night of drifting
// lanterns, and the shadows, glows, gradients and rounded clips that make a
// surface read as lit.

import viso::math::Vec2F32
import parts::{Knob}

// A night of soft lanterns drifting up past slow beams of light: what the
// glass blurs, bends and tints. Reading `time` keeps it moving.
shader Lanterns {
    // A number in 0..1 from `n`, by arithmetic alone: no sine to pay for.
    fn hash(n: F32) -> F32 {
        let mut q = fract(n * 0.1031)
        q = q * (q + 33.33)
        q = q * (q + q)
        return fract(q)
    }

    fragment () -> ColorLinear {
        let aspect = rect_size.x / rect_size.y
        let p = Vec2F32(uv.x * aspect, uv.y)
        let t = time

        // A deep sky, warmer low down.
        let mut col = mix(Vec3F32(0.006, 0.008, 0.03), Vec3F32(0.05, 0.012, 0.045), uv.y)

        // Beams leaning across it, slowly sweeping.
        let lean = p.x * 0.8 + p.y * 0.6
        let beam = pow(0.5 + 0.5 * sin(lean * 5.0 - t * 0.25), 18.0)
        col = col + Vec3F32(0.10, 0.07, 0.20) * beam

        // Lanterns: soft discs rising and swaying, each its own hue.
        for i in 0..14 {
            let fi = i as F32
            let speed = 0.025 + 0.035 * hash(fi + 3.0)
            let y = 1.15 - fract(hash(fi) + t * speed) * 1.3
            let x = (0.05 + 0.9 * hash(fi + 1.0)) * aspect + 0.06 * sin(t * 0.4 + fi * 1.7)
            let r = 0.05 + 0.11 * hash(fi + 2.0)
            let d2 = dot(p - Vec2F32(x, y), p - Vec2F32(x, y))
            // Past three radii its glow is under a thousandth: skip it.
            if d2 < r * r * 9.0 {
                let glow = exp(-d2 / (r * r) * 2.2)
                let hue = hash(fi + 5.0)
                let tint = Vec3F32(
                    0.55 + 0.45 * cos(6.2831 * (hue + 0.0)),
                    0.55 + 0.45 * cos(6.2831 * (hue + 0.33)),
                    0.55 + 0.45 * cos(6.2831 * (hue + 0.67)),
                )
                col = col + tint * tint * glow * 0.9
            }
        }
        return ColorLinear(col.x, col.y, col.z, 1.0)
    }
}

const INK: Color = #f4f6ff
const MUTED: Color = #c8cee0

// A glass card's title and line.
component Caption {
    input title: String
    input line: String
    input dark: Bool = false
    view {
        Column {
            width: fill
            gap: 4dp
            Text(title) { font_size: 17sp; font_weight: FontWeight::semibold; color: if dark { #141826 } else { INK } }
            Text(line) { width: fill; soft_wrap: true; font_size: 12sp; color: if dark { #3a4058 } else { MUTED } }
        }
    }
}

// The vivid things behind the glass, so its blur and bend show.
component Behind {
    view {
        Absolute {
            width: fill
            height: fill
            Text("LIGHT") {
                absolute.start: 40dp
                absolute.top: 24dp
                font_size: 190sp
                font_weight: FontWeight::bold
                color: #ffffff1c
            }
            for i in 0..12 key i {
                Column {
                    absolute.start: (60.0 + i as F32 * 64.0) * 1dp
                    absolute.top: 196dp
                    width: 44dp
                    height: 44dp
                    corner_radius: 50%
                    background: Fill::radial { x: 0.35, y: 0.3, colors: [#ffffff, hue(i)], stops: [0.0, 0.6] }
                    shadow: Shadow { blur: 18dp, color: glow(i) }
                }
            }
        }
    }
}

fn hue(i: I64) -> Color {
    match i % 6 {
        0 => #ff4f6d
        1 => #ffb347
        2 => #ffe45c
        3 => #4fe0a0
        4 => #4fb6ff
        _ => #b46cff
    }
}

fn glow(i: I64) -> Color {
    match i % 6 {
        0 => #ff4f6d90
        1 => #ffb34790
        2 => #ffe45c90
        3 => #4fe0a090
        4 => #4fb6ff90
        _ => #b46cff90
    }
}

export component GlassPage {
    state frost: F32 = 28.0
    state bend: F32 = 26.0

    view {
        Stack {
            width: fill
            height: fill
            clip: true
            ShaderView { shader: Lanterns {}; width: fill; height: fill; semantics.label: "Lanterns" }
            Behind {}
            Column {
                width: fill
                height: fill
                padding: 28dp
                gap: 22dp
                Row {
                    width: fill
                    height: 230dp
                    gap: 22dp
                    BlurView {
                        width: fill
                        height: fill
                        padding: 20dp
                        corner_radius: 18dp
                        backdrop: Backdrop { blur: frost * 1dp, saturation: 1.8, tint: #ffffff26, noise: 0.03 }
                        border: Border { width: 1dp, color: #ffffff55 }
                        shadow: Shadow { y: 14dp, blur: 34dp, color: #00000060 }
                        semantics.label: "Frosted glass"
                        Caption { title: "Frosted"; line: "What lies behind, blurred and brightened, under a light rim." }
                    }
                    BlurView {
                        width: fill
                        height: fill
                        padding: 20dp
                        corner_radius: 30dp
                        backdrop: Backdrop {
                            blur: 3dp,
                            saturation: 1.6,
                            tint: #ffffff10,
                            refraction: bend * 1dp,
                            bevel: 30dp,
                            dispersion: 0.6,
                            highlight: 0.9,
                            interactive: true,
                        }
                        semantics.label: "Liquid glass"
                        Caption { title: "Liquid"; line: "Bent at the rim, split into its colors, lit along its edge. Press it." }
                    }
                    BlurView {
                        width: fill
                        height: fill
                        padding: 20dp
                        corner_radius: 12dp
                        backdrop: Backdrop { blur: 34dp, saturation: 1.25, tint: #eef0f8a0, luminosity: 0.7, noise: 0.04 }
                        border: Border { width: 1dp, color: #ffffff40 }
                        semantics.label: "Acrylic"
                        Caption { title: "Acrylic"; line: "Dense frost evened toward its tint: text reads over anything."; dark: true }
                    }
                }
                Row {
                    width: fill
                    height: 270dp
                    gap: 22dp
                    // Lit from above: a contact shadow, a key shadow and a
                    // wide ambient one, and a highlight on the top edge.
                    Column {
                        width: fill
                        height: fill
                        padding: 20dp
                        gap: 12dp
                        corner_radius: 18dp
                        background: [#f5f6fb, Fill::linear { colors: [#ffffff, #e6e8f2] }]
                        shadow: [
                            Shadow { y: 1dp, blur: 2dp, color: #0000004d },
                            Shadow { y: 10dp, blur: 22dp, color: #00000040 },
                            Shadow { y: 34dp, blur: 70dp, spread: -6dp, color: #00000060 },
                            Shadow { y: 1dp, blur: 0dp, color: #ffffff, inset: true },
                        ]
                        semantics.label: "Layered shadows"
                        Caption { title: "Layered shadows"; line: "Contact, key and ambient: three shadows and an inset highlight."; dark: true }
                        Row {
                            gap: 14dp
                            for i in 0..3 key i {
                                Column {
                                    width: 44dp
                                    height: 44dp
                                    corner_radius: 12dp
                                    background: #ffffff
                                    shadow: [
                                        Shadow { y: (1.0 + i as F32 * 4.0) * 1dp, blur: (2.0 + i as F32 * 10.0) * 1dp, color: #00000038 },
                                        Shadow { blur: 10dp, spread: -2dp, color: #00000014, inset: true },
                                    ]
                                }
                            }
                        }
                    }
                    // Glowing: colored shadows and a gradient rim.
                    Column {
                        width: fill
                        height: fill
                        padding: 20dp
                        gap: 12dp
                        corner_radius: 18dp
                        background: [#0b0716, Fill::linear { angle: 135deg, colors: [#2a0f3a, #0b0716, #0a1a33] }]
                        border: Border { width: 1.5dp, color: #ff6ad5 }
                        shadow: [
                            Shadow { blur: 28dp, color: #ff4fd880 },
                            Shadow { blur: 70dp, spread: 6dp, color: #4f7bff60 },
                            Shadow { blur: 24dp, spread: -8dp, color: #ff4fd860, inset: true },
                        ]
                        semantics.label: "Neon"
                        Caption { title: "Neon"; line: "Glow is a colored shadow outside and in." }
                        Row {
                            gap: 10dp
                            for i in 0..4 key i {
                                Column {
                                    width: 36dp
                                    height: 36dp
                                    corner_radius: 50%
                                    background: hue(i + 1)
                                    shadow: Shadow { blur: 22dp, spread: 2dp, color: glow(i + 1) }
                                }
                            }
                        }
                    }
                    // A rounded clip over turned gradients.
                    Stack {
                        width: fill
                        height: fill
                        corner_radius: 18dp
                        clip: true
                        background: #10142a
                        semantics.label: "Rounded clip"
                        for i in 0..5 key i {
                            Column {
                                stack.align: Option::Some(Alignment2D::center)
                                width: (300.0 - i as F32 * 50.0) * 1dp
                                height: (300.0 - i as F32 * 50.0) * 1dp
                                corner_radius: (40.0 - i as F32 * 6.0) * 1dp
                                rotation: (i as F32 * 14.0) * 1deg
                                background: Fill::linear { angle: (i as F32 * 40.0) * 1deg, colors: [hue(i), hue(i + 2)] }
                                opacity: 0.85
                            }
                        }
                        Column {
                            stack.align: Option::Some(Alignment2D::top_start)
                            width: fill
                            margin: 12dp
                            padding: 12dp
                            corner_radius: 12dp
                            background: #0b0e1ac8
                            Caption { title: "Rounded clip"; line: "Turned squares cut to the card's corners." }
                        }
                    }
                    // What the glass is set to.
                    Column {
                        width: 240dp
                        height: fill
                        padding: 20dp
                        gap: 14dp
                        corner_radius: 18dp
                        background: #0b0e1ae0
                        border: Border { width: 1dp, color: #ffffff1c }
                        Text("The glass") { font_size: 17sp; font_weight: FontWeight::semibold; color: INK }
                        Knob { name: "Frost"; value: frost; min: 0.0; max: 60.0; on changed(e) { frost = e.value } }
                        Knob { name: "Bend"; value: bend; min: 0.0; max: 40.0; on changed(e) { bend = e.value } }
                        Text("Each pane captures what lies behind it once a frame and blurs it in a ladder of passes.") {
                            width: fill
                            soft_wrap: true
                            font_size: 11sp
                            color: #8a93a6
                        }
                    }
                }
            }
        }
    }
}
