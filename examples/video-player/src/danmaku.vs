// Bullet comments: the lines viewers wrote at a moment of the video, flying
// right to left across it as it reaches that moment. Each takes a lane
// along the top of the picture that its predecessor has cleared, and
// crosses in eight seconds; a moment with every lane taken lets the extra
// lines go, as a crowded screen does. A jump in the video (a seek, the next
// episode) starts over from where it lands, launching nothing it skipped.

import catalog::{Bullet}

// A bullet comment on its way across.
record Shot {
    id: I64
    text: String
    color: Color
    lane: I64
    // When in the video it set off.
    at: F64
    mine: Bool
}

// How long a line crosses the picture.
const CROSSING: F64 = 8.0

// One line crossing the picture: it mounts at the right edge, then moves
// one screen and its own length to the left.
component Flight {
    input text: String
    input color: Color
    input lane: I64
    input span: Dp
    input mine: Bool = false

    state launched = false

    // Set off once on screen, so the move plays from the right edge.
    effect launch {
        transaction { launched = true }
    }

    view {
        Absolute {
            width: fill
            height: fill
            Row {
                absolute.top: (6.0 + lane as F32 * 30.0) * 1dp
                absolute.start: span
                padding: EdgeInsets::axes(inline: 4dp, block: 0dp)
                corner_radius: 4dp
                border: if mine { Option::Some(Border { width: 1.5dp, color: #ffffffd0 }) } else { Option::None }
                translate: Offset { x: if launched { 0dp - span - 760dp } else { 0dp }, y: 0dp }
                transition.translate: Transition { duration: 8s, easing: Easing::linear, reduced: ReducedMotion::keep }
                Text(text) {
                    font_size: 20sp
                    font_weight: FontWeight::semibold
                    color: color
                    // An outline all round, so white lines read on a bright sky.
                    text_shadow: [
                        TextShadow { x: 1dp, y: 1dp, blur: 1dp, color: #000000d0 },
                        TextShadow { x: -1dp, y: -1dp, blur: 1dp, color: #000000d0 },
                        TextShadow { x: 1dp, y: -1dp, blur: 1dp, color: #000000d0 },
                        TextShadow { x: -1dp, y: 1dp, blur: 1dp, color: #000000d0 },
                    ]
                }
            }
        }
    }
}

// The bullet comments over a video playing at `position`.
export component Danmaku {
    input position: F64
    input bullets: List<Bullet>
    input shown: Bool = true

    state flying: List<Shot> = []
    // Where the video was at the last report.
    state last = -1.0
    state serial = 0
    // For each lane, when in the video it takes another line.
    state free: List<F64> = []

    computed span: Dp = match env.constraints.max_width {
        Option::Some(w) => w
        Option::None => 960dp
    }
    computed lanes: I64 = match env.constraints.max_height {
        Option::Some(h) => lanes_in(h)
        Option::None => 8
    }

    effect follow when (position) {
        transaction { advance(position) }
    }

    // Launches the lines due between the last report and `now`, and lets go
    // of those that crossed.
    action advance(now: F64) {
        if now < last - 0.5 || now > last + 2.5 {
            flying = []
            free = []
            last = now
            return
        }
        let mut kept: List<Shot> = []
        for shot in flying {
            if now - shot.at < CROSSING + 1.0 && shot.at <= now + 0.5 { kept.push(shot) }
        }
        let mut open: List<F64> = free
        while open.len() < lanes { open.push(0.0) }
        for b in bullets {
            if b.at > last && b.at <= now {
                let mut lane = lane_for(open, b.at, lanes)
                if lane < 0 && b.mine { lane = 0 }
                if lane >= 0 {
                    kept.push(Shot { id: serial, text: b.text, color: b.color, lane: lane, at: b.at, mine: b.mine })
                    serial += 1
                    open = with_at(open, lane, b.at + 0.6 + b.text.len() as F64 * 0.06)
                }
            }
        }
        flying = kept
        free = open
        last = now
    }

    view {
        Stack {
            width: fill
            height: fill
            clip: true
            visible: shown
            for shot in flying key shot.id {
                Flight { text: shot.text; color: shot.color; lane: shot.lane; span: span; mine: shot.mine }
            }
        }
    }
}

// The lanes a picture `height` tall gives the lines: its upper part, so
// the subjects below stay clear.
fn lanes_in(height: Dp) -> I64 {
    if height > 560dp { return 12 }
    if height > 420dp { return 9 }
    if height > 300dp { return 7 }
    if height > 200dp { return 5 }
    3
}

// The first of `lanes` lanes free at `at`, `-1` when none is.
fn lane_for(open: List<F64>, at: F64, lanes: I64) -> I64 {
    let mut i = 0
    for from in open {
        if i < lanes && from <= at { return i }
        i += 1
    }
    -1
}

// `list` with `value` at `index`.
fn with_at(list: List<F64>, index: I64, value: F64) -> List<F64> {
    let mut out: List<F64> = []
    let mut i = 0
    for v in list {
        out.push(if i == index { value } else { v })
        i += 1
    }
    out
}
