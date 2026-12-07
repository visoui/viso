// A call coming in: who, voice or video, and the buttons that decline and
// answer it. The system rings it too, on the lock screen as well; an
// answer there comes here as an answer here does.

import call::{Status, answer, decline}
import kit::{GREEN, RED, NIGHT, RoundButton}

export component Ringing {
    input s: Status

    view {
        Column {
            width: fill
            height: fill
            gap: 14dp
            padding: {
                top: env.safe_area.top + 72dp,
                bottom: env.safe_area.bottom + 48dp,
                start: 24dp,
                end: 24dp
            }
            align: center
            background: NIGHT
            Text(if s.video { "Incoming video call" } else { "Incoming call" }) {
                font_size: 15sp
                color: #ffffffb3
                semantics.live: assertive
            }
            Avatar {
                name: s.peer
                width: 120dp
                height: 120dp
                margin: { top: 12dp }
                font_size: 44sp
                tint: GREEN
            }
            Text(s.peer) {
                font_size: 30sp
                font_weight: semibold
                color: #ffffff
                max_lines: 1
                overflow: ellipsis
                semantics.role: heading
                semantics.heading_level: 1
            }
            Column { height: fill }
            Row {
                gap: 72dp
                align: center
                RoundButton {
                    icon: asset("icons/hang_up.svg")
                    label: "Decline"
                    caption: "Decline"
                    tint: Some(RED)
                    size: 72dp
                    on pressed { decline() }
                }
                RoundButton {
                    icon: if s.video { asset("icons/video.svg") } else { asset("icons/phone.svg") }
                    label: "Answer"
                    caption: "Answer"
                    tint: Some(GREEN)
                    size: 72dp
                    on pressed { answer() }
                }
            }
        }
    }
}
