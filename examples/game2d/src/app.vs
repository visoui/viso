// Moonmint: the screen. A night sky drawn by a brush of its own, the
// hollow's tiles and sprites over it through an orthographic rig, lit by
// its lanterns, and the HUD and the
// title, pause and game-over cards over both, every number read from the
// game through its queries.

import viso::math::{Vec2F32, Vec3F32}
import night::{Night}

// The night behind the hollow: a sky darkening upward, twinkling stars, the
// moon and its halo, and two rows of far hills.
shader NightSky {
    fragment () -> ColorLinear {
        let aspect = rect_size.x / rect_size.y
        let p = Vec2F32(uv.x * aspect, uv.y)
        let mut c = mix(Vec3F32(0.004, 0.006, 0.030), Vec3F32(0.070, 0.035, 0.120), smoothstep(0.0, 1.0, uv.y))

        // Stars: one per cell at most, each twinkling at its own pace.
        let cells = p * 40.0
        let cell = floor(cells)
        let seed = fract(sin(dot(cell, Vec2F32(12.9898, 78.233))) * 43758.547)
        let place = Vec2F32(0.2 + 0.6 * fract(seed * 7.13), 0.2 + 0.6 * fract(seed * 3.71))
        let d = length(cells - cell - place)
        let lit = step(0.88, seed) * (1.0 - smoothstep(0.0, 0.08 + 0.06 * fract(seed * 11.0), d))
        let twinkle = 0.55 + 0.45 * sin(time * (1.5 + seed * 3.0) + seed * 40.0)
        let star = lit * twinkle * (1.0 - smoothstep(0.5, 0.8, uv.y))
        c = c + Vec3F32(0.8, 0.85, 0.9) * star

        // The moon, high on the right, and its halo.
        let m = length(p - Vec2F32(0.80 * aspect, 0.20))
        let halo = 0.20 * (1.0 - smoothstep(0.08, 0.45, m))
        c = c + Vec3F32(0.45, 0.60, 0.55) * halo
        c = mix(c, Vec3F32(0.95, 0.93, 0.72), 1.0 - smoothstep(0.075, 0.08, m))

        // Far hills: two soft silhouettes, the nearer one darker.
        let far = 0.70 + 0.035 * sin(p.x * 5.0 + 1.3) + 0.02 * sin(p.x * 13.0)
        let near = 0.79 + 0.04 * sin(p.x * 3.1 + 4.0) + 0.015 * sin(p.x * 17.0 + 2.0)
        c = mix(c, Vec3F32(0.030, 0.040, 0.090), smoothstep(far - 0.003, far + 0.003, uv.y))
        c = mix(c, Vec3F32(0.012, 0.022, 0.050), smoothstep(near - 0.003, near + 0.003, uv.y))
        return ColorLinear(c.x, c.y, c.z, 1.0)
    }
}

const MINT: Color = #8ff0c8
const AMBER: Color = #ffc861
const INK: Color = #0b0f24
const PALE: Color = #d9def5

