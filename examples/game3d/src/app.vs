// Starfall Isle's screen: the island as the game draws it, through a
// shockwave pass of its own, and over it the HUD and the title, intro,
// pause and end cards, ordinary components reading the game through its
// queries.

import island::{Phase}
import viso::math::Vec2F32

const INK: Color = #fff8e8
const DIM: Color = #fff8e8b0
const PANEL: Color = #10162acc
const GOLD: Color = #ffd25a
const SHARD: Color = #7fe6ff
const HEART: Color = #ff5f6d
const MOON: Color = #b9c8ff

fn tally(found: I64, total: I64) -> String {
    "{found} / {total}"
}

fn labelled(label: String, n: I64) -> String {
    "{label} {n}"
}

fn clock(seconds: I64) -> String {
    let s = seconds % 60
    if s < 10 { "{seconds / 60}:0{s}" } else { "{seconds / 60}:{s}" }
}

// The ring a pulse of starlight sends out from the middle of the screen:
// the picture pushed outward across a band `ring` out, `strength` of it,
// the band tinted the shards' cyan.
shader Shockwave {
    instance strength: F32
    instance ring: F32
    texture picture: Texture2D<Vec4F32>
    sampler linear: Sampler

    fragment () -> Vec4F32 {
        let centre = Vec2F32(0.5, 0.55)
        let d = (uv - centre) * Vec2F32(rect_size.x / rect_size.y, 1.0)
        let r = length(d)
        let band = 1.0 - smoothstep(0.0, 0.12, abs(r - ring))
        let push = band * strength * 0.06
        let along = d / max(r, 0.0001) * push
        let at = uv - along * Vec2F32(rect_size.y / rect_size.x, 1.0)
        let light = sample(picture, linear, at)
        let glint = band * strength * 0.5
        return Vec4F32(light.x + glint * 0.5, light.y + glint * 0.9, light.z + glint, light.w)
    }
}

// A rounded pill of the HUD.
component Pill {
    view {
        Row {
            padding: EdgeInsets { start: 14dp, end: 14dp, top: 8dp, bottom: 8dp }
            gap: 10dp
            align: Align::center
            corner_radius: 18dp
            background: PANEL
            slot
        }
    }
}

