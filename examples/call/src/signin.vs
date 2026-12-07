// Signing in: a name the others see, and the signaling server to sign in
// on. On a wide window a panel saying what the app is stands beside the
// form; on a phone it sits above it.

import call::{sign_in, name_problem}
import kit::{GREEN, NIGHT, Field}

export component SignIn {
    input server: String
    input name: String = ""
    // Whether the sign-in is under way.
    input busy: Bool = false
    input wide: Bool = false

    state who: String = name
    state at: String = server
    state tried = false

    computed problem: String = name_problem(who)

    action go() {
        tried = true
        if problem == "" && !busy { sign_in(who, at) }
    }

    view {
        Flex {
            axis: if wide { row } else { column }
            width: fill
            height: fill
            background: theme.colors.background

            // What the app is.
            Column {
                width: if wide { fixed(420dp) } else { fill }
                height: if wide { fill } else { fit }
                gap: 12dp
                padding: if wide { all(48dp) } else {
                    { top: env.safe_area.top + 40dp, bottom: 28dp, start: 28dp, end: 28dp }
                }
                justify: if wide { center } else { start }
                background: NIGHT
                Stack {
                    width: 64dp
                    height: 64dp
                    corner_radius: 20dp
                    content_align: center
                    background: GREEN
                    Svg(asset("icons/phone.svg")) { width: 34dp; height: 34dp; tint: #ffffff }
                }
                Text("Call") {
                    font_size: 34sp
                    font_weight: bold
                    color: #ffffff
                    semantics.role: heading
                    semantics.heading_level: 1
                }
                Text("Voice and video calls, one to one, straight between the two of you. The server only introduces you.") {
                    width: fill
                    font_size: 15sp
                    line_height: 1.4em
                    soft_wrap: true
                    color: #ffffffb3
                }
            }

            // The form.
            Stack {
                width: fill
                height: fill
                content_align: if wide { center } else { top }
                Column {
                    width: fill
                    max_width: 400dp
                    gap: 14dp
                    padding: all(28dp)
                    Text("Sign in") {
                        font_size: 22sp
                        font_weight: semibold
                        semantics.role: heading
                        semantics.heading_level: 2
                    }
                    Column {
                        width: fill
                        gap: 6dp
                        Text("Your name") { font_size: 13sp; color: theme.colors.muted }
                        TextInput {
                            styles: [Field]
                            width: fill
                            placeholder: "Ada"
                            max_length: 24
                            semantics.label: "Your name"
                            bind value <=> who
                            on submitted { go() }
                        }
                        if tried && problem != "" {
                            Text(problem) { font_size: 12sp; color: theme.colors.error }
                        }
                    }
                    Column {
                        width: fill
                        gap: 6dp
                        Text("Server") { font_size: 13sp; color: theme.colors.muted }
                        TextInput {
                            styles: [Field]
                            width: fill
                            placeholder: "ws://127.0.0.1:8790"
                            input: url
                            semantics.label: "Server"
                            bind value <=> at
                            on submitted { go() }
                        }
                    }
                    Button(if busy { "Signing in…" } else { "Sign in" }) {
                        width: fill
                        background: GREEN
                        color: #ffffff
                        corner_radius: 10dp
                        padding: axes(inline: 16dp, block: 12dp)
                        enabled: !busy && at.trim() != ""
                        on click { go() }
                    }
                    Text("Run the server in examples/call/server, then sign in here and on a second device with another name.") {
                        width: fill
                        font_size: 12sp
                        color: theme.colors.muted
                        soft_wrap: true
                    }
                }
            }
        }
    }
}
