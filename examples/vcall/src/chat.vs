// One conversation open: its title bar, the messages as bubbles under a
// line for each day, and the composer that writes the next one, with its
// emoji and its tray of more.

import viso::i18n::{tr, MessageKey}
import model::{Chat, Message, MessageKind, Person, Line, When, ME, lines, person_name, when_of, time_of, date_of, day_of, weekday_key}
import data::{emoji}
import chats::{ChatAvatar}
import kit::{ACCENT, MINE, HOVER, IconButton, TitleBar, Tappable, Well}

@derive(Eq)
enum Tray {
    closed
    emoji
    more
}

// The line over the first message of a day: the time, and the day when it
// is not today.
component DateLine {
    input stamp: I64

    view {
        Row {
            width: fill
            justify: Justify::center
            padding: EdgeInsets { top: 14dp, bottom: 6dp }
            Text(match when_of(stamp) {
                When::today => tr("time.clock", at: time_of(stamp))
                When::yesterday => tr("time.yesterday_at", at: time_of(stamp))
                When::weekday => tr("time.weekday_at", day: tr(weekday_key(day_of(stamp))), at: time_of(stamp))
                When::date => tr("time.date_at", on: date_of(day_of(stamp)), at: time_of(stamp))
            }) {
                font_size: 12sp
                color: theme.colors.muted
            }
        }
    }
}

