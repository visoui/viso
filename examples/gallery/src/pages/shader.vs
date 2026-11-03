// A shader view: a box painted by a fragment shader written in .vs,
// compiled at build time for the target's GPU, its parameters bound to
// state like any property.

import gallery::Route
import kit::{Page, Sample, Readout, Note, one_place}
import viso::math::Vec2F32

// Rings of `tint` spreading out from `center`, fading toward the edge.
// Reading `time` keeps the view drawing while it is on screen.
shader Rings {
    instance tint: ColorLinear
    instance rings: F32
    instance center: Vec2F32

    fragment () -> ColorLinear {
        let d = distance(uv, center)
        let wave = 0.5 + 0.5 * cos((d * rings - time * 0.5) * 6.2831855)
        let fade = 1.0 - smoothstep(0.3, 0.5, d)
        let k = wave * fade
        return ColorLinear(tint.r * k, tint.g * k, tint.b * k, 1.0)
    }
}

// A plasma of two colors, moving with time.
shader Plasma {
    instance a: ColorLinear
    instance b: ColorLinear
    instance speed: F32

    fragment () -> ColorLinear {
        let p = uv * 6.0
        let t = time * speed
        let v = sin(p.x + t) + sin(p.y * 1.3 - t) + sin((p.x + p.y) * 0.7 + t * 0.6)
        let k = 0.5 + 0.5 * sin(v * 1.5)
        return ColorLinear(a.r + (b.r - a.r) * k, a.g + (b.g - a.g) * k, a.b + (b.b - a.b) * k, 1.0)
    }
}

export component ShaderPage {
    state rings: F32 = 6.0
    state cx: F32 = 0.5
    state speed: F32 = 1.0

    view {
        Page {
            page: Route::shader
            Sample {
                title: "Ripples"
                caption: "shader Rings declares instance parameters and a fragment function; a ShaderView paints its box with Rings {{ .. }}, its parameters bound like properties. Drag the sliders."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Text("Rings")
                    Slider { width: 180dp; min: 1.0; max: 16.0; semantics.label: "Rings"; bind value <=> rings }
                    Text("Center")
                    Slider { width: 180dp; min: 0.2; max: 0.8; semantics.label: "Center"; bind value <=> cx }
                    Readout { label: "rings"; value: one_place(rings as F64) }
                }
                Stack {
                    width: fill
                    height: 260dp
                    corner_radius: 14dp
                    clip: true
                    ShaderView {
                        shader: Rings { tint: #3b6cf0, rings: rings, center: Vec2F32::new(cx, 0.5) }
                        width: fill
                        height: 260dp
                        semantics.label: "Rings spreading out"
                    }
                }
            }
            Sample {
                title: "Plasma"
                caption: "A second shader of the same file; time drives it."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Text("Speed")
                    Slider { width: 200dp; min: 0.0; max: 3.0; semantics.label: "Speed"; bind value <=> speed }
                }
                Stack {
                    width: fill
                    height: 200dp
                    corner_radius: 14dp
                    clip: true
                    ShaderView {
                        shader: Plasma { a: #4b3fd8, b: #1fa2c4, speed: speed }
                        width: fill
                        height: 200dp
                        semantics.label: "A moving plasma"
                    }
                }
            }
            Note { text: "Shaders compile at build time for the target's GPU backend, and the headless CPU raster runs them too, so tests can look at what they draw." }
        }
    }
}
