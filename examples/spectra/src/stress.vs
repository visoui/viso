// Stress: tens of thousands of shapes moving every frame. Rebuilt, each
// frame places every shape anew and uploads them all; spun, the shapes sit on
// rings drawn once and only the rings' places change.

import viso::math::round
import parts::{Pill, grouped}

fn presets() -> List<F32> {
    [1000.0, 10000.0, 50000.0, 100000.0]
}

fn short(n: F32) -> String {
    if n < 1000.0 { "{n}" } else {
        let k = round(n as F64 / 1000.0) as I64
        "{k}k"
    }
}

fn tenths(v: F32) -> String {
    let r = round(v as F64 * 10.0) / 10.0
    "{r}"
}

export component StressPage {
    state count: F32 = 10000.0
    state spin = false
    state fps: F32 = 0.0
    state cost: F32 = 0.0

    computed shapes: I64 = round(count as F64) as I64

    view {
        Stack {
            width: fill
            height: fill
            background: [#04050a, Fill::radial { colors: [#151a3a, #04050a], stops: [0.0, 0.8] }]
            Swarm {
                width: fill
                height: fill
                count: shapes
                spin: spin
                semantics.label: "Swarm"
                on measured(v) { fps = v }
                on built(v) { cost = v }
            }
            Column {
                stack.align: Option::Some(Alignment2D::top_start)
                margin: 20dp
                width: 320dp
                padding: 18dp
                gap: 12dp
                corner_radius: 18dp
                // Solid rather than frosted: a backdrop would redraw the
                // rings under it every frame they turn.
                background: #0b0e1ae8
                border: Border { width: 1dp, color: #ffffff1c }
                shadow: Shadow { y: 10dp, blur: 30dp, color: #00000080 }
                Row {
                    width: fill
                    gap: 10dp
                    align: Align::end
                    Text(if fps > 0.0 { tenths(fps) } else { "–" }) {
                        font_size: 34sp
                        font_weight: FontWeight::bold
                        color: #f4f6ff
                        semantics.label: "Frame rate"
                        semantics.value: Option::Some(tenths(fps))
                    }
                    Text("fps") { font_size: 13sp; color: #8ab4ff; margin: EdgeInsets { bottom: 7dp } }
                    Column { width: fill }
                    Text(if fps > 0.0 { tenths(1000.0 / fps) } else { "" }) {
                        font_size: 12sp
                        color: #e8ecf4
                        margin: EdgeInsets { bottom: 8dp }
                    }
                    Text(if fps > 0.0 { "ms a frame" } else { "" }) {
                        font_size: 12sp
                        color: #aab2c4
                        margin: EdgeInsets { bottom: 8dp }
                    }
                }
                Row {
                    gap: 5dp
                    Text(grouped(shapes)) {
                        font_size: 13sp
                        font_weight: FontWeight::semibold
                        color: #e8ecf4
                        semantics.label: "Shapes"
                        semantics.value: Option::Some("{shapes}")
                    }
                    Text("shapes, moving every frame") { font_size: 13sp; color: #aab2c4 }
                }
                Row {
                    gap: 6dp
                    Pill { text: "Rebuilt"; lit: !spin; on pressed { spin = false } }
                    Pill { text: "Spun by place"; lit: spin; on pressed { spin = true } }
                }
                Slider {
                    width: fill
                    min: 500.0
                    max: 100000.0
                    value: count
                    tint: Option::Some(#8ab4ff)
                    semantics.label: "Shape count"
                    on changed(e) { count = e.value }
                }
                Row {
                    gap: 6dp
                    for (i, n) in presets().enumerate() key i {
                        Pill { text: short(n); lit: shapes == round(n as F64) as I64; on pressed { count = n } }
                    }
                }
                Text(if spin {
                    "The shapes sit on 36 rings drawn once. A frame only turns the rings, by their places: no shape is rewritten or uploaded."
                } else {
                    "Each frame works out every shape's place and hands the renderer a new drawing of them all; they still draw in a handful of batches."
                }) {
                    width: fill
                    soft_wrap: true
                    font_size: 12sp
                    color: #aab2c4
                }
                if !spin && cost > 0.0 {
                    Row {
                        gap: 4dp
                        Text("Building a frame's shapes takes") { font_size: 11sp; color: #8a93a6 }
                        Text(tenths(cost)) { font_size: 11sp; color: #c4cad6 }
                        Text("ms") { font_size: 11sp; color: #8a93a6 }
                    }
                }
            }
        }
    }
}
