// Materials: shadows and elevation, frosted glass over moving content, and
// liquid glass that bends what is behind it.

import gallery::Route
import kit::{Page, Sample, Readout, Note, one_place}

// A card raised by `shadow`.
component Raised {
    input label: String
    input shadow: Shadow

    view {
        Stack {
            width: 140dp
            height: 90dp
            corner_radius: 14dp
            background: theme.colors.background
            shadow: shadow
            content_align: Alignment2D::center
            Text(label) { font_size: 12sp; color: theme.colors.muted }
        }
    }
}

export component MaterialsPage {
    state blur: F32 = 24.0
    state refraction: F32 = 14.0
    state shift: F32 = 0.0

    view {
        Page {
            page: Route::materials
            Sample {
                title: "Shadows"
                caption: "A shadow is offset, blurred and spread from the box's rounded shape, outside it or inset; a box may have several, and theme.elevation names a scale of them."
                Wrap {
                    width: fill
                    gap: 24dp
                    row_gap: 24dp
                    padding: 12dp
                    Raised { label: "y 1, blur 3"; shadow: Shadow { y: 1dp, blur: 3dp, color: #00000033 } }
                    Raised { label: "y 4, blur 14"; shadow: Shadow { y: 4dp, blur: 14dp, color: #00000033 } }
                    Raised { label: "y 12, blur 32"; shadow: Shadow { y: 12dp, blur: 32dp, color: #00000040 } }
                    Raised { label: "colored glow"; shadow: Shadow { y: 0dp, blur: 24dp, spread: 2dp, color: #3b6cf080 } }
                    Raised { label: "inset"; shadow: Shadow { y: 2dp, blur: 8dp, color: #00000033, inset: true } }
                }
            }
            Sample {
                title: "Glass"
                caption: "backdrop blurs and saturates what is drawn behind the box, then tints it: frosted glass. refraction bends the content at the edges inward over a bevel, as liquid glass does. Move the shapes behind it."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Text("Blur")
                    Slider { width: 150dp; min: 0.0; max: 60.0; semantics.label: "Blur"; bind value <=> blur }
                    Text("Refraction")
                    Slider { width: 150dp; min: 0.0; max: 30.0; semantics.label: "Refraction"; bind value <=> refraction }
                    Text("Move")
                    Slider { width: 150dp; min: -120.0; max: 120.0; semantics.label: "Move the shapes"; bind value <=> shift }
                }
                Stack {
                    width: fill
                    height: 280dp
                    clip: true
                    background: Fill::linear { angle: 135deg, colors: [#2b2d6e, #6a3f9e, #d6607a] }
                    content_align: Alignment2D::center
                    Stack { width: 150dp; height: 150dp; corner_radius: 75dp; background: #e64980; translate: Offset { x: shift * 1dp - 160dp, y: -40dp } }
                    Stack { width: 120dp; height: 120dp; corner_radius: 24dp; background: #3b6cf0; translate: Offset { x: 0dp - shift * 1dp, y: 50dp }; rotation: 20deg }
                    Stack { width: 110dp; height: 110dp; corner_radius: 55dp; background: #fab005; translate: Offset { x: shift * 1dp + 170dp, y: 10dp } }
                    Row {
                        gap: 18dp
                        BlurView {
                            width: 220dp
                            height: 150dp
                            padding: 16dp
                            gap: 4dp
                            corner_radius: 22dp
                            backdrop: Backdrop { blur: blur * 1dp, tint: #ffffff50 }
                            border: Border { width: 1dp, color: #ffffff80 }
                            Text("Frosted") { font_size: 17sp; font_weight: FontWeight::bold; color: #ffffff }
                            Text("blur {blur as I64}dp") { font_size: 12sp; color: #ffffffcc }
                        }
                        Column {
                            width: 220dp
                            height: 150dp
                            padding: 16dp
                            gap: 4dp
                            corner_radius: 40dp
                            backdrop: Backdrop { blur: 2dp, saturation: 1.2, tint: #ffffff18, refraction: refraction * 1dp, bevel: 28dp, dispersion: 0.3, highlight: 0.6 }
                            Text("Liquid") { font_size: 17sp; font_weight: FontWeight::bold; color: #ffffff }
                            Text("refraction {refraction as I64}dp") { font_size: 12sp; color: #ffffffcc }
                        }
                    }
                }
            }
            Note { text: "Glass samples what the window has drawn behind it; inside a group drawn offscreen — a rounded clip, an opacity below one — it draws nothing, so this stage clips square." }
        }
    }
}