// A lantern of the HUD: lit while the life it stands for is left.
component Lantern {
    input lit: Bool

    view {
        Column {
            align: center
            gap: 1dp
            Row {
                width: 8dp
                height: 3dp
                corner_radius: 1dp
                background: if lit { #8a6a3a } else { #3a3a4a }
            }
            Row {
                width: 14dp
                height: 18dp
                corner_radius: 5dp
                background: if lit { AMBER } else { #2a2d40 }
                border: Border { width: 1dp, color: if lit { #fff0c0 } else { #4a4d63 } }
                shadow: if lit {
                    Shadow { blur: 10dp, color: #ffc86199 }
                } else {
                    Shadow { blur: 0dp, color: #00000000 }
                }
            }
        }
    }
}

// A labelled number on a dark pill.
component Counter {
    input label: String
    input value: String
    input tint: Color = PALE

    view {
        Row {
            align: center
            gap: 8dp
            padding: EdgeInsets { start: 12dp, end: 12dp, top: 6dp, bottom: 6dp }
            corner_radius: 12dp
            background: INK
            Text(label) { font_size: 12sp; font_weight: semibold; color: #8d93b8 }
            Text(value) { font_size: 18sp; font_weight: bold; color: tint }
        }
    }
}

// A card centred on the screen.
component Card {
    view {
        Column {
            align: center
            gap: 12dp
            padding: EdgeInsets { start: 40dp, end: 40dp, top: 28dp, bottom: 28dp }
            corner_radius: 22dp
            background: INK
            border: Border { width: 1dp, color: #ffffff1f }
            shadow: Shadow { y: 6dp, blur: 30dp, color: #00000080 }
            slot
        }
    }
}

// A key and what it does, on the title card.
component Control {
    input keys: String
    input does: String

    view {
        Row {
            gap: 12dp
            align: center
            Text(keys) {
                width: 150dp
                font_size: 14sp
                font_weight: semibold
                color: MINT
                align: TextAlign::end
            }
            Text(does) { width: 220dp; font_size: 14sp; color: PALE }
        }
    }
}

// What the space bar does now, blinking.
component Prompt {
    input text: String

    view {
        Text(text) {
            font_size: 16sp
            font_weight: semibold
            color: if game.tick() % 70 < 48 { AMBER } else { #ffc86040 }
        }
    }
}

export component Moonmint {
    view {
        Stack {
            width: fill
            height: fill
            ShaderView { width: fill; height: fill; shader: NightSky {} }
            GameViewport { width: fill; height: fill }

            // Esc or P pauses a run and resumes it.
            KeyShortcut {
                chord: KeyChord { key: Key::escape }
                scope: ShortcutScope::window
                on triggered {
                    if game.is_paused() { game.resume() } else if game.playing() { game.pause() }
                }
            }
            KeyShortcut {
                chord: KeyChord { key: Key::char('p') }
                scope: ShortcutScope::window
                on triggered {
                    if game.is_paused() { game.resume() } else if game.playing() { game.pause() }
                }
            }

            // The HUD.
            Row {
                width: fill
                stack.align: Alignment2D::top
                padding: 14dp
                gap: 10dp
                align: center
                Counter { label: "SCORE"; value: "{game.score()}"; tint: #ffffff }
                if game.combo() > 1 {
                    Text("x{game.combo()}") { font_size: 22sp; font_weight: heavy; color: AMBER }
                }
                Row { width: fill }
                Row {
                    gap: 6dp
                    padding: EdgeInsets { start: 12dp, end: 12dp, top: 5dp, bottom: 5dp }
                    corner_radius: 12dp
                    background: INK
                    Lantern { lit: game.lives() >= 1 }
                    Lantern { lit: game.lives() >= 2 }
                    Lantern { lit: game.lives() >= 3 }
                }
                Row { width: fill }
                Counter { label: "NIGHT"; value: "{game.wave()}"; tint: MINT }
                Counter { label: "BEST"; value: "{game.best()}"; tint: AMBER }
            }

            if game.banner() != "" {
                Text(game.banner()) {
                    stack.align: Alignment2D::top
                    margin: EdgeInsets { top: 84dp }
                    font_size: 30sp
                    font_weight: heavy
                    color: MINT
                }
            }

            if game.on_title() {
                Card {
                    stack.align: Alignment2D::center
                    Text("MOONMINT") { font_size: 60sp; font_weight: heavy; color: MINT }
                    Text("Each night the moon sheds mints over Bramble Hollow.") {
                        font_size: 15sp
                        color: PALE
                    }
                    Text("Catch them before they sour into Grumbles.") { font_size: 15sp; color: PALE }
                    Column {
                        gap: 6dp
                        margin: EdgeInsets { top: 8dp, bottom: 8dp }
                        Control { keys: "A D  /  arrows"; does: "run" }
                        Control { keys: "Space  /  W  /  Up"; does: "jump, hold to jump higher" }
                        Control { keys: "land on a Grumble"; does: "pop it for a bonus" }
                        Control { keys: "Esc  /  P"; does: "pause" }
                    }
                    Prompt { text: "Press Space to begin" }
                }
            }

            if game.is_over() {
                Card {
                    stack.align: Alignment2D::center
                    Text("DAWN BREAKS") { font_size: 44sp; font_weight: heavy; color: AMBER }
                    Text(game.summary()) {
                        font_size: 15sp
                        color: PALE
                    }
                    Text("{game.score()}") { font_size: 56sp; font_weight: heavy; color: #ffffff }
                    if game.new_best() {
                        Text("A new best!") { font_size: 18sp; font_weight: bold; color: MINT }
                    } else {
                        Text("Best {game.best()}") { font_size: 15sp; color: #8d93b8 }
                    }
                    if game.ready_again() {
                        Prompt { text: "Press Space to play again" }
                    }
                }
            }

            if game.is_paused() {
                Card {
                    stack.align: Alignment2D::center
                    Text("PAUSED") { font_size: 40sp; font_weight: heavy; color: PALE }
                    Text("Press Esc to go on") { font_size: 15sp; color: #8d93b8 }
                }
            }
        }
    }
}
