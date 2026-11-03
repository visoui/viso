// The address book: a few entries, then everyone filed under their
// initial with the letter heading each group as it scrolls, an index of
// letters to jump by, and a person opened to message or call.

import viso::i18n::{tr, MessageKey}
import model::{Person, Entry, ContactRow, Moment, contact_rows, used_letters, friends}
import kit::{ACCENT, Divider, IconButton, PaneHeader, TitleBar, Pressable, Group, ListRow}

fn entry_key(entry: Entry) -> MessageKey {
    match entry {
        Entry::new_friends => "contacts.new_friends"
        Entry::groups => "contacts.groups"
        Entry::tags => "contacts.tags"
        Entry::official => "contacts.official"
    }
}

fn entry_icon(entry: Entry) -> SvgAsset {
    match entry {
        Entry::new_friends => asset("icons/person_add.svg")
        Entry::groups => asset("icons/group.svg")
        Entry::tags => asset("icons/tag.svg")
        Entry::official => asset("icons/chats.svg")
    }
}

fn entry_tile(entry: Entry) -> Color {
    match entry {
        Entry::new_friends => #f39c3d
        Entry::groups => ACCENT
        Entry::tags => #3b82d6
        Entry::official => #4a6fd8
    }
}

// One row of the list: an entry, a letter, or a person.
component ContactItem {
    input row: ContactRow
    input selected: I64
    event opened(id: I64)

    view {
        match row.person {
            Option::Some(person) => {
                Column {
                    width: fill
                    background: if person.id == selected { PICKED_ROW } else { #00000000 }
                    Row {
                        styles: [Pressable]
                        width: fill
                        gap: 12dp
                        padding: EdgeInsets { start: 16dp, end: 16dp, top: 9dp, bottom: 9dp }
                        align: Align::center
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::button
                        semantics.label: person.name
                        on click { emit opened(person.id) }
                        Avatar { name: person.name; width: 38dp; height: 38dp; corner_radius: 7dp }
                        Text(person.name) { width: fill; font_size: 15sp }
                    }
                }
            }
            Option::None => {
                if row.header {
                    Row {
                        width: fill
                        padding: EdgeInsets { start: 16dp, top: 5dp, bottom: 5dp }
                        background: theme.colors.surface
                        Text(row.letter) {
                            font_size: 12sp
                            font_weight: FontWeight::semibold
                            color: theme.colors.muted
                        }
                    }
                } else {
                    match row.entry {
                        Option::Some(entry) => {
                            Row {
                                styles: [Pressable]
                                width: fill
                                gap: 12dp
                                padding: EdgeInsets { start: 16dp, end: 16dp, top: 9dp, bottom: 9dp }
                                align: Align::center
                                focusable: true
                                cursor: Cursor::pointer
                                semantics.role: Role::button
                                semantics.label: tr(entry_key(entry))
                                on click {}
                                Stack {
                                    width: 38dp
                                    height: 38dp
                                    corner_radius: 7dp
                                    background: entry_tile(entry)
                                    content_align: Alignment2D::center
                                    Svg(entry_icon(entry)) { width: 22dp; height: 22dp; tint: Option::Some(#ffffff) }
                                }
                                Text(tr(entry_key(entry))) { width: fill; font_size: 15sp }
                            }
                        }
                        Option::None => {}
                    }
                }
            }
        }
    }
}

const PICKED_ROW: Color = #1fae6426

// The list of contacts, with its index of letters.
export component ContactList {
    input people: List<Person>
    input selected: I64 = 0
    input header: Bool = true
    event opened(id: I64)

    computed rows: List<ContactRow> = contact_rows(people)
    computed index: List<String> = used_letters(people)

    action jump(letter: String) {
        list.scroll_to_key("h{letter}")
    }

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.background
            if header {
                PaneHeader {
                    title: tr("contacts.title")
                    tools {
                        IconButton { icon: asset("icons/person_add.svg"); label: tr("contacts.add") }
                    }
                }
            } else {
                Row { width: fill; height: 14dp }
            }
            Stack {
                width: fill
                height: fill
                node list: VirtualList {
                    width: fill
                    height: fill
                    estimated_extent: 56dp
                    semantics.label: tr("contacts.title")
                    for row in rows key row.key {
                        Column {
                            width: fill
                            sticky: row.header
                            ContactItem {
                                row: row
                                selected: selected
                                on opened({ id }) { emit opened(id) }
                            }
                        }
                    }
                }
                Column {
                    stack.align: Option::Some(Alignment2D::end)
                    padding: EdgeInsets { end: 4dp }
                    gap: 1dp
                    semantics.label: tr("contacts.index")
                    for letter in index key letter {
                        Stack {
                            width: 18dp
                            height: 17dp
                            corner_radius: 9dp
                            content_align: Alignment2D::center
                            focusable: true
                            cursor: Cursor::pointer
                            semantics.role: Role::button
                            semantics.label: tr("contacts.jump", letter: letter)
                            on click { jump(letter) }
                            Text(letter) { font_size: 10sp; color: theme.colors.muted }
                        }
                    }
                }
            }
            Text(tr("contacts.count", count: friends(people))) {
                width: fill
                align: TextAlign::center
                font_size: 12sp
                color: theme.colors.muted
                margin: EdgeInsets { top: 8dp, bottom: 10dp }
            }
        }
    }
}

// A person opened: who they are, a glimpse of their moments, and the ways
// to reach them.
export component ContactCard {
    input person: Person
    input moments: List<Moment>
    input back: Bool = false
    event backed()
    event message(id: I64)
    event called(id: I64, video: Bool)

    computed pictures: List<SvgAsset> = pictures_of(moments, person.id)

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.surface
            TitleBar {
                title: ""
                back: back
                back_label: tr("contacts.title")
                on backed { emit backed() }
                tools {
                    IconButton { icon: asset("icons/more.svg"); label: tr("contacts.more") }
                }
            }
            Scroll {
                width: fill
                height: fill
                Column {
                    width: fill
                    max_width: 640dp
                    gap: 12dp
                    padding: EdgeInsets { start: 16dp, end: 16dp, bottom: 24dp }
                    Row {
                        width: fill
                        gap: 18dp
                        padding: EdgeInsets { start: 20dp, end: 20dp, top: 20dp, bottom: 20dp }
                        corner_radius: 12dp
                        background: theme.colors.background
                        align: Align::center
                        Avatar { name: person.name; width: 68dp; height: 68dp; corner_radius: 10dp }
                        Column {
                            width: fill
                            gap: 5dp
                            Text(person.name) {
                                font_size: 22sp
                                font_weight: FontWeight::semibold
                                semantics.role: Role::heading
                                semantics.heading_level: 1
                            }
                            Text(tr("contacts.vid", vid: person.vid)) { font_size: 13sp; color: theme.colors.muted }
                            if person.region != "" {
                                Text(tr("contacts.region", region: person.region)) { font_size: 13sp; color: theme.colors.muted }
                            }
                        }
                    }
                    Group {
                        if person.signature != "" {
                            Row {
                                width: fill
                                gap: 14dp
                                padding: EdgeInsets { start: 16dp, end: 16dp, top: 13dp, bottom: 13dp }
                                Text(tr("contacts.signature")) { width: 72dp; font_size: 15sp }
                                Text(person.signature) { width: fill; font_size: 15sp; color: theme.colors.muted; soft_wrap: true }
                            }
                            Divider { inset: 16dp }
                        }
                        Row {
                            width: fill
                            gap: 14dp
                            padding: EdgeInsets { start: 16dp, end: 16dp, top: 12dp, bottom: 12dp }
                            align: Align::center
                            Text(tr("discover.moments")) { width: 72dp; font_size: 15sp }
                            Row {
                                width: fill
                                gap: 6dp
                                if pictures.is_empty() {
                                    Text(tr("contacts.no_moments")) { font_size: 14sp; color: theme.colors.muted }
                                }
                                for (i, art) in pictures.enumerate() key i {
                                    if i < 4 {
                                        Stack {
                                            width: 52dp
                                            height: 52dp
                                            corner_radius: 4dp
                                            clip: true
                                            Svg(art) { width: fill; height: fill; fit: ImageFit::cover }
                                        }
                                    }
                                }
                            }
                            Svg(asset("icons/chevron.svg")) { width: 16dp; height: 16dp; tint: Option::Some(theme.colors.muted) }
                        }
                    }
                    Group {
                        Action {
                            icon: asset("icons/chats.svg")
                            label: tr("contacts.message")
                            on pressed { emit message(person.id) }
                        }
                        Divider {}
                        Action {
                            icon: asset("icons/phone.svg")
                            label: tr("extra.voice_call")
                            on pressed { emit called(person.id, false) }
                        }
                        Divider {}
                        Action {
                            icon: asset("icons/video.svg")
                            label: tr("extra.video_call")
                            on pressed { emit called(person.id, true) }
                        }
                    }
                }
            }
        }
    }
}

// One way to reach someone, a row of green text under its icon.
component Action {
    input icon: SvgAsset
    input label: String
    event pressed()

    view {
        Row {
            styles: [Pressable]
            width: fill
            gap: 8dp
            padding: EdgeInsets { top: 14dp, bottom: 14dp }
            justify: Justify::center
            align: Align::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: label
            on click { emit pressed() }
            Svg(icon) { width: 20dp; height: 20dp; tint: Option::Some(ACCENT_TEXT) }
            Text(label) { font_size: 15sp; font_weight: FontWeight::medium; color: ACCENT_TEXT }
        }
    }
}

const ACCENT_TEXT: Color = #1a9a58

fn pictures_of(moments: List<Moment>, author: I64) -> List<SvgAsset> {
    let mut out: List<SvgAsset> = []
    for moment in moments {
        if moment.author == author {
            for art in moment.pictures { out.push(art) }
        }
    }
    out
}
