// Who is online: the user at the top with the server they are on, then
// everyone else signed in there, each with a voice and a video call
// button.

import call::{Status, Link, Phase, sign_out, dial}
import kit::{GREEN, AMBER, PersonRow}

fn link_text(s: Status) -> String {
    match s.link {
        Link::online => "Online · {s.server}"
        Link::offline => "Reconnecting to {s.server}…"
        Link::connecting => "Signing in to {s.server}…"
        Link::signed_out => "Signed out"
    }
}

export component People {
    input s: Status
    // Whether video calls can be made: the app was built with video.
    input video: Bool

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.surface

            // The user.
            Row {
                width: fill
                gap: 12dp
                padding: { top: env.safe_area.top + 16dp, bottom: 16dp, start: 16dp, end: 12dp }
                align: center
                border: { width: 1dp, color: theme.colors.outline }
                Avatar { name: s.me; width: 40dp; height: 40dp; tint: GREEN }
                Column {
                    width: fill
                    gap: 2dp
                    Text(s.me) {
                        font_size: 17sp
                        font_weight: semibold
                        max_lines: 1
                        overflow: ellipsis
                    }
                    Row {
                        gap: 6dp
                        align: center
                        Stack {
                            width: 8dp
                            height: 8dp
                            corner_radius: 4dp
                            background: if s.link == Link::online { GREEN } else { AMBER }
                        }
                        Text(link_text(s)) {
                            width: fill
                            font_size: 12sp
                            color: theme.colors.muted
                            max_lines: 1
                            overflow: ellipsis
                        }
                    }
                }
                Stack {
                    width: 40dp
                    height: 40dp
                    corner_radius: 20dp
                    content_align: center
                    focusable: true
                    cursor: pointer
                    semantics.role: button
                    semantics.label: "Sign out"
                    on click { sign_out() }
                    Svg(asset("icons/sign_out.svg")) {
                        width: 20dp
                        height: 20dp
                        tint: theme.colors.muted
                    }
                }
            }

            Row {
                width: fill
                padding: { top: 16dp, bottom: 6dp, start: 16dp, end: 16dp }
                Text("Online now") {
                    font_size: 13sp
                    font_weight: semibold
                    color: theme.colors.muted
                    semantics.role: heading
                    semantics.heading_level: 2
                }
            }

            if s.people.is_empty() {
                Column {
                    width: fill
                    gap: 6dp
                    padding: axes(inline: 16dp, block: 12dp)
                    Text("No one else is here yet") { font_size: 15sp; font_weight: medium }
                    Text("Sign in with another name on a second device or window, and they show up here.") {
                        width: fill
                        font_size: 13sp
                        color: theme.colors.muted
                        soft_wrap: true
                    }
                }
            } else {
                Scroll {
                    width: fill
                    height: fill
                    Column {
                        width: fill
                        gap: 2dp
                        padding: axes(inline: 6dp, block: 4dp)
                        for name in s.people key name {
                            PersonRow {
                                name: name
                                video: video
                                busy: s.phase != Phase::idle || s.link != Link::online
                                on voice { dial(name, false) }
                                on film { dial(name, true) }
                            }
                        }
                    }
                }
            }
        }
    }
}
