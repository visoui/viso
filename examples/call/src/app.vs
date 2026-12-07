// The app: signed out, the sign-in; signed in, who is online, and the call
// coming in or under way. On a phone each fills the screen in turn; on a
// wide window the people stay in a column beside the call.
//
// What the client hears — a call ringing, the other side answering, the
// people online changing — comes as its next status: the task `follow`
// waits for it, and its success takes it and waits again.

import viso::time
import call::{Status, Link, Phase, status, next, sign_in}
import signin::{SignIn}
import people::{People}
import ringing::{Ringing}
import talk::{Talk}
import kit::{GREEN, NIGHT, Notice}

export component CallApp {
    // The server signed in to unless the user says another.
    input server: String
    // A name to sign in with at once; none, the user gives one.
    input name: String = ""
    // Whether the app was built with video calls.
    input video: Bool = true

    state s: Status = status()
    state showing = false

    computed wide: Bool = env.size_class == Expanded
    computed signed_in: Bool = s.link == Link::online || s.link == Link::offline

    // The next status, once there is one past `seen`.
    task follow(seen: I64) -> Status {
        await next(seen)
    }

    action watch() {
        start follow(s.version) as following {
            policy = [TaskPolicy::keep_latest]
            success (now) {
                s = now
                watch()
            }
        }
    }

    // A notice shows for a few seconds.
    task linger() -> I64 {
        await time::sleep(3500ms)
        0
    }

    action notify() {
        showing = true
        start linger() as lingering {
            policy = [TaskPolicy::keep_latest]
            success (_v) { showing = false }
        }
    }

    effect begin {
        transaction {
            watch()
            if untracked(name).trim() != "" && untracked(s).link == Link::signed_out {
                sign_in(untracked(name), untracked(server))
            }
        }
    }

    effect told when (s.notices) run EffectRun::change {
        transaction { notify() }
    }

    view {
        Stack {
            width: fill
            height: fill
            background: theme.colors.background

            if !signed_in {
                SignIn {
                    server: server
                    name: name
                    busy: s.link == Link::connecting
                    wide: wide
                }
            } else if wide {
                Row {
                    width: fill
                    height: fill
                    Column {
                        width: fixed(340dp)
                        height: fill
                        border: { width: 1dp, color: theme.colors.outline }
                        People { s: s; video: video }
                    }
                    Stack {
                        width: fill
                        height: fill
                        Stage { s: s; wide: true }
                    }
                }
            } else {
                match s.phase {
                    Phase::idle => { People { s: s; video: video } }
                    _ => { Stage { s: s; wide: false } }
                }
            }

            Notice { text: s.notice; open: showing }
        }
    }
}

// Where the call shows: ringing, or under way; with none, a word on how
// to start one.
component Stage {
    input s: Status
    input wide: Bool

    view {
        Stack {
            width: fill
            height: fill
            match s.phase {
                Phase::idle => {
                    Column {
                        width: fill
                        height: fill
                        gap: 10dp
                        align: center
                        justify: center
                        background: NIGHT
                        Stack {
                            width: 72dp
                            height: 72dp
                            corner_radius: 24dp
                            content_align: center
                            background: #2fbf7126
                            Svg(asset("icons/phone.svg")) { width: 34dp; height: 34dp; tint: GREEN }
                        }
                        Text("Call someone") {
                            font_size: 20sp
                            font_weight: semibold
                            color: #ffffff
                        }
                        Text("Pick a person on the left: the phone calls them, the camera makes it a video call.") {
                            max_width: 320dp
                            font_size: 14sp
                            color: #ffffff99
                            soft_wrap: true
                            align: center
                        }
                    }
                }
                Phase::ringing => { Ringing { s: s } }
                _ => { Talk { s: s; wide: wide } }
            }
        }
    }
}
