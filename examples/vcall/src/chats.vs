// The conversations: a searchable list, pinned ones first, each row with
// its avatar, latest message, when it came and how many are unread. A
// secondary click or a long press on a row opens its menu: pin, mute, mark
// as read or delete it.

import viso::i18n::tr
import model::{Chat, ChatAct, Message, MessageKind, Person, When, ME, last_of, person_name, matches, when_of, time_of, date_of, day_of, weekday_key}
import kit::{ACCENT, ALERT, PICKED, Pressable, IconButton, PaneHeader}

// When `stamp` was, as the list reads it.
export component Stamp {
    input stamp: I64
    input size: Dp = 12dp

    view {
        Text(match when_of(stamp) {
            When::today => tr("time.clock", at: time_of(stamp))
            When::yesterday => tr("time.yesterday")
            When::weekday => tr(weekday_key(day_of(stamp)))
            When::date => tr("time.date", on: date_of(day_of(stamp)))
        }) {
            font_size: 12sp
            color: theme.colors.muted
        }
    }
}

// A group's picture: its first members' avatars, two by two.
export component GroupAvatar {
    input members: List<I64>
    input people: List<Person>
    input size: Dp = 46dp

    view {
        Grid {
            width: size
            height: size
            padding: 3dp
            columns: [fr(1.0), fr(1.0)]
            rows: [fr(1.0), fr(1.0)]
            column_gap: 2dp
            row_gap: 2dp
            corner_radius: 8dp
            background: theme.colors.outline
            for (i, id) in members.enumerate() key i {
                if i < 4 {
                    Avatar {
                        name: person_name(people, id)
                        width: fill
                        height: fill
                        corner_radius: 3dp
                        font_size: 9sp
                    }
                }
            }
        }
    }
}

// The picture of a conversation: the person's avatar, or the group's.
export component ChatAvatar {
    input chat: Chat
    input people: List<Person>
    input size: Dp = 46dp

    view {
        if chat.members.is_empty() {
            Avatar {
                name: chat.title
                width: size
                height: size
                corner_radius: 8dp
                tint: if chat.peer == 90 { Some(ACCENT) } else { None }
            }
        } else {
            GroupAvatar { members: chat.members; people: people; size: size }
        }
    }
}

// What the list shows of a conversation's latest message: what it says,
// or what it is, who said it in a group, and how many wait unread in a
// muted one.
export component Preview {
    input chat: Chat
    input last: Option<Message>
    input people: List<Person>
    input hidden: Bool = false

    computed what: String = match last {
        Some(m) => match m.kind {
            MessageKind::picture => tr("preview.picture")
            MessageKind::voice => tr("preview.voice", seconds: m.seconds)
            _ => m.text
        }
        None => ""
    }
    computed from: String = match last {
        Some(m) => if !chat.members.is_empty() && m.author != ME {
            tr("preview.from", name: person_name(people, m.author), text: what)
        } else {
            what
        }
        None => ""
    }
    computed line: String = if hidden {
        tr("preview.hidden")
    } else if chat.muted && chat.unread > 0 {
        tr("preview.muted", count: chat.unread, text: from)
    } else {
        from
    }

    view {
        Text(line) {
            width: fill
            font_size: 13sp
            color: theme.colors.muted
            max_lines: 1
            overflow: ellipsis
        }
    }
}

