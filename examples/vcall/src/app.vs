// vcall's shell: the four sections and the page showing the one picked.
// On a wide window a rail of sections sits beside a list and the item it
// opened; on a medium one the item opens over its list; on a narrow one a
// tab bar runs along the bottom while a list shows. A friend answers what
// the user writes a moment later.

import viso::i18n::{tr, MessageKey}
import viso::time
import model::{Tab, Chat, Message, MessageKind, Person, Moment, Comment, ME, NOW, ordered, find_chat, find_person, chat_with, unread_total, messages_of, person_name}
import data::{people, chats, messages, moments, reply}
import chats::{ChatList}
import chat::{ChatPane}
import contacts::{ContactList, ContactCard}
import discover::{Place, DiscoverList, MomentsFeed, Elsewhere}
import me::{MePage}
import kit::{ACCENT, RAIL, ALERT, Placeholder}

fn tabs() -> List<Tab> {
    [Tab::chats, Tab::contacts, Tab::discover, Tab::me]
}

fn tab_icon(tab: Tab) -> SvgAsset {
    match tab {
        Tab::chats => asset("icons/chats.svg")
        Tab::contacts => asset("icons/contacts.svg")
        Tab::discover => asset("icons/discover.svg")
        Tab::me => asset("icons/me.svg")
    }
}

fn tab_key(tab: Tab) -> MessageKey {
    match tab {
        Tab::chats => "tab.chats"
        Tab::contacts => "tab.contacts"
        Tab::discover => "tab.discover"
        Tab::me => "tab.me"
    }
}

