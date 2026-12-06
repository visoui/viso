// Materials: shadows and elevation, smooth and concentric corners, frosted
// glass over moving content, liquid glass that bends what is behind it, and
// ink on glass that reads what the glass shows.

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
    state pad: F32 = 10.0
    state slide: F32 = -0.2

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
                title: "Corners"
                caption: "corner_shape: smooth turns a corner as far round as a round one of the same radius, its turn spread along the sides so the curve never kinks. A CornerRadius rounds each corner its own, start and end following the layout direction. concentric keeps a box's corners an even distance from the rounded box around it, whatever the padding."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Text("Padding")
                    Slider { width: 150dp; min: 2.0; max: 24.0; semantics.label: "Padding"; bind value <=> pad }
                }
                Wrap {
                    width: fill
                    gap: 24dp
                    row_gap: 24dp
                    padding: 12dp
                    align: Align::center
                    Stack {
                        width: 120dp
                        height: 120dp
                        corner_radius: 18dp
                        background: #3b6cf0
                        content_align: Alignment2D::center
                        Text("round") { color: #ffffff }
                    }
                    Stack {
                        width: 120dp
                        height: 120dp
                        corner_radius: 18dp
                        corner_shape: smooth
                        background: #3b6cf0
                        content_align: Alignment2D::center
                        Text("smooth") { color: #ffffff }
                    }
                    Stack {
                        width: 120dp
                        height: 120dp
                        corner_radius: CornerRadius { top_start: 28dp }
                        corner_shape: smooth
                        background: #3b6cf0
                        content_align: Alignment2D::center
                        Text("one corner") { color: #ffffff }
                    }
                    Stack {
                        width: 120dp
                        height: 120dp
                        corner_radius: CornerRadius::top(22dp)
                        corner_shape: smooth
                        background: #3b6cf0
                        content_align: Alignment2D::center
                        Text("top corners") { color: #ffffff }
                    }
                    Stack {
                        width: 160dp
                        height: 64dp
                        corner_radius: CornerRadius { top_start: 14dp, top_end: 14dp, bottom_end: 3dp, bottom_start: 14dp }
                        corner_shape: smooth
                        background: #34c759
                        content_align: Alignment2D::center
                        Text("a bubble") { color: #ffffff }
                    }
                    Column {
                        width: 240dp
                        padding: pad * 1dp
                        corner_radius: 16dp
                        corner_shape: smooth
                        background: #2b2d6e
                        Column {
                            width: fill
                            padding: pad * 1dp
                            gap: 8dp
                            concentric: true
                            corner_shape: smooth
                            background: #6a3f9e
                            Text("concentric") { color: #ffffff; font_size: 12sp }
                            Stack {
                                width: fill
                                height: 40dp
                                concentric: true
                                corner_radius: 4dp
                                corner_shape: smooth
                                background: #d6607a
                                content_align: Alignment2D::center
                                Text("and again") { color: #ffffff; font_size: 12sp }
                            }
                        }
                    }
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
            Sample {
                title: "Ink on glass"
                caption: "adaptive_ink draws a label or an icon in one ink, white over dark and black over light, picked on the GPU from what the glass shows behind it. Slide the bar across; press a button to ripple what lies behind it."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Text("Slide")
                    Slider { width: 200dp; min: -1.0; max: 1.0; semantics.label: "Slide the bar"; bind value <=> slide }
                }
                Stack {
                    width: fill
                    height: 200dp
                    clip: true
                    content_align: Alignment2D::center
                    Row {
                        width: fill
                        height: fill
                        Stack { width: fill; height: fill; background: #f6f1e7 }
                        Stack { width: fill; height: fill; background: #15162b }
                    }
                    Stack { width: 90dp; height: 90dp; corner_radius: 45dp; background: #fab005; translate: Offset { x: -200dp, y: -30dp } }
                    Stack { width: 110dp; height: 110dp; corner_radius: 18dp; corner_shape: smooth; background: #e64980; translate: Offset { x: 190dp, y: 30dp }; rotation: 15deg }
                    Row {
                        translate: Offset { x: slide * 180dp, y: 0dp }
                        gap: 10dp
                        BlurView {
                            height: 48dp
                            padding: EdgeInsets { start: 18dp, end: 18dp }
                            corner_radius: 50%
                            corner_shape: smooth
                            justify: Justify::center
                            align: Align::center
                            backdrop: Option::Some(Backdrop { interactive: true, ..Backdrop::regular() })
                            Svg(asset("icons/heart.svg")) { width: 20dp; height: 20dp; adaptive_ink: true; semantics.label: "Like" }
                        }
                        BlurView {
                            height: 48dp
                            padding: EdgeInsets { start: 22dp, end: 22dp }
                            corner_radius: 50%
                            corner_shape: smooth
                            justify: Justify::center
                            align: Align::center
                            backdrop: Option::Some(Backdrop { interactive: true, ..Backdrop::regular() })
                            Text("Share") { font_size: 15sp; font_weight: FontWeight::semibold; adaptive_ink: true }
                        }
                        BlurView {
                            height: 48dp
                            padding: EdgeInsets { start: 22dp, end: 22dp }
                            corner_radius: 50%
                            corner_shape: smooth
                            justify: Justify::center
                            align: Align::center
                            backdrop: Option::Some(Backdrop { interactive: true, ..Backdrop::regular() })
                            Text("Edit") { font_size: 15sp; font_weight: FontWeight::semibold; adaptive_ink: true }
                        }
                    }
                }
            }
            Note { text: "Glass samples what the window has drawn behind it; inside a group drawn offscreen — a rounded clip, an opacity below one — it draws nothing, so this stage clips square." }
        }
    }
}
