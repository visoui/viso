// What the messenger knows: people, conversations and their messages, the
// moments friends post, and the pure functions that order, filter and date
// them. Every stamp is in minutes on one fake calendar, so the app always
// opens on the same afternoon.

import viso::i18n::MessageKey

@derive(Eq, StableKey)
export enum Tab {
    chats
    contacts
    discover
    me
}

@derive(Eq)
export enum MessageKind {
    text
    picture
    voice
    notice
}

// Someone in the address book. `initial` is the letter their name files
// under, `#` for names that file under none.
export record Person {
    id: I64
    name: String
    initial: String
    vid: String
    region: String = ""
    signature: String = ""
    // An account the app runs, kept out of the address book.
    official: Bool = false
}

// One conversation: with one person (`peer`), or a group of `members`.
export record Chat {
    id: I64
    title: String
    peer: I64 = 0
    members: List<I64> = []
    pinned: Bool = false
    muted: Bool = false
    unread: I64 = 0
}

// One message of a conversation; `author` is zero for the user's own.
export record Message {
    id: I64
    chat: I64
    author: I64 = 0
    text: String = ""
    stamp: I64
    kind: MessageKind = MessageKind::text
    picture: Option<SvgAsset> = Option::None
    seconds: I64 = 0
}

// A comment under a moment.
export record Comment {
    author: String
    text: String
}

// What a friend posted to their moments.
export record Moment {
    id: I64
    author: I64
    text: String
    pictures: List<SvgAsset> = []
    stamp: I64
    place: String = ""
    likes: List<String> = []
    comments: List<Comment> = []
}

// A row of a conversation's message list: the message, and whether a date
// line goes above it.
export record Line {
    message: Message
    dated: Bool
    // Whether the author shows by name, as in a group.
    named: Bool
}

// What heads the contacts list, above the people.
@derive(Eq, StableKey)
export enum Entry {
    new_friends
    groups
    tags
    official
}

// A row of the contacts list: one of its entries, a letter heading its
// group, or a person.
export record ContactRow {
    key: String
    header: Bool = false
    letter: String = ""
    person: Option<Person> = Option::None
    entry: Option<Entry> = Option::None
}

// The user's own id in `Message.author`.
export const ME: I64 = 0

// The minutes in a day.
export const DAY: I64 = 1440

// Now, on the fake calendar: day 33 (Tuesday, 3 November 2026) at 14:40.
export const NOW: I64 = 33 * 1440 + 14 * 60 + 40

export fn day_of(stamp: I64) -> I64 {
    stamp / DAY
}

// The calendar date of day `day`; day 0 is 1 October 2026.
export fn date_of(day: I64) -> Date {
    if day < 31 {
        Date { year: 2026, month: 10, day: (day + 1) as U32 }
    } else {
        Date { year: 2026, month: 11, day: (day - 30) as U32 }
    }
}

export fn time_of(stamp: I64) -> Time {
    let minutes = stamp % DAY
    Time { hour: (minutes / 60) as U32, minute: (minutes % 60) as U32 }
}

// The weekday of day `day`, Monday first; day 0 is a Thursday.
export fn weekday_key(day: I64) -> MessageKey {
    match (day + 3) % 7 {
        0 => "day.monday"
        1 => "day.tuesday"
        2 => "day.wednesday"
        3 => "day.thursday"
        4 => "day.friday"
        5 => "day.saturday"
        _ => "day.sunday"
    }
}

// How a stamp reads in a list: the time today, `yesterday`, the weekday
// within the week, else the date.
@derive(Eq)
export enum When {
    today
    yesterday
    weekday
    date
}

export fn when_of(stamp: I64) -> When {
    let ago = day_of(NOW) - day_of(stamp)
    if ago <= 0 { return When::today }
    if ago == 1 { return When::yesterday }
    if ago < 7 { return When::weekday }
    When::date
}

export fn find_person(people: List<Person>, id: I64) -> Option<Person> {
    for person in people {
        if person.id == id { return Option::Some(person) }
    }
    Option::None
}

export fn person_name(people: List<Person>, id: I64) -> String {
    match find_person(people, id) {
        Option::Some(person) => person.name
        Option::None => ""
    }
}

export fn find_chat(chats: List<Chat>, id: I64) -> Option<Chat> {
    for chat in chats {
        if chat.id == id { return Option::Some(chat) }
    }
    Option::None
}

// The conversation with `person`, when there is one.
export fn chat_with(chats: List<Chat>, person: I64) -> Option<Chat> {
    for chat in chats {
        if chat.peer == person { return Option::Some(chat) }
    }
    Option::None
}