// One section on the rail of a wide window: its icon, lit while it shows.
component RailItem {
    input tab: Tab
    input current: Bool
    input count: I64 = 0
    event chosen(tab: Tab)

    view {
        Stack {
            width: 48dp
            height: 48dp
            corner_radius: 10dp
            content_align: Alignment2D::center
            background: if current { #ffffff14 } else { #00000000 }
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::tab
            semantics.label: tr(tab_key(tab))
            on click { emit chosen(tab) }
            Svg(tab_icon(tab)) {
                width: 26dp
                height: 26dp
                tint: Option::Some(if current { ACCENT } else { #a3a9b3 })
            }
            if count > 0 {
                Badge {
                    count: Option::Some(count as I32)
                    tint: Option::Some(ALERT)
                    stack.align: Option::Some(Alignment2D::top_end)
                    margin: EdgeInsets { top: 4dp, end: 2dp }
                }
            }
        }
    }
}

// One section on the tab bar of a narrow window: its icon over its name.
component TabItem {
    input tab: Tab
    input current: Bool
    input count: I64 = 0
    event chosen(tab: Tab)

    view {
        Column {
            width: fill
            gap: 3dp
            padding: EdgeInsets { top: 7dp, bottom: 5dp }
            align: Align::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::tab
            semantics.label: tr(tab_key(tab))
            on click { emit chosen(tab) }
            Stack {
                Svg(tab_icon(tab)) {
                    width: 26dp
                    height: 26dp
                    margin: EdgeInsets { start: 6dp, end: 6dp }
                    tint: Option::Some(if current { ACCENT } else { theme.colors.foreground })
                }
                if count > 0 {
                    Badge {
                        count: Option::Some(count as I32)
                        tint: Option::Some(ALERT)
                        stack.align: Option::Some(Alignment2D::top_end)
                        margin: EdgeInsets { top: -4dp, end: -8dp }
                    }
                }
            }
            Text(tr(tab_key(tab))) {
                font_size: 11sp
                color: if current { ACCENT } else { theme.colors.foreground }
            }
        }
    }
}

export component Vcall {
    state tab: Tab = Tab::chats
    state book: List<Person> = people()
    state threads: List<Chat> = chats()
    state log: List<Message> = messages()
    state feed: List<Moment> = moments()
    state me = "林舟"

    state query = ""
    state preview = true
    state opened: I64 = 3
    state chat_page: U32 = 0
    state contact: I64 = 1
    state contact_page: U32 = 0
    state place: Place = Place::moments
    state discover_page: U32 = 0
    state liked: List<I64> = []

    state next_id = 1000
    state next_chat = 100
    state said = 0
    state typing: I64 = 0

    state notice = ""
    state showing = false

    computed wide: Bool = env.size_class == SizeClass::Expanded
    computed compact: Bool = env.size_class == SizeClass::Compact
    computed listed: List<Chat> = ordered(threads, log)
    computed unread: I64 = unread_total(threads)
    computed at_root: Bool = match tab {
        Tab::chats => chat_page == 0
        Tab::contacts => contact_page == 0
        Tab::discover => discover_page == 0
        _ => true
    }

    // A reply takes a moment to write.
    task write_back(chat: I64) -> I64 {
        await time::sleep(1500ms)
        chat
    }

    // A notice shows for three seconds.
    task linger() -> I64 {
        await time::sleep(3s)
        0
    }

    action show(message: String) {
        notice = message
        showing = true
        start linger() as lingering {
            policy = [TaskPolicy::keep_latest]
            success (_v) { showing = false }
        }
    }

    action open(id: I64) {
        opened = id
        chat_page = 1
        tab = Tab::chats
        let mut out: List<Chat> = []
        for chat in threads {
            if chat.id == id { out.push(Chat { unread: 0, ..chat }) } else { out.push(chat) }
        }
        threads = out
    }

    // The conversation with `person`, opened; a new one when there is none.
    action message(person: Person) {
        match chat_with(threads, person.id) {
            Option::Some(chat) => { open(chat.id) }
            Option::None => {
                threads.push(Chat { id: next_chat, title: person.name, peer: person.id })
                next_chat += 1
                open(next_chat - 1)
            }
        }
    }

    action pick(id: I64) {
        contact = id
        contact_page = 1
    }

    action call(id: I64, video: Bool) {
        show(tr("notice.calling", name: person_name(book, id)))
    }

    action go(to: Place) {
        place = to
        discover_page = 1
    }

    // The user's like on moment `id`, given or taken back.
    action like(id: I64) {
        if liked.contains(id) {
            let mut out: List<I64> = []
            for n in liked {
                if n != id { out.push(n) }
            }
            liked = out
        } else {
            liked.push(id)
        }
    }

    action comment(id: I64, text: String) {
        let mut out: List<Moment> = []
        for moment in feed {
            if moment.id == id {
                let mut comments = moment.comments
                comments.push(Comment { author: me, text: text })
                out.push(Moment { comments: comments, ..moment })
            } else {
                out.push(moment)
            }
        }
        feed = out
    }

    action post(message: Message) {
        log.push(message)
        next_id += 1
    }

    action send(text: String) {
        post(Message { id: next_id, chat: opened, text: text, stamp: NOW })
        answer(opened)
    }

    action share(picture: SvgAsset) {
        post(Message { id: next_id, chat: opened, kind: MessageKind::picture, picture: Option::Some(picture), stamp: NOW })
        answer(opened)
    }

    // Someone in `chat` writes back, a moment after the user.
    action answer(chat: I64) {
        typing = chat
        start write_back(chat) as writing {
            policy = [TaskPolicy::keep_latest]
            success (id) {
                typing = 0
                post(Message { id: next_id, chat: id, author: replier(threads, id, said), text: reply(said), stamp: NOW })
                said += 1
                if id != opened || tab != Tab::chats {
                    let mut out: List<Chat> = []
                    for chat in threads {
                        if chat.id == id { out.push(Chat { unread: chat.unread + 1, ..chat }) } else { out.push(chat) }
                    }
                    threads = out
                }
            }
        }
    }

    view {
        Stack {
            width: fill
            height: fill
            background: theme.colors.background
            Flex {
                axis: if compact { Axis::column } else { Axis::row }
                width: fill
                height: fill
                if !compact {
                    Column {
                        width: 68dp
                        height: fill
                        gap: 6dp
                        padding: EdgeInsets { top: 18dp, bottom: 14dp }
                        align: Align::center
                        background: RAIL
                        semantics.role: Role::tab_list
                        Avatar {
                            name: me
                            width: 38dp
                            height: 38dp
                            corner_radius: 8dp
                            tint: Option::Some(ACCENT)
                            margin: EdgeInsets { bottom: 14dp }
                        }
                        for t in tabs() key t {
                            RailItem {
                                tab: t
                                current: tab == t
                                count: if t == Tab::chats { unread } else { 0 }
                                on chosen(e) { tab = e.tab }
                            }
                        }
                    }
                }
                Column {
                    width: fill
                    height: fill
                    match tab {
                        Tab::chats => {
                            if wide {
                                Row {
                                    width: fill
                                    height: fill
                                    Column {
                                        width: 300dp
                                        height: fill
                                        ChatList {
                                            chats: listed
                                            messages: log
                                            people: book
                                            selected: opened
                                            header: false
                                            hidden: !preview
                                            bind query <=> query
                                            on opened({ id }) { open(id) }
                                            on writing { show(tr("notice.soon")) }
                                        }
                                    }
                                    Column { width: 1dp; height: fill; background: theme.colors.outline }
                                    match find_chat(threads, opened) {
                                        Option::Some(chat) => {
                                            ChatPane {
                                                chat: chat
                                                messages: messages_of(log, chat.id)
                                                people: book
                                                me: me
                                                typing: typing == chat.id
                                                on sent({ text }) { send(text) }
                                                on shared({ picture }) { share(picture) }
                                                on called({ video }) { show(tr("notice.calling", name: chat.title)) }
                                            }
                                        }
                                        Option::None => {
                                            Placeholder { title: tr("chats.pick") }
                                        }
                                    }
                                }
                            } else {
                                NavigationStack {
                                    width: fill
                                    height: fill
                                    bind current <=> chat_page
                                    ChatList {
                                        chats: listed
                                        messages: log
                                        people: book
                                        hidden: !preview
                                        bind query <=> query
                                        on opened({ id }) { open(id) }
                                        on writing { show(tr("notice.soon")) }
                                    }
                                    match find_chat(threads, opened) {
                                        Option::Some(chat) => {
                                            ChatPane {
                                                chat: chat
                                                messages: messages_of(log, chat.id)
                                                people: book
                                                me: me
                                                typing: typing == chat.id
                                                back: true
                                                on backed { chat_page = 0 }
                                                on sent({ text }) { send(text) }
                                                on shared({ picture }) { share(picture) }
                                                on called({ video }) { show(tr("notice.calling", name: chat.title)) }
                                            }
                                        }
                                        Option::None => {
                                            Column {}
                                        }
                                    }
                                }
                            }
                        }
                        Tab::contacts => {
                            if wide {
                                Row {
                                    width: fill
                                    height: fill
                                    Column {
                                        width: 300dp
                                        height: fill
                                        ContactList {
                                            people: book
                                            selected: contact
                                            header: false
                                            on opened({ id }) { pick(id) }
                                        }
                                    }
                                    Column { width: 1dp; height: fill; background: theme.colors.outline }
                                    match find_person(book, contact) {
                                        Option::Some(person) => {
                                            ContactCard {
                                                person: person
                                                moments: feed
                                                on message({ id }) { message(person) }
                                                on called({ id, video }) { call(id, video) }
                                            }
                                        }
                                        Option::None => {
                                            Placeholder { title: tr("contacts.pick") }
                                        }
                                    }
                                }
                            } else {
                                NavigationStack {
                                    width: fill
                                    height: fill
                                    bind current <=> contact_page
                                    ContactList {
                                        people: book
                                        on opened({ id }) { pick(id) }
                                    }
                                    match find_person(book, contact) {
                                        Option::Some(person) => {
                                            ContactCard {
                                                person: person
                                                moments: feed
                                                back: true
                                                on backed { contact_page = 0 }
                                                on message({ id }) {
                                                    contact_page = 0
                                                    message(person)
                                                }
                                                on called({ id, video }) { call(id, video) }
                                            }
                                        }
                                        Option::None => {
                                            Column {}
                                        }
                                    }
                                }
                            }
                        }
                        Tab::discover => {
                            if wide {
                                Row {
                                    width: fill
                                    height: fill
                                    Column {
                                        width: 300dp
                                        height: fill
                                        DiscoverList {
                                            header: false
                                            on opened({ place }) { go(place) }
                                        }
                                    }
                                    Column { width: 1dp; height: fill; background: theme.colors.outline }
                                    if place == Place::moments {
                                        MomentsFeed {
                                            moments: feed
                                            people: book
                                            me: me
                                            liked: liked
                                            on toggled({ id }) { like(id) }
                                            on commented({ id, text }) { comment(id, text) }
                                        }
                                    } else {
                                        Elsewhere { place: place }
                                    }
                                }
                            } else {
                                NavigationStack {
                                    width: fill
                                    height: fill
                                    bind current <=> discover_page
                                    DiscoverList {
                                        on opened({ place }) { go(place) }
                                    }
                                    if place == Place::moments {
                                        MomentsFeed {
                                            moments: feed
                                            people: book
                                            me: me
                                            liked: liked
                                            back: true
                                            on backed { discover_page = 0 }
                                            on toggled({ id }) { like(id) }
                                            on commented({ id, text }) { comment(id, text) }
                                        }
                                    } else {
                                        Elsewhere {
                                            place: place
                                            back: true
                                            on backed { discover_page = 0 }
                                        }
                                    }
                                }
                            }
                        }
                        Tab::me => {
                            MePage {
                                me: me
                                vid: "linzhou"
                                bind preview <=> preview
                                on moments {
                                    tab = Tab::discover
                                    go(Place::moments)
                                }
                                on soon({ what }) { show(tr("notice.later", what: what)) }
                            }
                        }
                    }
                }
                if compact && at_root {
                    Row {
                        width: fill
                        padding: EdgeInsets { start: 8dp, end: 8dp }
                        background: theme.colors.surface
                        border: Border { width: 1dp, color: theme.colors.outline }
                        semantics.role: Role::tab_list
                        for t in tabs() key t {
                            TabItem {
                                tab: t
                                current: tab == t
                                count: if t == Tab::chats { unread } else { 0 }
                                on chosen(e) { tab = e.tab }
                            }
                        }
                    }
                }
            }
            Toast {
                open: showing
                content_align: Alignment2D::top
                Row {
                    width: Sizing::fit
                    margin: EdgeInsets { top: 16dp }
                    padding: EdgeInsets { start: 16dp, end: 16dp, top: 10dp, bottom: 10dp }
                    corner_radius: 20dp
                    background: #222529e6
                    semantics.live: LiveRegion::polite
                    Text(notice) { color: #ffffff; font_size: 14sp }
                }
            }
        }
    }
}

// Who answers in `chat`: the person of a one-to-one conversation, a
// member of a group in turn.
fn replier(threads: List<Chat>, chat: I64, n: I64) -> I64 {
    match find_chat(threads, chat) {
        Option::Some(found) => {
            if found.members.is_empty() { return found.peer }
            match found.members.get(n % found.members.len()) {
                Option::Some(id) => id
                Option::None => found.peer
            }
        }
        Option::None => 0
    }
}