// A small round lamp: one of Pip's lives, lit or spent.
component Lamp {
    input lit: Bool

    view {
        Column {
            width: 14dp
            height: 14dp
            corner_radius: 7dp
            background: if lit { HEART } else { #ffffff26 }
            border: Border { width: 1dp, color: if lit { #ffb3ba } else { #ffffff40 } }
        }
    }
}

// A meter `fraction` full, in `color`.
component Meter {
    input fraction: F64
    input color: Color

    view {
        Row {
            width: 90dp
            height: 8dp
            corner_radius: 4dp
            background: #ffffff1f
            Column {
                width: (90.0 * fraction) as F32 * 1dp
                height: 8dp
                corner_radius: 4dp
                background: color
            }
        }
    }
}

// A key and what it does.
component Hint {
    input keys: String
    input does: String

    view {
        Row {
            gap: 8dp
            align: Align::center
            Row {
                padding: EdgeInsets { start: 7dp, end: 7dp, top: 2dp, bottom: 2dp }
                corner_radius: 5dp
                background: #ffffff1f
                border: Border { width: 1dp, color: #ffffff40 }
                Text(keys) { font_size: 12sp; color: INK }
            }
            Text(does) { font_size: 13sp; color: DIM }
        }
    }
}

// A card in the middle of the screen.
component Card {
    view {
        Column {
            width: 470dp
            padding: 30dp
            gap: 14dp
            align: Align::center
            corner_radius: 24dp
            background: #0c1226e0
            border: Border { width: 1dp, color: #ffffff22 }
            shadow: Shadow { y: 10dp, blur: 40dp, color: #00000080 }
            slot
        }
    }
}

component Title {
    input heading: String
    input tagline: String

    view {
        Column {
            gap: 6dp
            align: Align::center
            Text(heading) {
                font_size: 40sp
                font_weight: FontWeight::bold
                color: GOLD
                text_shadow: [TextShadow { y: 2dp, blur: 12dp, color: #ff9a3c90 }]
                semantics.role: Role::heading
                semantics.heading_level: 1
                align: TextAlign::center
            }
            Text(tagline) {
                width: 400dp
                font_size: 15sp
                color: DIM
                soft_wrap: true
                align: TextAlign::center
            }
        }
    }
}

component Controls {
    view {
        Column {
            gap: 7dp
            padding: EdgeInsets { top: 4dp }
            Hint { keys: "W A S D"; does: "walk, or drive the jeep" }
            Hint { keys: "Shift"; does: "sprint" }
            Hint { keys: "Space"; does: "jump; land on a Gloom to fly" }
            Hint { keys: "X"; does: "pulse of starlight: crates, rubble, Mossbacks" }
            Hint { keys: "Q  E"; does: "turn the camera" }
            Hint { keys: "F"; does: "get in or out of the jeep" }
            Hint { keys: "C  M"; does: "change the look · map view" }
            Hint { keys: "Esc"; does: "pause" }
        }
    }
}

component Prompt {
    input text: String

    view {
        Text(text) {
            font_size: 15sp
            font_weight: FontWeight::semibold
            color: GOLD
        }
    }
}

export component Starfall {
    view {
        Stack {
            width: fill
            height: fill
            GameViewport {
                width: fill
                height: fill
                semantics.label: "Starfall Isle"
                display_pass: Shockwave { strength: game.shock(), ring: game.shock_ring() }
            }

            if game.phase() == Phase::playing || game.phase() == Phase::paused {
                // The HUD: shards and score on the left, the night, the
                // lamps and the clock on the right.
                Row {
                    width: fill
                    padding: 18dp
                    gap: 12dp
                    stack.align: Option::Some(Alignment2D::top)
                    Pill {
                        // A shard: a glinting chip of the star.
                        Column {
                            width: 12dp
                            height: 12dp
                            corner_radius: 3dp
                            background: [SHARD, Fill::linear { angle: 135deg, colors: [#ffffffc0, #ffffff00] }]
                            shadow: Shadow { blur: 8dp, color: #7fe6ffa0 }
                        }
                        Text(tally(game.shards_total() - game.shards_left(), game.shards_total())) {
                            font_size: 17sp
                            font_weight: FontWeight::semibold
                            color: INK
                            semantics.label: "Shards found"
                        }
                    }
                    Pill {
                        Text("{game.score()}") {
                            font_size: 17sp
                            font_weight: FontWeight::semibold
                            color: GOLD
                            semantics.label: "Score"
                        }
                    }
                    Row { width: fill }
                    Pill {
                        Text("Night") { font_size: 13sp; color: MOON }
                        Meter { fraction: game.night(); color: MOON }
                    }
                    Pill {
                        Lamp { lit: game.lives() >= 1 }
                        Lamp { lit: game.lives() >= 2 }
                        Lamp { lit: game.lives() >= 3 }
                    }
                    Pill {
                        Text(clock(game.seconds_left())) {
                            font_size: 17sp
                            font_weight: FontWeight::semibold
                            color: if game.seconds_left() <= 10 { HEART } else { INK }
                            semantics.label: "Time left"
                        }
                    }
                }
                Column {
                    padding: EdgeInsets { top: 78dp }
                    stack.align: Option::Some(Alignment2D::top)
                    if game.banner() != "" {
                        Pill { Prompt { text: game.banner() } }
                    }
                }
                // Bottom left: the pulse's charge and the look; bottom right
                // the speed at the wheel.
                Row {
                    width: fill
                    padding: 18dp
                    gap: 12dp
                    stack.align: Option::Some(Alignment2D::bottom)
                    Pill {
                        Text("Pulse") { font_size: 13sp; color: if game.pulse_ready() { SHARD } else { DIM } }
                        Meter { fraction: game.pulse_charge(); color: SHARD }
                    }
                    Pill {
                        Text("Look · {game.look_name()}") { font_size: 13sp; color: DIM }
                    }
                    if game.map_view() {
                        Pill { Text("Map") { font_size: 13sp; color: GOLD } }
                    }
                    Row { width: fill }
                    if game.driving() {
                        Pill {
                            Text("{game.km_h()}") {
                                font_size: 22sp
                                font_weight: FontWeight::bold
                                color: INK
                                semantics.label: "Speed"
                            }
                            Text("km/h") { font_size: 12sp; color: DIM }
                        }
                    }
                }
                Column {
                    padding: EdgeInsets { bottom: 70dp }
                    stack.align: Option::Some(Alignment2D::bottom)
                    if game.near_jeep() && !game.driving() {
                        Pill { Prompt { text: "Press F to drive the jeep" } }
                    } else if game.driving() {
                        Pill { Prompt { text: "Bowl the Mossbacks home · F to climb out" } }
                    }
                }
            }

            if game.phase() == Phase::title {
                Column {
                    stack.align: Option::Some(Alignment2D::center)
                    Card {
                        Title {
                            heading: "Starfall Isle"
                            tagline: "Stormlight. A star broke over the island at dusk. Gather its shards with Pip the lamplighter and relight the beacon before the storm-night swallows the isle."
                        }
                        Controls {}
                        Prompt { text: "Press Enter or Space to begin" }
                        if game.best() > 0 {
                            Text(labelled("Best", game.best())) { font_size: 13sp; color: DIM }
                        }
                    }
                }
            }

            if game.skippable() {
                Column {
                    padding: 22dp
                    stack.align: Option::Some(Alignment2D::top_end)
                    Pill { Text("Enter to skip") { font_size: 12sp; color: DIM } }
                }
            }

            if game.phase() == Phase::paused {
                Column {
                    stack.align: Option::Some(Alignment2D::center)
                    Card {
                        Title { heading: "Paused"; tagline: "The island holds its breath." }
                        Hint { keys: "Esc"; does: "resume" }
                        Hint { keys: "R"; does: "start the round over" }
                        Hint { keys: "C"; does: "change the look" }
                    }
                }
            }

            if game.phase() == Phase::won {
                Column {
                    stack.align: Option::Some(Alignment2D::center)
                    Card {
                        Title { heading: "The beacon blazes!"; tagline: "Every shard is home, the storm breaks and the island glows through the night." }
                        Text(labelled("Score", game.score())) { font_size: 22sp; font_weight: FontWeight::semibold; color: INK }
                        Text(labelled("Best", game.best())) { font_size: 13sp; color: DIM }
                        Prompt { text: "Press Enter to play again" }
                    }
                }
            }

            if game.phase() == Phase::lost {
                Column {
                    stack.align: Option::Some(Alignment2D::center)
                    Card {
                        Title { heading: "Night falls"; tagline: "{game.shards_left()} shards still glimmer out in the storm." }
                        Text(labelled("Score", game.score())) { font_size: 22sp; font_weight: FontWeight::semibold; color: INK }
                        Text(labelled("Best", game.best())) { font_size: 13sp; color: DIM }
                        Prompt { text: "Press Enter to try again" }
                    }
                }
            }
        }
    }
}
