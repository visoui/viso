// The pieces the page shares: its colors, a card, the buttons under the
// video and the rows of its lists.

import catalog::{Episode, Remark, clock, count}

// The page's pink, and a faint wash of it.
export const PINK: Color = #fb7299
export const PINK_WASH: Color = #fb72991f
// The blue of links and the uploader's name.
export const BLUE: Color = #00aeec
// What lies over a row under the pointer, and while pressed.
export const HOVER: Color = #8080801a
export const PRESS: Color = #80808030

// A rounded panel the side column and the comments sit on.
export component Card {
    input title: String = ""
    input note: String = ""

    view {
        Column {
            width: fill
            gap: 10dp
            padding: 16dp
            corner_radius: 12dp
            background: theme.colors.surface
            if title != "" {
                Row {
                    width: fill
                    gap: 8dp
                    align: Align::center
                    Text(title) {
                        font_size: 16sp
                        font_weight: FontWeight::semibold
                        semantics.role: Role::heading
                        semantics.heading_level: 2
                    }
                    if note != "" {
                        Text(note) { font_size: 13sp; color: theme.colors.muted }
                    }
                    Row { width: fill }
                    slot tools
                }
            }
            slot
        }
    }
}

// An icon and a word under the video — like, coin, favorite, share — lit
// pink once the user has given it.
export component Action {
    input icon: SvgAsset
    input text: String
    input label: String
    input lit: Bool = false
    event pressed()

    view {
        Row {
            styles: [Pressable]
            gap: 6dp
            padding: EdgeInsets::axes(inline: 10dp, block: 6dp)
            corner_radius: 8dp
            align: Align::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: label
            on click { emit pressed() }
            Svg(icon) {
                width: 26dp
                height: 26dp
                tint: Option::Some(if lit { PINK } else { theme.colors.muted })
                transition.scale: Transition { duration: 180ms, easing: Easing::out_back }
                scale: if lit { 1.12 } else { 1.0 }
            }
            Text(text) {
                font_size: 14sp
                color: if lit { PINK } else { theme.colors.foreground }
            }
        }
    }
}

// A small square button of the playback bar.
export component Tool {
    input icon: SvgAsset
    input label: String
    event pressed()

    view {
        Stack {
            styles: [Tappable]
            width: 36dp
            height: 36dp
            corner_radius: 8dp
            content_align: Alignment2D::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: label
            on click { emit pressed() }
            Svg(icon) { width: 20dp; height: 20dp; tint: Option::Some(theme.colors.foreground) }
        }
    }
}

// One episode of the list: its cover and number, its title, its length,
// pink while it plays.
export component EpisodeRow {
    input episode: Episode
    input number: I64
    input current: Bool
    event chosen(id: I64)

    view {
        Row {
            styles: [Pressable]
            width: fill
            gap: 12dp
            padding: 8dp
            corner_radius: 8dp
            align: Align::center
            background: if current { PINK_WASH } else { #00000000 }
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: "Episode {number}: {episode.title}"
            on click { emit chosen(episode.id) }
            Stack {
                width: 72dp
                height: 42dp
                corner_radius: 6dp
                background: episode.tint
                content_align: Alignment2D::center
                Svg(asset("icons/play.svg")) { width: 18dp; height: 18dp; tint: Option::Some(#ffffffd0) }
                Text("P{number}") {
                    stack.align: Option::Some(Alignment2D::top_start)
                    margin: EdgeInsets { top: 3dp, start: 5dp }
                    font_size: 10sp
                    font_weight: FontWeight::bold
                    color: #ffffff
                }
            }
            Column {
                width: fill
                gap: 3dp
                Text(episode.title) {
                    font_size: 14sp
                    font_weight: if current { FontWeight::semibold } else { FontWeight::regular }
                    color: if current { PINK } else { theme.colors.foreground }
                    max_lines: Option::Some(1)
                    overflow: TextOverflow::ellipsis
                }
                Text("{clock(episode.seconds)} · {episode.note}") {
                    font_size: 12sp
                    color: theme.colors.muted
                    max_lines: Option::Some(1)
                    overflow: TextOverflow::ellipsis
                }
            }
            if current {
                Text("Playing") { font_size: 12sp; color: PINK }
            }
        }
    }
}

// A comment: who wrote it, what, when, and its likes.
export component RemarkRow {
    input remark: Remark
    event liked(id: I64)

    view {
        Row {
            width: fill
            gap: 12dp
            padding: EdgeInsets { top: 10dp, bottom: 10dp }
            align: Align::start
            Avatar { name: remark.author; width: 40dp; height: 40dp }
            Column {
                width: fill
                gap: 5dp
                Text(remark.author) { font_size: 13sp; font_weight: FontWeight::medium; color: BLUE }
                Text(remark.text) { width: fill; font_size: 15sp; soft_wrap: true; selectable: true }
                Row {
                    gap: 16dp
                    align: Align::center
                    Text(remark.ago) { font_size: 12sp; color: theme.colors.muted }
                    Row {
                        styles: [Pressable]
                        gap: 4dp
                        padding: EdgeInsets::axes(inline: 6dp, block: 2dp)
                        corner_radius: 6dp
                        align: Align::center
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::button
                        semantics.label: if remark.liked { "Unlike" } else { "Like" }
                        on click { emit liked(remark.id) }
                        Svg(asset("icons/like.svg")) {
                            width: 14dp
                            height: 14dp
                            tint: Option::Some(if remark.liked { PINK } else { theme.colors.muted })
                        }
                        Text(count(remark.likes)) {
                            font_size: 12sp
                            color: if remark.liked { PINK } else { theme.colors.muted }
                        }
                    }
                }
            }
        }
    }
}

export style Pressable for Row {
    when hover {
        background: HOVER
    }
    when pressed {
        background: PRESS
    }
}

export style Tappable for Stack {
    when hover {
        background: HOVER
    }
    when pressed {
        background: PRESS
    }
}

// A field on a well, ringed in pink while it has the focus.
export style Field for TextInput {
    background: theme.colors.background
    corner_radius: 8dp
    padding: EdgeInsets { start: 12dp, end: 12dp, top: 8dp, bottom: 8dp }
    border: Border { width: 1dp, color: theme.colors.outline }

    when focused {
        border: Border { width: 1.5dp, color: PINK }
    }
}