// One conversation as a row of the list.
component ChatRow {
    input chat: Chat
    input last: Option<Message>
    input people: List<Person>
    input selected: Bool
    input hidden: Bool
    event opened(id: I64)
    event acted(id: I64, act: ChatAct)

    view {
        ContextMenu {
            width: fill
            Column {
                width: fill
                background: if selected { PICKED } else if chat.pinned { theme.colors.surface } else { #00000000 }
                Row {
                    styles: [Pressable]
                    width: fill
                    gap: 12dp
                    padding: { start: 14dp, end: 14dp, top: 11dp, bottom: 11dp }
                    align: center
                    focusable: true
                    cursor: pointer
                    semantics.role: button
                    semantics.label: chat.title
                    on click { emit opened(chat.id) }
                    Stack {
                        ChatAvatar { chat: chat; people: people }
                        if chat.unread > 0 {
                            Badge {
                                count: if chat.muted { None } else { Some(chat.unread as I32) }
                                tint: ALERT
                                stack.align: top_end
                                margin: { top: -5dp, end: -6dp }
                            }
                        }
                    }
                    Column {
                        width: fill
                        gap: 5dp
                        Row {
                            width: fill
                            gap: 6dp
                            align: center
                            Text(chat.title) {
                                width: fill
                                font_size: 13sp
                                font_weight: regular
                                max_lines: 1
                                overflow: ellipsis
                            }
                            match last {
                                Some(m) => { Stamp { stamp: m.stamp } }
                                None => {}
                            }
                        }
                        Row {
                            width: fill
                            gap: 6dp
                            align: center
                            Preview { chat: chat; last: last; people: people; hidden: hidden }
                            if chat.muted {
                                Svg(asset("icons/bell_off.svg")) {
                                    width: 14dp
                                    height: 14dp
                                    tint: theme.colors.muted
                                }
                            }
                        }
                    }
                }
            }
            MenuItem(if chat.pinned { tr("chats.unpin") } else { tr("chats.pin") }) {
                on triggered { emit acted(chat.id, ChatAct::pin) }
            }
            MenuItem(if chat.muted { tr("chats.unmute") } else { tr("chats.mute") }) {
                on triggered { emit acted(chat.id, ChatAct::mute) }
            }
            MenuItem(tr("chats.mark_read")) {
                enabled: chat.unread > 0
                on triggered { emit acted(chat.id, ChatAct::read) }
            }
            Separator {}
            MenuItem(tr("chats.delete")) { on triggered { emit acted(chat.id, ChatAct::remove) } }
        }
    }
}

// The list of conversations and the search over it.
export component ChatList {
    input chats: List<Chat>
    input messages: List<Message>
    input people: List<Person>
    input selected: I64 = 0
    input hidden: Bool = false
    input header: Bool = true
    @bindable(query_changed)
    input query: String = ""
    event query_changed(value: String)
    event opened(id: I64)
    event acted(id: I64, act: ChatAct)
    event writing()

    computed shown: List<Chat> = filtered(chats, query, people, messages)

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.background
            if header {
                PaneHeader {
                    title: tr("chats.title")
                    tools {
                        IconButton {
                            icon: asset("icons/plus_circle.svg")
                            label: tr("chats.new")
                            on pressed { emit writing() }
                        }
                    }
                }
            }
            Row {
                width: fill
                gap: 8dp
                padding: { start: 12dp, end: 12dp, top: if header { 0dp } else { 14dp }, bottom: 8dp }
                align: center
                SearchField {
                    width: fill
                    placeholder: tr("chats.search")
                    label: tr("chats.search")
                    value: query
                    on changed({ value }) { emit query_changed(value) }
                }
                if !header {
                    IconButton {
                        icon: asset("icons/plus.svg")
                        label: tr("chats.new")
                        on pressed { emit writing() }
                    }
                }
            }
            if shown.is_empty() {
                Column {
                    width: fill
                    padding: 32dp
                    gap: 6dp
                    align: center
                    Text(tr("chats.none")) { color: theme.colors.muted }
                    Text(tr("chats.none_detail", query: query.trim())) {
                        font_size: 12sp
                        color: theme.colors.muted
                    }
                }
            } else {
                VirtualList {
                    width: fill
                    height: fill
                    estimated_extent: 70dp
                    semantics.label: tr("chats.title")
                    for chat in shown key chat.id {
                        ChatRow {
                            chat: chat
                            last: last_of(messages, chat.id)
                            people: people
                            selected: chat.id == selected
                            hidden: hidden
                            on opened({ id }) { emit opened(id) }
                            on acted({ id, act }) { emit acted(id, act) }
                        }
                    }
                }
            }
        }
    }
}

fn filtered(chats: List<Chat>, query: String, people: List<Person>, messages: List<Message>) -> List<Chat> {
    let mut out: List<Chat> = []
    for chat in chats {
        if matches(chat, query, people, messages) { out.push(chat) }
    }
    out
}
