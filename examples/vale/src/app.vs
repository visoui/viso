// Lumen Vale's screen: the valley as the game draws it and, over it, a
// panel naming each feature, its key and whether it is on, and what the
// load puts in the scene.

import vale::{Act}

const INK: Color = #f4f7ff
const DIM: Color = #f4f7ffa0
const PANEL: Color = #0c1220c0
const ON: Color = #8fe3a8
const OFF: Color = #ff8f8f

// One feature's row: its key, its name and whether it is on.
component Feature {
    input key: String
    input name: String
    input state: String

    view {
        Row {
            gap: 8dp
            align: Align::center
            Text(key) { font_size: 12sp; color: DIM; width: 18dp }
            Text(name) { font_size: 13sp; color: INK; width: 120dp }
            Text(state) { font_size: 13sp; color: if state == "on" { ON } else { OFF } }
        }
    }
}

component Count {
    input name: String
    input n: I64

    view {
        Row {
            gap: 8dp
            Text(name) { font_size: 12sp; color: DIM; width: 146dp }
            Text("{n}") { font_size: 13sp; color: INK }
        }
    }
}

export component Vale {
    view {
        Stack {
            width: fill
            height: fill
            GameViewport {
                width: fill
                height: fill
                semantics.label: "Lumen Vale"
            }
            Column {
                padding: 16dp
                stack.align: Option::Some(Alignment2D::top_start)
                Column {
                    padding: 14dp
                    gap: 5dp
                    corner_radius: 12dp
                    background: PANEL
                    Text("Lumen Vale · {game.hour_text()}") { font_size: 16sp; font_weight: FontWeight::semibold; color: INK }
                    Text("{game.view_name()} · load {game.load()}") { font_size: 12sp; color: DIM }
                    Feature { key: "1"; name: "Grass"; state: game.grass() }
                    Feature { key: "2"; name: "Water"; state: game.water() }
                    Feature { key: "3"; name: "Mist and shafts"; state: game.mist() }
                    Feature { key: "4"; name: "Reflections"; state: game.reflect() }
                    Feature { key: "5"; name: "Bounce light"; state: game.bounce() }
                    Feature { key: "6"; name: "Fire effects"; state: game.fire() }
                    Feature { key: "7"; name: "Point shadows"; state: game.shadows() }
                    Feature { key: "8"; name: "Auto exposure"; state: game.exposure() }
                    Feature { key: "T"; name: "Sky turning"; state: game.sky_turning() }
                    Count { name: "Lights"; n: game.lights() }
                    Count { name: "Shadowed lights"; n: game.shadowed() }
                    Count { name: "GPU effects"; n: game.effects() }
                    Count { name: "Rigid crates"; n: game.crates() }
                    Text("H +3 h · V view · L load · Space hold") { font_size: 11sp; color: DIM }
                }
            }
        }
    }
}
