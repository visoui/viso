// Discover: a few places to go, and the moments friends post — a feed of
// words and pictures under a cover, each liked with a tap and commented on.

import viso::i18n::{tr, MessageKey}
import model::{Person, Moment, Comment, person_name, joined}
import chats::{Stamp}
import kit::{ACCENT, Divider, IconButton, PaneHeader, TitleBar, Tappable, Group, ListRow, Placeholder, Well}

@derive(Eq, StableKey)
export enum Place {
    moments
    scan
    shake
    nearby
    apps
}

export fn place_key(place: Place) -> MessageKey {
    match place {
        Place::moments => "discover.moments"
        Place::scan => "discover.scan"
        Place::shake => "discover.shake"
        Place::nearby => "discover.nearby"
        Place::apps => "discover.apps"
    }
}

fn place_icon(place: Place) -> SvgAsset {
    match place {
        Place::moments => asset("icons/moments.svg")
        Place::scan => asset("icons/scan.svg")
        Place::shake => asset("icons/shake.svg")
        Place::nearby => asset("icons/nearby.svg")
        Place::apps => asset("icons/apps.svg")
    }
}

fn place_tile(place: Place) -> Color {
    match place {
        Place::moments => #e8574a
        Place::scan => #3b82d6
        Place::shake => #8a5cd6
        Place::nearby => #f39c3d
        Place::apps => ACCENT
    }
}