export fn messages_of(messages: List<Message>, chat: I64) -> List<Message> {
    let mut out: List<Message> = []
    for message in messages {
        if message.chat == chat { out.push(message) }
    }
    out
}

export fn last_of(messages: List<Message>, chat: I64) -> Option<Message> {
    let mut found: Option<Message> = Option::None
    for message in messages {
        if message.chat == chat { found = Option::Some(message) }
    }
    found
}

export fn last_stamp(messages: List<Message>, chat: I64) -> I64 {
    match last_of(messages, chat) {
        Option::Some(message) => message.stamp
        Option::None => 0
    }
}

// Whether `a` lists above `b`: pinned first, then the latest.
fn above(a: Chat, b: Chat, messages: List<Message>) -> Bool {
    if a.pinned != b.pinned { return a.pinned }
    last_stamp(messages, a.id) > last_stamp(messages, b.id)
}

// The conversations as the list shows them: pinned first, then by their
// latest message.
export fn ordered(chats: List<Chat>, messages: List<Message>) -> List<Chat> {
    let mut out: List<Chat> = []
    for chat in chats {
        let mut at = out.len()
        let mut i = 0
        for placed in out {
            if at == out.len() && above(chat, placed, messages) { at = i }
            i += 1
        }
        out.insert(at, chat)
    }
    out
}

// Whether `chat` matches the search box: its title, a member's name, or a
// message's text containing the query, case aside.
export fn matches(chat: Chat, query: String, people: List<Person>, messages: List<Message>) -> Bool {
    let q = query.trim().to_lowercase()
    if q == "" { return true }
    if chat.title.to_lowercase().contains(q) { return true }
    for id in chat.members {
        if person_name(people, id).to_lowercase().contains(q) { return true }
    }
    for message in messages {
        if message.chat == chat.id && message.text.to_lowercase().contains(q) { return true }
    }
    false
}

export fn unread_total(chats: List<Chat>) -> I64 {
    let mut n = 0
    for chat in chats {
        if !chat.muted { n += chat.unread }
    }
    n
}

// The rows of a conversation: a date line above the first message of each
// day, and names over others' messages in a group.
export fn lines(messages: List<Message>, group: Bool) -> List<Line> {
    let mut out: List<Line> = []
    let mut day = -1
    let mut last = 0
    for message in messages {
        // A date line also goes above a message after a long silence.
        let dated = day_of(message.stamp) != day || message.stamp - last > 120
        out.push(Line { message: message, dated: dated, named: group && message.author != ME })
        day = day_of(message.stamp)
        last = message.stamp
    }
    out
}

// The people under their initials, a heading over each letter's group.
export fn contact_rows(people: List<Person>) -> List<ContactRow> {
    let mut out: List<ContactRow> = []
    for entry in [Entry::new_friends, Entry::groups, Entry::tags, Entry::official] {
        out.push(ContactRow { key: "e{entry_name(entry)}", entry: Option::Some(entry) })
    }
    for letter in letters() {
        let mut first = true
        for person in people {
            if person.initial == letter && !person.official {
                if first {
                    out.push(ContactRow { key: "h{letter}", header: true, letter: letter })
                    first = false
                }
                out.push(ContactRow { key: "p{person.id}", person: Option::Some(person) })
            }
        }
    }
    out
}

// The letters the contacts file under, in order, `#` last.
export fn letters() -> List<String> {
    [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M",
        "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "#",
    ]
}

// The letters some contact files under.
export fn used_letters(people: List<Person>) -> List<String> {
    let mut out: List<String> = []
    for letter in letters() {
        let mut used = false
        for person in people {
            if person.initial == letter && !person.official { used = true }
        }
        if used { out.push(letter) }
    }
    out
}

export fn joined(names: List<String>, by: String) -> String {
    let mut out = ""
    for name in names {
        if out == "" { out = name } else { out = "{out}{by}{name}" }
    }
    out
}

export fn without(names: List<String>, name: String) -> List<String> {
    let mut out: List<String> = []
    for n in names {
        if n != name { out.push(n) }
    }
    out
}

fn entry_name(entry: Entry) -> String {
    match entry {
        Entry::new_friends => "new"
        Entry::groups => "groups"
        Entry::tags => "tags"
        Entry::official => "official"
    }
}

// How many people the address book holds.
export fn friends(people: List<Person>) -> I64 {
    let mut n = 0
    for person in people {
        if !person.official { n += 1 }
    }
    n
}
