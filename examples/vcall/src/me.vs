// The user's own page: who they are, what they keep, and the settings —
// alerts, previews, how the app looks and what window it reads as.

import viso::i18n::{tr, MessageKey}
import viso::dialog::confirm
import kit::{ACCENT, Divider, Group, ListRow, PaneHeader, Pressable}

// A setting that is on or off, a switch at the row's end.
component SwitchRow {
    input icon: SvgAsset
    input tile: Color
    input title: String
    input detail: String = ""
    @bindable(changed)
    input checked: Bool
    event changed(value: Bool)

    view {
        Row {
            width: fill
            gap: 14dp
            padding: { start: 16dp, end: 14dp, top: 11dp, bottom: 11dp }
            align: center
            Stack {
                width: 30dp
                height: 30dp
                corner_radius: 8dp
                background: tile
                content_align: center
                Svg(icon) { width: 18dp; height: 18dp; tint: #ffffff }
            }
            Column {
                width: fill
                gap: 2dp
                Text(title) { font_size: 15sp }
                if detail != "" {
                    Text(detail) { width: fill; font_size: 12sp; color: theme.colors.muted; soft_wrap: true }
                }
            }
            Toggle {
                semantics.label: title
                checked: checked
                on changed({ value }) { emit changed(value) }
            }
        }
    }
}

fn class_key(size: SizeClass) -> MessageKey {
    match size {
        SizeClass::Compact => "me.compact"
        SizeClass::Medium => "me.medium"
        SizeClass::Expanded => "me.expanded"
    }
}

export component MePage {
    input me: String
    input vid: String
    @bindable(preview_changed)
    input preview: Bool = true
    event preview_changed(value: Bool)
    event moments()
    event soon(what: String)

    state alerts = true
    state sound = true
    state badge = true

    // Two-step verification: a six-digit PIN typed twice, the second time
    // matching the first, as a messenger asks for one.
    state two_step = false
    state setting_pin = false
    state pin = ""
    state first_pin = ""
    state pin_wrong = false

    // Logging out asks first, the way the platform asks.
    task ask(asked: ConfirmDialog) -> Bool { await confirm(asked) }

    // The app's look follows the system's: the theme a view reads tells
    // which scheme it is in.
    computed dark: Bool = theme.colors.background != #ffffff

    view {
        Scroll {
            width: fill
            height: fill
            background: theme.colors.surface
            Column {
                width: fill
                align: center
                Column {
                    width: fill
                    max_width: 640dp
                    gap: 14dp
                    padding: { start: 12dp, end: 12dp, bottom: 24dp }
                    PaneHeader { title: tr("me.title") }
                    Row {
                        styles: [Pressable]
                        width: fill
                        gap: 16dp
                        padding: { start: 18dp, end: 14dp, top: 18dp, bottom: 18dp }
                        corner_radius: 12dp
                        background: theme.colors.background
                        align: center
                        focusable: true
                        cursor: pointer
                        semantics.role: button
                        semantics.label: tr("me.profile")
                        on click { emit soon(tr("me.profile")) }
                        Avatar { name: me; width: 64dp; height: 64dp; corner_radius: 10dp; tint: ACCENT }
                        Column {
                            width: fill
                            gap: 6dp
                            Text(me) { font_size: 21sp; font_weight: semibold }
                            Text(tr("contacts.vid", vid: vid)) { font_size: 13sp; color: theme.colors.muted }
                            Row {
                                padding: { start: 9dp, end: 9dp, top: 3dp, bottom: 3dp }
                                corner_radius: 11dp
                                border: { width: 1dp, color: theme.colors.outline }
                                Text(tr("me.status")) { font_size: 12sp; color: theme.colors.muted }
                            }
                        }
                        Svg(asset("icons/qr.svg")) { width: 18dp; height: 18dp; tint: theme.colors.muted }
                        Svg(asset("icons/chevron.svg")) { width: 16dp; height: 16dp; tint: theme.colors.muted }
                    }
                    Group {
                        ListRow {
                            icon: asset("icons/star.svg")
                            tile: #f2b33d
                            title: tr("extra.favorite")
                            on pressed { emit soon(tr("extra.favorite")) }
                        }
                        Divider { inset: 60dp }
                        ListRow {
                            icon: asset("icons/moments.svg")
                            tile: #3b82d6
                            title: tr("me.moments")
                            on pressed { emit moments() }
                        }
                        Divider { inset: 60dp }
                        ListRow {
                            icon: asset("icons/sticker.svg")
                            tile: #e8574a
                            title: tr("me.stickers")
                            on pressed { emit soon(tr("me.stickers")) }
                        }
                    }
                    Group {
                        title: tr("me.alerts_title")
                        SwitchRow {
                            icon: asset("icons/bell.svg")
                            tile: #e8574a
                            title: tr("me.alerts")
                            detail: tr("me.alerts_detail")
                            bind checked <=> alerts
                        }
                        Divider { inset: 60dp }
                        SwitchRow {
                            icon: asset("icons/speaker.svg")
                            tile: #8a5cd6
                            title: tr("me.sound")
                            bind checked <=> sound
                        }
                        Divider { inset: 60dp }
                        SwitchRow {
                            icon: asset("icons/chats.svg")
                            tile: ACCENT
                            title: tr("me.preview")
                            detail: tr("me.preview_detail")
                            checked: preview
                            on changed({ value }) { emit preview_changed(value) }
                        }
                    }
                    Group {
                        title: tr("me.general")
                        ListRow {
                            icon: asset("icons/moon.svg")
                            tile: #4a5468
                            title: tr("me.appearance")
                            value: if dark { tr("me.dark") } else { tr("me.light") }
                            chevron: false
                        }
                        Text(tr("me.appearance_detail")) {
                            width: fill
                            font_size: 12sp
                            color: theme.colors.muted
                            soft_wrap: true
                            margin: { start: 60dp, end: 16dp, bottom: 10dp }
                        }
                        Divider { inset: 60dp }
                        ListRow {
                            icon: asset("icons/globe.svg")
                            tile: #3b82d6
                            title: tr("me.language")
                            value: tr("me.language_value")
                            chevron: false
                        }
                        Divider { inset: 60dp }
                        ListRow {
                            icon: asset("icons/apps.svg")
                            tile: #f39c3d
                            title: tr("me.window")
                            value: tr(class_key(env.size_class))
                            chevron: false
                        }
                    }
                    Group {
                        title: tr("me.account")
                        ListRow {
                            icon: asset("icons/lock.svg")
                            tile: #2fa36b
                            title: tr("me.two_step")
                            value: if two_step { tr("me.two_step_on") } else { tr("me.two_step_off") }
                            on pressed {
                                pin = ""
                                first_pin = ""
                                pin_wrong = false
                                setting_pin = true
                            }
                        }
                    }
                    Group {
                        ListRow {
                            icon: asset("icons/settings.svg")
                            tile: #69707e
                            title: tr("me.about")
                            value: tr("me.version", version: "0.1")
                            chevron: false
                        }
                    }
                    Group {
                        Row {
                            styles: [Pressable]
                            width: fill
                            padding: { top: 14dp, bottom: 14dp }
                            justify: center
                            focusable: true
                            cursor: pointer
                            semantics.role: button
                            semantics.label: tr("me.log_out")
                            on click {
                                let asked = ConfirmDialog {
                                    title: tr("me.log_out_title")
                                    message: tr("me.log_out_detail")
                                    action: tr("me.log_out")
                                    destructive: true
                                }
                                let what = tr("me.log_out")
                                start ask(asked) { success(yes) { if yes { emit soon(what) } } }
                            }
                            Text(tr("me.log_out")) { font_size: 15sp; color: theme.colors.error }
                        }
                    }
                }
                Sheet {
                    bind open <=> setting_pin
                    Column {
                        width: fill
                        gap: 12dp
                        align: center
                        padding: { start: 24dp, end: 24dp, top: 22dp, bottom: 34dp }
                        corner_radius: 20dp
                        background: theme.colors.surface
                        semantics.role: dialog
                        semantics.label: tr("me.two_step")
                        Text(if first_pin == "" { tr("me.pin_title") } else { tr("me.pin_again") }) {
                            font_size: 18sp
                            font_weight: semibold
                        }
                        Text(if pin_wrong { tr("me.pin_mismatch") } else { tr("me.pin_detail") }) {
                            font_size: 13sp
                            color: if pin_wrong { theme.colors.error } else { theme.colors.muted }
                            soft_wrap: true
                            align: center
                            margin: { bottom: 8dp }
                        }
                        // A PIN the user makes up: no code to fill it with.
                        CodeField {
                            label: tr("me.pin")
                            secure: true
                            autofill: None
                            invalid: pin_wrong
                            bind value <=> pin
                            on changed(e) { pin_wrong = false }
                            on submitted {
                                if first_pin == "" {
                                    first_pin = pin
                                    pin = ""
                                } else if pin == first_pin {
                                    two_step = true
                                    setting_pin = false
                                } else {
                                    pin_wrong = true
                                    pin = ""
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
