// Infinite zoom: a world nested five levels deep, each a tenth the size of
// the one holding it, all of it boxes, circles, gradients and text, so every
// edge is worked out where it lands and stays sharp at any magnification.

import viso::math::round
import viso::time
import world::{galaxy, belt, city}
import parts::{Pill}

const W: F32 = 900.0
const H: F32 = 680.0

fn star(tone: I64) -> Color {
    match tone {
        0 => #9fc4ff
        1 => #ffd9a8
        2 => #ffffff
        3 => #c9a6ff
        4 => #ff9ecf
        _ => #8090b0
    }
}

fn rock(tone: I64) -> Color {
    match tone {
        0 => #8a7f74
        1 => #b3a593
        _ => #6d6158
    }
}

fn roof(tone: I64) -> Color {
    match tone {
        0 => #3b4a63
        1 => #50607d
        2 => #6b7a96
        _ => #8592ab
    }
}

fn orbits() -> List<F32> {
    [110.0, 190.0, 270.0, 360.0, 470.0]
}

fn bars() -> List<F32> {
    [0.35, 0.6, 0.45, 0.8, 0.55, 0.95, 0.7, 0.4, 0.85, 0.5]
}

// Level 0: a spiral galaxy, its core holding level 1.
component Galaxy {
    input shown: Bool = true
    view {
        Absolute {
            width: 900dp
            height: 680dp
            corner_radius: 28dp
            background: [
                #03040b,
                Fill::radial { x: 0.3, y: 0.35, colors: [#4b1d7a66, #4b1d7a00], stops: [0.0, 0.55] },
                Fill::radial { x: 0.72, y: 0.66, colors: [#103d7a66, #103d7a00], stops: [0.0, 0.5] },
            ]
            Absolute {
                width: fill
                height: fill
                opacity: if shown { 1.0 } else { 0.0 }
                transition.opacity: Transition { duration: 420ms }
                background: Fill::radial { colors: [#ffb46a40, #ff6a9a18, #00000000], stops: [0.0, 0.25, 0.6] }
                for d in galaxy() key d.id {
                    Column { absolute.start: (d.x - d.r) * 1dp; absolute.top: (d.y - d.r) * 1dp; width: d.r * 2dp; height: d.r * 2dp; corner_radius: 50%; background: star(d.tone) }
                }
                Column {
                    absolute.start: 360dp
                    absolute.top: 250dp
                    width: 180dp
                    height: 180dp
                    corner_radius: 50%
                    background: Fill::radial { colors: [#fff6e6, #ffd08a, #ff8a5c70, #ff5c8a00], stops: [0.0, 0.1, 0.3, 0.7] }
                }
                Text("THE SPECTRA GALAXY") { absolute.start: 36dp; absolute.top: 30dp; font_size: 15sp; color: #e8ecff }
                Text("Two arms, four hundred stars, one of them ours.") { absolute.start: 36dp; absolute.top: 54dp; font_size: 11sp; color: #8f9bc4 }
                Text("Sol Prime is in the core. Zoom in.") { absolute.start: 36dp; absolute.top: 636dp; font_size: 11sp; color: #8f9bc4 }
            }
        }
    }
}

// Level 1: the star system, its middle planet holding level 2.
component System {
    input shown: Bool = true
    view {
        Absolute {
            width: 900dp
            height: 680dp
            opacity: if shown { 1.0 } else { 0.0 }
            transition.opacity: Transition { duration: 420ms }
            // Orbits round the sun.
            for (i, r) in orbits().enumerate() key i {
                Column {
                    absolute.start: (180.0 - r) * 1dp
                    absolute.top: (340.0 - r) * 1dp
                    width: r * 2dp
                    height: r * 2dp
                    corner_radius: 50%
                    border: Border { width: 1dp, color: if i == 2 { #8ab4ff90 } else { #ffffff24 } }
                }
            }
            for d in belt() key d.id {
                Column { absolute.start: (d.x - d.r) * 1dp; absolute.top: (d.y - d.r) * 1dp; width: d.r * 2dp; height: d.r * 2dp; corner_radius: 50%; background: rock(d.tone) }
            }
            Column {
                absolute.start: 100dp
                absolute.top: 260dp
                width: 160dp
                height: 160dp
                corner_radius: 50%
                background: Fill::radial { x: 0.45, y: 0.42, colors: [#fffbe8, #ffd36b, #ff8a2a], stops: [0.0, 0.45, 1.0] }
                shadow: [
                    Shadow { y: 0dp, blur: 60dp, spread: 10dp, color: #ff9a3aa0 },
                    Shadow { y: 0dp, blur: 160dp, spread: 40dp, color: #ff6a2a50 },
                ]
            }
            Column { absolute.start: (180.0 + 110.0 * 1.3 - 7.0) * 1dp; absolute.top: (340.0 - 7.0) * 1dp; width: 7.0 * 2dp; height: 7.0 * 2dp; corner_radius: 50%; background: #c7b299 }
            Column { absolute.start: (180.0 - 190.0 * 0.9 - 11.0) * 1dp; absolute.top: (340.0 + 190.0 * 0.36 - 11.0) * 1dp; width: 11.0 * 2dp; height: 11.0 * 2dp; corner_radius: 50%; background: #e3a86b }
            Column { absolute.start: (180.0 + 360.0 * 0.95 - 18.0) * 1dp; absolute.top: (340.0 - 360.0 * 0.34 - 18.0) * 1dp; width: 18.0 * 2dp; height: 18.0 * 2dp; corner_radius: 50%; background: #d9c39a }
            Column { absolute.start: (180.0 + 470.0 * 0.55 - 14.0) * 1dp; absolute.top: (340.0 + 470.0 * 0.42 - 14.0) * 1dp; width: 14.0 * 2dp; height: 14.0 * 2dp; corner_radius: 50%; background: #8fd0e8 }
            // Spectra itself, where the next level sits.
            Column {
                absolute.start: 432dp
                absolute.top: 322dp
                width: 36dp
                height: 36dp
                corner_radius: 50%
                background: Fill::radial { x: 0.35, y: 0.3, colors: [#bfe6ff, #3f8cff, #12306e], stops: [0.0, 0.5, 1.0] }
                shadow: Shadow { blur: 18dp, color: #4aa8ff80 }
            }
            Text("Sol Prime") { absolute.start: 140dp; absolute.top: 430dp; font_size: 10sp; color: #ffd9a8 }
            Text("Spectra") { absolute.start: 474dp; absolute.top: 312dp; font_size: 10sp; color: #bfe0ff }
            Text("the Belt") { absolute.start: 520dp; absolute.top: 486dp; font_size: 8sp; color: #b3a593 }
            Text("SOL PRIME SYSTEM · 5 planets") { absolute.start: 40dp; absolute.top: 40dp; font_size: 12sp; color: #e8ecff }
        }
    }
}

// Level 2: the planet, its city lights holding level 3.
component Planet {
    input shown: Bool = true
    view {
        Absolute {
            width: 900dp
            height: 680dp
            opacity: if shown { 1.0 } else { 0.0 }
            transition.opacity: Transition { duration: 420ms }
            Column {
                absolute.start: 200dp
                absolute.top: 90dp
                width: 500dp
                height: 500dp
                corner_radius: 50%
                shadow: [
                    Shadow { blur: 50dp, spread: 6dp, color: #4aa8ff70 },
                    Shadow { blur: 14dp, spread: 2dp, color: #9fd4ff60 },
                ]
                background: Fill::radial { x: 0.35, y: 0.3, colors: [#4fb0ff, #1d62c9, #0a2a66], stops: [0.0, 0.5, 1.0] }
                clip: true
                Absolute {
                    width: fill
                    height: fill
                    Column { absolute.start: 40dp; absolute.top: 70dp; width: 230dp; height: 150dp; corner_radius: 70dp; rotation: -18deg; background: [#3f8f4f, Fill::linear { colors: [#6fbf62, #2e6e3e] }] }
                    Column { absolute.start: 190dp; absolute.top: 180dp; width: 170dp; height: 140dp; corner_radius: 60dp; rotation: 24deg; background: [#4f9a52, Fill::linear { angle: 120deg, colors: [#c8b377, #4f9a52], stops: [0.0, 0.6] }] }
                    Column { absolute.start: 300dp; absolute.top: 330dp; width: 150dp; height: 100dp; corner_radius: 50dp; rotation: -8deg; background: [#7aa35a, Fill::linear { colors: [#a5c272, #4d7c3c] }] }
                    Column { absolute.start: 70dp; absolute.top: 300dp; width: 110dp; height: 70dp; corner_radius: 35dp; rotation: 40deg; background: #d8c48f }
                    Column { absolute.start: 120dp; absolute.top: 40dp; width: 180dp; height: 36dp; corner_radius: 18dp; rotation: -10deg; background: #ffffffa8 }
                    Column { absolute.start: 260dp; absolute.top: 120dp; width: 140dp; height: 26dp; corner_radius: 13dp; rotation: 8deg; background: #ffffff90 }
                    Column { absolute.start: 60dp; absolute.top: 250dp; width: 160dp; height: 22dp; corner_radius: 11dp; rotation: -4deg; background: #ffffff80 }
                    Column { absolute.start: 280dp; absolute.top: 400dp; width: 120dp; height: 20dp; corner_radius: 10dp; rotation: 12deg; background: #ffffff70 }
                    // The city, a patch of streets at the middle.
                    Column { absolute.start: 205dp; absolute.top: 216dp; width: 90dp; height: 68dp; corner_radius: 10dp; background: #2a3a2e }
                    // Night falls over the far side.
                    Column {
                        width: 500dp
                        height: 500dp
                        background: Fill::radial { x: 0.3, y: 0.28, colors: [#00000000, #00000000, #020615e0], stops: [0.0, 0.55, 1.0] }
                    }
                }
            }
            Column {
                absolute.start: 760dp
                absolute.top: 120dp
                width: 60dp
                height: 60dp
                corner_radius: 50%
                background: Fill::radial { x: 0.35, y: 0.3, colors: [#f2f2f2, #9a9aa6, #3c3c48], stops: [0.0, 0.6, 1.0] }
            }
            Text("SPECTRA") { absolute.start: 40dp; absolute.top: 40dp; font_size: 13sp; color: #e8ecff }
            Text("Ocean world · one moon · 7.2 billion people") { absolute.start: 40dp; absolute.top: 62dp; font_size: 10sp; color: #9fb6e0 }
            Text("Luma") { absolute.start: 768dp; absolute.top: 190dp; font_size: 10sp; color: #c8c8d0 }
        }
    }
}

// Level 3: the city, its plaza holding level 4.
component City {
    view {
        Absolute {
            width: 900dp
            height: 680dp
            corner_radius: 100dp
            background: [#1e2b22, Fill::radial { colors: [#2e4434, #1a261d] }]
            clip: true
            Column { absolute.start: -100dp; absolute.top: 470dp; width: 1200dp; height: 46dp; rotation: -9deg; background: [#1f5a9e, Fill::linear { colors: [#2b74c4, #194a85] }] }
            for b in city() key b.id {
                Column {
                    absolute.start: b.x * 1dp
                    absolute.top: b.y * 1dp
                    width: b.w * 1dp
                    height: b.h * 1dp
                    corner_radius: 3dp
                    background: [roof(b.tone), Fill::linear { colors: [#ffffff22, #00000030] }]
                    shadow: Shadow { x: 1.5dp, y: 2dp, blur: 3dp, color: #00000080 }
                }
            }
            Column {
                absolute.start: 382dp
                absolute.top: 272dp
                width: 136dp
                height: 136dp
                corner_radius: 20dp
                background: [#d9d2c3, Fill::radial { colors: [#efe9dc, #c9bfa9] }]
                border: Border { width: 2dp, color: #a8a08c }
            }
            Row {
                absolute.start: 64dp
                absolute.top: 40dp
                padding: EdgeInsets::axes(inline: 12dp, block: 6dp)
                corner_radius: 50%
                background: #0b1220d0
                border: Border { width: 1dp, color: #ffffff22 }
                Text("LUMEN CITY · old town") { font_size: 13sp; color: #e8ecff }
            }
            Text("the river Iri") { absolute.start: 640dp; absolute.top: 452dp; font_size: 9sp; color: #9fc8ff }
            Text("Plaza of Lines") { absolute.start: 424dp; absolute.top: 392dp; font_size: 6sp; color: #7d7360 }
        }
    }
}

// Level 4: a poster in the plaza, as far as the world goes.
component Poster {
    view {
        Column {
            width: 520dp
            height: 400dp
            padding: 34dp
            gap: 14dp
            corner_radius: 28dp
            background: [
                #0c1022,
                Fill::linear { angle: 135deg, colors: [#2a2f7a, #0c1022, #4a1a5a], stops: [0.0, 0.55, 1.0] },
            ]
            border: Border { width: 1dp, color: #ffffff30 }
            shadow: Shadow { y: 18dp, blur: 40dp, color: #00000090 }
            Text("10 000× deep") {
                font_size: 44sp
                font_weight: FontWeight::bold
                spans: [
                    Span { text: "10 000×", color: Option::Some(#8ab4ff) },
                    Span { text: " deep", color: Option::Some(#f2f4ff) },
                ]
            }
            Text("Every edge here is worked out at the pixel it lands on: boxes and circles by their distance fields, glyphs from multi-channel distance fields. Nothing is a picture blown up.") {
                width: fill
                soft_wrap: true
                font_size: 15sp
                color: #c6cce0
            }
            Row {
                gap: 8dp
                for (i, t) in ["SDF boxes", "MTSDF glyphs", "GPU transforms", "no textures"].enumerate() key i {
                    Row {
                        padding: EdgeInsets::axes(inline: 10dp, block: 4dp)
                        corner_radius: 50%
                        background: #ffffff14
                        border: Border { width: 1dp, color: #ffffff24 }
                        Text(t) { font_size: 11sp; color: #e8ecff }
                    }
                }
            }
            Row {
                width: fill
                height: fill
                gap: 8dp
                align: Align::end
                for (i, v) in bars().enumerate() key i {
                    Column {
                        width: fill
                        height: (v * 120.0) * 1dp
                        corner_radius: 6dp
                        background: Fill::linear { colors: [#d38bff, #8ab4ff] }
                    }
                }
            }
            Text("Look closer still: the fine print stays print.") { font_size: 9sp; color: #8a93b6 }
            Text("Set in Noto Sans, drawn from distance fields, transformed on the GPU, never re-rasterized on the way down.") { font_size: 3sp; color: #8a93b6 }
        }
    }
}

// One level of the world: `scale` the size of its parent, about the middle.
component Level {
    input scale: F32 = 0.1
    view {
        Stack {
            width: 900dp
            height: 680dp
            content_align: Alignment2D::center
            scale: scale
            slot
        }
    }
}

// The depth a scale shows, by name.
fn level_name(zoom: F32) -> String {
    if zoom < 3.0 { "The Spectra galaxy" }
    else if zoom < 30.0 { "The Sol Prime system" }
    else if zoom < 300.0 { "Planet Spectra" }
    else if zoom < 3000.0 { "Lumen City" }
    else { "A poster in the plaza" }
}

// A scale as the readout shows it: a decimal below ten, whole above.
fn times(zoom: F32) -> String {
    if zoom < 10.0 {
        let z = round(zoom as F64 * 10.0) / 10.0
        "{z}×"
    } else {
        let z = round(zoom as F64) as I64
        if z < 1000 {
            "{z}×"
        } else {
            let (k, r) = (z / 1000, z % 1000)
            let pad = if r < 10 { "00" } else if r < 100 { "0" } else { "" }
            "{k} {pad}{r}×"
        }
    }
}

fn ladder() -> List<F32> {
    [1.0, 10.0, 100.0, 1000.0, 10000.0]
}

fn rung(scale: F32) -> String {
    if scale < 5.0 { "1×" }
    else if scale < 50.0 { "10×" }
    else if scale < 500.0 { "100×" }
    else if scale < 5000.0 { "1 000×" }
    else { "10 000×" }
}

export component ZoomPage {
    state zoom: F32 = 1.0
    state diving = false

    task beat() -> I64 {
        await time::sleep(33ms)
        0
    }

    // One step of the dive: a little deeper, then the next beat.
    action step() {
        if diving && zoom < 9000.0 {
            world.zoom_by(1.045, true)
            start beat() as beating {
                policy = [TaskPolicy::keep_latest]
                success (_v) { step() }
            }
        } else {
            diving = false
        }
    }

    action dive() {
        if diving {
            diving = false
        } else {
            if zoom >= 9000.0 { world.zoom_to(1.0) }
            diving = true
            step()
        }
    }

    view {
        Stack {
            width: fill
            height: fill
            background: #020308
            node world: InteractiveViewer {
                width: fill
                height: fill
                min_scale: 0.6
                max_scale: 20000.0
                double_tap: Option::Some(10.0)
                semantics.label: "Zoomable world"
                on zoom_changed(e) { zoom = e.scale }
                Stack {
                    width: 900dp
                    height: 680dp
                    Galaxy { shown: zoom < 4.0 }
                    Level {
                        System { shown: zoom < 40.0 }
                        Level {
                            Planet { shown: zoom < 3000.0 }
                            Level {
                                City {}
                                Level { Poster {} }
                            }
                        }
                    }
                }
            }
            Column {
                stack.align: Option::Some(Alignment2D::top_end)
                margin: 18dp
                padding: 16dp
                gap: 10dp
                width: 324dp
                corner_radius: 18dp
                // Solid rather than frosted: a backdrop would redraw the world
                // under it every frame the zoom moves.
                background: #0b0e1ae8
                border: Border { width: 1dp, color: #ffffff1c }
                shadow: Shadow { y: 10dp, blur: 30dp, color: #00000080 }
                Row {
                    width: fill
                    align: Align::end
                    gap: 10dp
                    Text(times(zoom)) {
                        font_size: 30sp
                        font_weight: FontWeight::bold
                        color: #f4f6ff
                        semantics.label: "Zoom"
                        semantics.value: Option::Some(times(zoom))
                    }
                    Text(level_name(zoom)) { width: fill; font_size: 12sp; color: #8ab4ff; margin: EdgeInsets { bottom: 6dp } }
                }
                Row {
                    gap: 6dp
                    for (i, s) in ladder().enumerate() key i {
                        Pill {
                            text: rung(s)
                            lit: zoom > s * 0.5 && zoom < s * 2.0
                            on pressed { diving = false; world.zoom_to(s, true) }
                        }
                    }
                }
                Row {
                    gap: 6dp
                    Pill { text: if diving { "Stop" } else { "Dive" }; lit: diving; on pressed { dive() } }
                    Pill { text: "Surface"; on pressed { diving = false; world.zoom_to(1.0, true) } }
                }
                Text("Pinch, Control-scroll, double-click or + and −. Drag to pan; 0 resets.") {
                    width: fill
                    soft_wrap: true
                    font_size: 11sp
                    color: #8a93a6
                }
            }
        }
    }
}