// The places Discover leads to.
export component DiscoverList {
    input header: Bool = true
    event opened(place: Place)

    view {
        Scroll {
            width: fill
            height: fill
            background: theme.colors.surface
            Column {
                width: fill
                gap: 14dp
                padding: EdgeInsets { bottom: 20dp }
                if header {
                    PaneHeader { title: tr("discover.title") }
                } else {
                    Row { width: fill; height: 6dp }
                }
                Column {
                    width: fill
                    gap: 14dp
                    padding: EdgeInsets { start: 12dp, end: 12dp }
                    Group {
                        ListRow {
                            icon: place_icon(Place::moments)
                            tile: place_tile(Place::moments)
                            title: tr(place_key(Place::moments))
                            on pressed { emit opened(Place::moments) }
                            Avatar { name: "李娜"; width: 26dp; height: 26dp; corner_radius: 5dp }
                            Badge { tint: Option::Some(#f04a3e) }
                        }
                    }
                    Group {
                        ListRow {
                            icon: place_icon(Place::scan)
                            tile: place_tile(Place::scan)
                            title: tr(place_key(Place::scan))
                            on pressed { emit opened(Place::scan) }
                        }
                        Divider { inset: 60dp }
                        ListRow {
                            icon: place_icon(Place::shake)
                            tile: place_tile(Place::shake)
                            title: tr(place_key(Place::shake))
                            on pressed { emit opened(Place::shake) }
                        }
                    }
                    Group {
                        ListRow {
                            icon: place_icon(Place::nearby)
                            tile: place_tile(Place::nearby)
                            title: tr(place_key(Place::nearby))
                            on pressed { emit opened(Place::nearby) }
                        }
                        Divider { inset: 60dp }
                        ListRow {
                            icon: place_icon(Place::apps)
                            tile: place_tile(Place::apps)
                            title: tr(place_key(Place::apps))
                            on pressed { emit opened(Place::apps) }
                        }
                    }
                }
            }
        }
    }
}

// A moment's pictures: one large, or a grid of thumbnails.
component Pictures {
    input pictures: List<SvgAsset>

    view {
        if pictures.len() == 1 {
            match pictures.first() {
                Option::Some(art) => {
                    Stack {
                        width: 240dp
                        height: 180dp
                        corner_radius: 4dp
                        clip: true
                        semantics.role: Role::image
                        semantics.label: tr("preview.picture")
                        Svg(art) { width: fill; height: fill; fit: ImageFit::cover }
                    }
                }
                Option::None => {}
            }
        } else if pictures.len() > 1 {
            Grid {
                width: 270dp
                height: Sizing::fit
                columns: [Track::fixed(86dp), Track::fixed(86dp), Track::fixed(86dp)]
                auto_rows: Track::fixed(86dp)
                column_gap: 6dp
                row_gap: 6dp
                for (i, art) in pictures.enumerate() key i {
                    Stack {
                        width: fill
                        height: fill
                        corner_radius: 4dp
                        clip: true
                        semantics.role: Role::image
                        semantics.label: tr("preview.picture")
                        Svg(art) { width: fill; height: fill; fit: ImageFit::cover }
                    }
                }
            }
        }
    }
}

// One moment: who posted it, what they said and showed, where and when,
// and who liked and commented.
component Post {
    input moment: Moment
    input people: List<Person>
    input me: String
    input liked: Bool
    event toggled(id: I64)
    event commented(id: I64, text: String)

    state writing = false
    state draft = ""

    computed likes: List<String> = if liked { with_me(moment.likes, me) } else { moment.likes }

    action send() {
        if draft.trim() == "" { return }
        emit commented(moment.id, draft.trim())
        draft = ""
        writing = false
    }

    view {
        Row {
            width: fill
            gap: 12dp
            padding: EdgeInsets { start: 16dp, end: 16dp, top: 16dp, bottom: 14dp }
            align: Align::start
            Avatar { name: person_name(people, moment.author); width: 44dp; height: 44dp; corner_radius: 7dp }
            Column {
                width: fill
                gap: 8dp
                Text(person_name(people, moment.author)) {
                    font_size: 15sp
                    font_weight: FontWeight::semibold
                    color: NAME
                }
                if moment.text != "" {
                    Text(moment.text) { width: fill; font_size: 15sp; soft_wrap: true; line_height: Option::Some(1.4em) }
                }
                Pictures { pictures: moment.pictures }
                if moment.place != "" {
                    Text(moment.place) { font_size: 12sp; color: NAME }
                }
                Row {
                    width: fill
                    align: Align::center
                    gap: 2dp
                    Stamp { stamp: moment.stamp }
                    Row { width: fill }
                    IconButton {
                        icon: if liked { asset("icons/heart_fill.svg") } else { asset("icons/heart.svg") }
                        label: if liked { tr("moments.unlike") } else { tr("moments.like") }
                        size: 18dp
                        tint: if liked { Option::Some(#e8574a) } else { Option::Some(NAME) }
                        on pressed { emit toggled(moment.id) }
                    }
                    IconButton {
                        icon: asset("icons/comment.svg")
                        label: tr("moments.comment")
                        size: 18dp
                        tint: Option::Some(NAME)
                        on pressed { writing = !writing }
                    }
                }
                if !likes.is_empty() || !moment.comments.is_empty() {
                    Column {
                        width: fill
                        gap: 5dp
                        padding: EdgeInsets { start: 10dp, end: 10dp, top: 7dp, bottom: 7dp }
                        corner_radius: 4dp
                        background: theme.colors.surface
                        if !likes.is_empty() {
                            Row {
                                width: fill
                                gap: 6dp
                                align: Align::start
                                Svg(asset("icons/heart.svg")) {
                                    width: 14dp
                                    height: 14dp
                                    margin: EdgeInsets { top: 2dp }
                                    tint: Option::Some(NAME)
                                }
                                Text(joined(likes, ", ")) {
                                    width: fill
                                    font_size: 13sp
                                    color: NAME
                                    soft_wrap: true
                                }
                            }
                        }
                        if !likes.is_empty() && !moment.comments.is_empty() {
                            Column { width: fill; height: 1dp; background: theme.colors.outline; opacity: 0.6 }
                        }
                        for (i, comment) in moment.comments.enumerate() key i {
                            Row {
                                width: fill
                                align: Align::start
                                Text(comment.author) { font_size: 13sp; font_weight: FontWeight::medium; color: NAME }
                                Text(tr("moments.said", text: comment.text)) { width: fill; font_size: 13sp; soft_wrap: true }
                            }
                        }
                    }
                }
                if writing {
                    Row {
                        width: fill
                        gap: 8dp
                        align: Align::center
                        TextInput {
                            styles: [Well]
                            width: fill
                            autofocus: true
                            placeholder: tr("moments.comment")
                            semantics.label: tr("moments.comment")
                            bind value <=> draft
                            on submitted { send() }
                        }
                        Button(tr("chat.send")) {
                            background: ACCENT
                            color: #ffffff
                            corner_radius: 8dp
                            enabled: draft.trim() != ""
                            on click { send() }
                        }
                    }
                }
            }
        }
    }
}

const NAME: Color = #6a7fb5

fn with_me(likes: List<String>, me: String) -> List<String> {
    let mut out = likes
    out.push(me)
    out
}

// The moments feed: a cover with the user's own name and avatar, then
// friends' moments, newest first.
export component MomentsFeed {
    input moments: List<Moment>
    input people: List<Person>
    input me: String
    input liked: List<I64>
    input back: Bool = false
    event backed()
    event toggled(id: I64)
    event commented(id: I64, text: String)

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.background
            TitleBar {
                title: tr("discover.moments")
                back: back
                back_label: tr("discover.title")
                on backed { emit backed() }
                tools {
                    IconButton { icon: asset("icons/camera.svg"); label: tr("moments.post") }
                }
            }
            VirtualList {
                width: fill
                height: fill
                estimated_extent: 220dp
                semantics.label: tr("discover.moments")
                for moment in with_cover(moments) key moment.id {
                    if moment.id == 0 {
                        Stack {
                            width: fill
                            height: 290dp
                            Svg(asset("photos/cover.svg")) { width: fill; height: 260dp; fit: ImageFit::cover }
                            Row {
                                stack.align: Option::Some(Alignment2D::bottom_end)
                                gap: 14dp
                                padding: EdgeInsets { end: 18dp }
                                align: Align::center
                                Text(me) {
                                    font_size: 18sp
                                    font_weight: FontWeight::semibold
                                    color: #ffffff
                                    margin: EdgeInsets { bottom: 22dp }
                                }
                                Avatar {
                                    name: me
                                    width: 68dp
                                    height: 68dp
                                    corner_radius: 10dp
                                    tint: Option::Some(ACCENT)
                                    border: Border { width: 2dp, color: #ffffff }
                                }
                            }
                        }
                    } else {
                        Column {
                            width: fill
                            max_width: 720dp
                            Post {
                                moment: moment
                                people: people
                                me: me
                                liked: liked.contains(moment.id)
                                on toggled({ id }) { emit toggled(id) }
                                on commented({ id, text }) { emit commented(id, text) }
                            }
                            Divider {}
                        }
                    }
                }
            }
        }
    }
}

// The feed with a row for its cover first.
fn with_cover(moments: List<Moment>) -> List<Moment> {
    let mut out: List<Moment> = [Moment { id: 0, author: 0, text: "", stamp: 0 }]
    for moment in moments { out.push(moment) }
    out
}

// A place of Discover the demo does not go to yet.
export component Elsewhere {
    input place: Place
    input back: Bool = false
    event backed()

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.surface
            TitleBar {
                title: tr(place_key(place))
                back: back
                back_label: tr("discover.title")
                on backed { emit backed() }
            }
            Placeholder { title: tr(place_key(place)); message: tr("discover.elsewhere") }
        }
    }
}