// What a bubble holds: text, a picture, or a voice note.
component Bubble {
    input message: Message
    input mine: Bool

    view {
        match message.kind {
            MessageKind::picture => {
                Stack {
                    width: 220dp
                    height: 165dp
                    corner_radius: 10dp
                    clip: true
                    background: theme.colors.outline
                    semantics.role: Role::image
                    semantics.label: tr("preview.picture")
                    match message.picture {
                        Option::Some(art) => {
                            Svg(art) { width: fill; height: fill; fit: ImageFit::cover }
                        }
                        Option::None => {}
                    }
                }
            }
            MessageKind::voice => {
                Row {
                    width: 70dp + (message.seconds as F32) * 6dp
                    max_width: 100%
                    gap: 6dp
                    padding: EdgeInsets { start: 12dp, end: 12dp, top: 10dp, bottom: 10dp }
                    align: Align::center
                    justify: if mine { Justify::end } else { Justify::start }
                    corner_radius: 10dp
                    background: if mine { MINE } else { theme.colors.background }
                    semantics.label: tr("preview.voice", seconds: message.seconds)
                    Svg(asset("icons/wave.svg")) {
                        width: 18dp
                        height: 18dp
                        tint: Option::Some(if mine { #ffffff } else { theme.colors.foreground })
                    }
                    Text("{message.seconds}″") {
                        color: if mine { #ffffff } else { theme.colors.foreground }
                    }
                }
            }
            _ => {
                Column {
                    padding: EdgeInsets { start: 12dp, end: 12dp, top: 9dp, bottom: 9dp }
                    corner_radius: 10dp
                    background: if mine { MINE } else { theme.colors.background }
                    shadow: if mine { [] } else { [Shadow { y: 1dp, blur: 2dp, color: #0000000f }] }
                    Text(message.text) {
                        soft_wrap: true
                        selectable: true
                        font_size: 15sp
                        line_height: Option::Some(1.35em)
                        color: if mine { #ffffff } else { theme.colors.foreground }
                    }
                }
            }
        }
    }
}

// One message of the list, with its date line, avatar and name.
component MessageRow {
    input line: Line
    input people: List<Person>
    input me: String

    computed mine: Bool = line.message.author == ME

    view {
        Column {
            width: fill
            padding: EdgeInsets { start: 16dp, end: 16dp, top: 6dp, bottom: 6dp }
            if line.dated {
                DateLine { stamp: line.message.stamp }
            }
            if line.message.kind == MessageKind::notice {
                Row {
                    width: fill
                    justify: Justify::center
                    padding: EdgeInsets { top: 4dp, bottom: 4dp }
                    Text(line.message.text) {
                        font_size: 12sp
                        color: theme.colors.muted
                        soft_wrap: true
                        align: TextAlign::center
                        max_width: 80%
                    }
                }
            } else {
                Row {
                    width: fill
                    gap: 10dp
                    align: Align::start
                    justify: if mine { Justify::end } else { Justify::start }
                    if !mine {
                        Avatar {
                            name: person_name(people, line.message.author)
                            width: 40dp
                            height: 40dp
                            corner_radius: 6dp
                            tint: if line.message.author == 90 { Option::Some(ACCENT) } else { Option::None }
                        }
                    }
                    Column {
                        max_width: 70%
                        gap: 4dp
                        align: if mine { Align::end } else { Align::start }
                        if line.named {
                            Text(person_name(people, line.message.author)) {
                                font_size: 12sp
                                color: theme.colors.muted
                            }
                        }
                        Bubble { message: line.message; mine: mine }
                    }
                    if mine {
                        Avatar { name: me; width: 40dp; height: 40dp; corner_radius: 6dp; tint: Option::Some(ACCENT) }
                    }
                }
            }
        }
    }
}

// The emoji to pick from, a tap adding one to the message.
component EmojiTray {
    event picked(text: String)

    view {
        Grid {
            width: fill
            height: 196dp
            padding: EdgeInsets { start: 12dp, end: 12dp, top: 8dp, bottom: 8dp }
            adaptive_columns: Option::Some(AdaptiveColumns { min: 46dp })
            auto_rows: Track::fixed(46dp)
            for e in emoji() key e {
                Stack {
                    styles: [Tappable]
                    width: fill
                    height: fill
                    corner_radius: 8dp
                    content_align: Alignment2D::center
                    focusable: true
                    cursor: Cursor::pointer
                    semantics.role: Role::button
                    semantics.label: e
                    on click { emit picked(e) }
                    Text(e) { font_size: 26sp }
                }
            }
        }
    }
}

@derive(Eq, StableKey)
enum Extra {
    album
    camera
    video_call
    voice_call
    location
    file
    card
    favorite
}

fn extras() -> List<Extra> {
    [Extra::album, Extra::camera, Extra::video_call, Extra::voice_call, Extra::location, Extra::file, Extra::card, Extra::favorite]
}

fn extra_icon(extra: Extra) -> SvgAsset {
    match extra {
        Extra::album => asset("icons/album.svg")
        Extra::camera => asset("icons/camera.svg")
        Extra::video_call => asset("icons/video.svg")
        Extra::voice_call => asset("icons/phone.svg")
        Extra::location => asset("icons/location.svg")
        Extra::file => asset("icons/file.svg")
        Extra::card => asset("icons/card.svg")
        Extra::favorite => asset("icons/star.svg")
    }
}

fn extra_key(extra: Extra) -> MessageKey {
    match extra {
        Extra::album => "extra.album"
        Extra::camera => "extra.camera"
        Extra::video_call => "extra.video_call"
        Extra::voice_call => "extra.voice_call"
        Extra::location => "extra.location"
        Extra::file => "extra.file"
        Extra::card => "extra.card"
        Extra::favorite => "extra.favorite"
    }
}

// The tray of more things to send.
component MoreTray {
    event chosen(extra: Extra)

    view {
        Grid {
            width: fill
            padding: EdgeInsets { start: 20dp, end: 20dp, top: 18dp, bottom: 18dp }
            columns: [Track::fr(1.0), Track::fr(1.0), Track::fr(1.0), Track::fr(1.0)]
            row_gap: 18dp
            for extra in extras() key extra {
                Column {
                    width: fill
                    gap: 6dp
                    align: Align::center
                    Stack {
                        styles: [Tappable]
                        width: 58dp
                        height: 58dp
                        corner_radius: 14dp
                        background: theme.colors.background
                        content_align: Alignment2D::center
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::button
                        semantics.label: tr(extra_key(extra))
                        on click { emit chosen(extra) }
                        Svg(extra_icon(extra)) { width: 26dp; height: 26dp; tint: Option::Some(theme.colors.foreground) }
                    }
                    Text(tr(extra_key(extra))) { font_size: 12sp; color: theme.colors.muted }
                }
            }
        }
    }
}

// The composer: a field for the message, emoji, and send once there is
// something to send, else the tray of more.
component Composer {
    input chat: I64
    event sent(text: String)
    event extra(extra: Extra)

    state draft = ""
    state tray: Tray = Tray::closed

    computed ready: Bool = draft.trim() != ""

    // A conversation opened anew starts with an empty field and no tray.
    effect fresh when (chat) {
        transaction {
            draft = ""
            tray = Tray::closed
        }
    }

    action send() {
        if !ready { return }
        emit sent(draft.trim())
        draft = ""
        field.focus()
    }

    view {
        Column {
            width: fill
            background: theme.colors.surface
            border: Border { width: 1dp, color: theme.colors.outline }
            Row {
                width: fill
                gap: 6dp
                padding: EdgeInsets { start: 8dp, end: 10dp, top: 8dp, bottom: 8dp }
                align: Align::center
                IconButton {
                    icon: asset("icons/mic.svg")
                    label: tr("chat.voice")
                    size: 24dp
                }
                node field: TextInput {
                    styles: [Well]
                    width: fill
                    placeholder: tr("chat.placeholder")
                    semantics.label: tr("chat.message")
                    bind value <=> draft
                    on submitted { send() }
                }
                IconButton {
                    icon: if tray == Tray::emoji { asset("icons/keyboard.svg") } else { asset("icons/smile.svg") }
                    label: tr("chat.emoji")
                    size: 24dp
                    on pressed { tray = if tray == Tray::emoji { Tray::closed } else { Tray::emoji } }
                }
                if ready {
                    Button(tr("chat.send")) {
                        background: ACCENT
                        color: #ffffff
                        corner_radius: 8dp
                        padding: EdgeInsets { start: 14dp, end: 14dp, top: 8dp, bottom: 8dp }
                        on click { send() }
                    }
                } else {
                    IconButton {
                        icon: asset("icons/plus_circle.svg")
                        label: tr("chat.more")
                        size: 24dp
                        on pressed { tray = if tray == Tray::more { Tray::closed } else { Tray::more } }
                    }
                }
            }
            match tray {
                Tray::emoji => {
                    EmojiTray { on picked({ text }) { draft = "{draft}{text}" } }
                }
                Tray::more => {
                    MoreTray {
                        on chosen({ extra }) {
                            tray = Tray::closed
                            emit extra(extra)
                        }
                    }
                }
                Tray::closed => {}
            }
        }
    }
}

// The conversation `chat`, open.
export component ChatPane {
    input chat: Chat
    input messages: List<Message>
    input people: List<Person>
    input me: String
    input typing: Bool = false
    input back: Bool = false
    event backed()
    event sent(text: String)
    event shared(picture: SvgAsset)
    event called(video: Bool)

    computed group: Bool = !chat.members.is_empty()
    computed rows: List<Line> = lines(messages, group)

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.surface
            TitleBar {
                title: if group { tr("chat.group_title", title: chat.title, count: chat.members.len() + 1) } else { chat.title }
                subtitle: if typing { tr("chat.typing") } else { "" }
                back: back
                back_label: tr("chat.back")
                on backed { emit backed() }
                tools {
                    if !group {
                        IconButton {
                            icon: asset("icons/phone.svg")
                            label: tr("extra.voice_call")
                            on pressed { emit called(false) }
                        }
                    }
                    IconButton {
                        icon: asset("icons/more.svg")
                        label: tr("chat.details")
                    }
                }
            }
            Column { width: fill; height: 1dp; background: theme.colors.outline }
            VirtualList {
                width: fill
                height: fill
                tail: true
                estimated_extent: 64dp
                semantics.label: tr("chat.messages")
                for row in rows key row.message.id {
                    MessageRow { line: row; people: people; me: me }
                }
            }
            Composer {
                chat: chat.id
                on sent({ text }) { emit sent(text) }
                on extra({ extra }) {
                    match extra {
                        Extra::album => { emit shared(asset("photos/lake.svg")) }
                        Extra::camera => { emit shared(asset("photos/sunrise.svg")) }
                        Extra::video_call => { emit called(true) }
                        Extra::voice_call => { emit called(false) }
                        Extra::location => { emit sent(tr("extra.location_text")) }
                        Extra::favorite => { emit shared(asset("photos/coffee.svg")) }
                        _ => { emit sent(tr("extra.sent", what: tr(extra_key(extra)))) }
                    }
                }
            }
        }
    }
}
