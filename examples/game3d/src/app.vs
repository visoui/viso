// Starfall Isle's screen: the island as the game draws it, and over it the
// HUD and the title, pause and end cards, ordinary components reading the
// game through its queries.

import island::{Phase}

const INK: Color = #fff8e8
const DIM: Color = #fff8e8b0
const PANEL: Color = #10162acc
const GOLD: Color = #ffd25a
const SHARD: Color = #7fe6ff
const HEART: Color = #ff5f6d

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
            width: 440dp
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
            }
            Text(tagline) {
                width: 380dp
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
            Hint { keys: "Space"; does: "jump" }
            Hint { keys: "Q  E"; does: "turn the camera" }
            Hint { keys: "F"; does: "get in or out of the jeep" }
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
            GameViewport { width: fill; height: fill; semantics.label: "Starfall Isle" }

            if game.phase() == Phase::playing || game.phase() == Phase::paused {
                // The HUD: shards and score on the left, the lamps and the
                // clock on the right.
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
                Column {
                    padding: EdgeInsets { bottom: 26dp }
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
                            tagline: "A star broke over the island at dusk. Help Pip the lamplighter gather its shards and relight the beacon before night falls."
                        }
                        Controls {}
                        Prompt { text: "Press Enter or Space to begin" }
                        if game.best() > 0 {
                            Text(labelled("Best", game.best())) { font_size: 13sp; color: DIM }
                        }
                    }
                }
            }

            if game.phase() == Phase::paused {
                Column {
                    stack.align: Option::Some(Alignment2D::center)
                    Card {
                        Title { heading: "Paused"; tagline: "The island holds its breath." }
                        Hint { keys: "Esc"; does: "resume" }
                        Hint { keys: "R"; does: "start the round over" }
                    }
                }
            }

            if game.phase() == Phase::won {
                Column {
                    stack.align: Option::Some(Alignment2D::center)
                    Card {
                        Title { heading: "The beacon shines!"; tagline: "Every shard is home and the island glows through the night." }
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
                        Title { heading: "Night falls"; tagline: "{game.shards_left()} shards still glimmer out on the hills." }
                        Text(labelled("Score", game.score())) { font_size: 22sp; font_weight: FontWeight::semibold; color: INK }
                        Text(labelled("Best", game.best())) { font_size: 13sp; color: DIM }
                        Prompt { text: "Press Enter to try again" }
                    }
                }
            }
        }
    }
}
