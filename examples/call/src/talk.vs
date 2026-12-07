// The call: the other side's pictures across the whole screen (their
// avatar on a voice call, or while no pictures come), this side's camera
// in a corner, who and how long at the top with how the path fares, and
// the controls along the bottom: mute, camera, speaker, hang up.

import call::{Status, Phase, clock, hang_up, set_muted, set_camera, set_speaker}
import kit::{GREEN, RED, NIGHT, RoundButton, QualityBars, quality_name}

fn state_text(s: Status) -> String {
    match s.phase {
        Phase::calling => "Calling…"
        Phase::ringing => "Ringing…"
        Phase::connecting => "Connecting…"
        Phase::live => clock(s.seconds)
        Phase::idle => ""
    }
}

export component Talk {
    input s: Status
    input wide: Bool = false

    computed pictures: Bool = s.video && s.remote_video
    computed preview: Bool = s.video && s.camera
    computed live: Bool = s.phase == Phase::live

    view {
        Stack {
            width: fill
            height: fill
            clip: true
            background: NIGHT

            // The other side.
            if pictures {
                Video {
                    width: fill
                    height: fill
                    url: "live:remote"
                    playing: true
                    fit: cover
                    semantics.label: "{s.peer}'s video"
                }
            } else {
                Column {
                    width: fill
                    height: fill
                    gap: 14dp
                    align: center
                    justify: center
                    Avatar {
                        name: s.peer
                        width: if wide { 140dp } else { 112dp }
                        height: if wide { 140dp } else { 112dp }
                        font_size: 44sp
                        tint: GREEN
                    }
                    if s.video && live {
                        Text("No video from {s.peer}") { font_size: 13sp; color: #ffffff99 }
                    }
                }
            }

            // Who, how long, and how the path fares.
            Column {
                stack.align: top
                width: fill
                gap: 4dp
                padding: { top: env.safe_area.top + 20dp, bottom: 28dp, start: 20dp, end: 20dp }
                align: center
                background: linear { angle: 180deg, colors: [#000000a0, #00000000] }
                Text(s.peer) {
                    font_size: 24sp
                    font_weight: semibold
                    color: #ffffff
                    max_lines: 1
                    overflow: ellipsis
                    semantics.role: heading
                    semantics.heading_level: 1
                }
                Row {
                    gap: 8dp
                    align: center
                    Text(state_text(s)) {
                        font_size: 15sp
                        color: #ffffffd0
                        semantics.label: if live { "Call time {state_text(s)}" } else {
                            state_text(s)
                        }
                    }
                    if live {
                        QualityBars { quality: s.quality }
                    }
                }
                if live && s.detail != "" {
                    Text(s.detail) {
                        font_size: 11sp
                        color: #ffffff80
                        max_lines: 1
                        overflow: ellipsis
                        semantics.label: "{quality_name(s.quality)}: {s.detail}"
                    }
                }
            }

            // This side's camera, in a corner: above the controls on a
            // wide window, below who and how long on a phone.
            if preview {
                Stack {
                    stack.align: if wide { bottom_end } else { top_end }
                    width: if wide { 240dp } else { 104dp }
                    height: if wide { 135dp } else { 156dp }
                    margin: if wide { { bottom: env.safe_area.bottom + 148dp, end: 20dp } } else {
                        { top: env.safe_area.top + 110dp, end: 16dp }
                    }
                    corner_radius: 14dp
                    clip: true
                    background: #1d2027
                    border: { width: 1dp, color: #ffffff30 }
                    if s.synthetic {
                        Column {
                            width: fill
                            height: fill
                            align: center
                            justify: center
                            Text("Test pattern") { font_size: 11sp; color: #ffffffb0 }
                        }
                    } else {
                        CameraView {
                            width: fill
                            height: fill
                            facing: front
                            semantics.label: "Your camera"
                        }
                    }
                }
            }

            // The controls.
            Row {
                stack.align: bottom
                width: fill
                gap: if wide { 28dp } else { 18dp }
                padding: { top: 32dp, bottom: env.safe_area.bottom + 28dp, start: 16dp, end: 16dp }
                align: start
                justify: center
                background: linear { angle: 0deg, colors: [#000000a0, #00000000] }
                RoundButton {
                    icon: if s.muted { asset("icons/mic_off.svg") } else { asset("icons/mic.svg") }
                    label: if s.muted { "Unmute" } else { "Mute" }
                    caption: if s.muted { "Unmute" } else { "Mute" }
                    lit: s.muted
                    on pressed { set_muted(!s.muted) }
                }
                if s.video {
                    RoundButton {
                        icon: if s.camera { asset("icons/video.svg") } else {
                            asset("icons/video_off.svg")
                        }
                        label: if s.camera { "Turn camera off" } else { "Turn camera on" }
                        caption: if s.camera { "Camera" } else { "Camera off" }
                        lit: !s.camera
                        on pressed { set_camera(!s.camera) }
                    }
                }
                RoundButton {
                    icon: asset("icons/speaker.svg")
                    label: if s.speaker { "Use the earpiece" } else { "Use the speaker" }
                    caption: "Speaker"
                    lit: s.speaker
                    enabled: s.routes
                    on pressed { set_speaker(!s.speaker) }
                }
                RoundButton {
                    icon: asset("icons/hang_up.svg")
                    label: if live { "Hang up" } else { "Cancel" }
                    caption: if live { "End" } else { "Cancel" }
                    tint: Some(RED)
                    on pressed { hang_up() }
                }
            }
        }
    }
}
