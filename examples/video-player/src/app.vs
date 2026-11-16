// Viso TV's page: a video and everything around it. The player sits at the
// top of the main column with bullet comments flying over it; under it the
// bar that sends them, the playback bar (skip, episodes, speed, loop,
// autoplay), the likes, coins, favorites and share, the description and
// the comments. The side column holds the uploader, the collection's
// episodes and a way to open any video: a link, a file from the system's
// picker, or a file dropped on the player. On a phone the side column
// follows the main one.
//
// Keys: Space or K plays and pauses, J and L jump ten seconds, D shows or
// hides the bullet comments, [ and ] change the speed, N and P go to the
// next and previous episode, M mutes. The player's own controls take
// their keys while they have the focus.

import viso::time
import viso::clipboard
import tv::{pick_video, file_name}
import catalog::{Episode, Bullet, Remark, LOCAL, episodes, episode_of, index_of, bullets, remarks, clock, count}
import danmaku::{Danmaku}
import kit::{PINK, PINK_WASH, BLUE, Card, Action, Tool, EpisodeRow, RemarkRow, Field}

// The speeds the speed control offers.
fn speeds() -> List<F32> {
    [0.5, 0.75, 1.0, 1.25, 1.5, 2.0]
}

fn speed_at(index: U32) -> F32 {
    match speeds().get(index as I64) {
        Option::Some(s) => s
        Option::None => 1.0
    }
}

// How tall the player stands in a window `width` by `height`: 16:9 across
// its column, but no more than most of the window.
fn screen_height(width: Dp, height: Dp, wide: Bool) -> Dp {
    let column = if wide { width - 360dp - 88dp } else { width - 24dp }
    let fit = column * 0.5625
    let cap = height * 0.72
    if fit > cap { cap } else { fit }
}

export component Tv {
    // A path or URL the app was started with, played first.
    input opened: String = ""
    // Whether it starts silent.
    input muted: Bool = false

    state list: List<Episode> = episodes()
    state current: I64 = 1
    state local_url = ""
    state local_title = ""

    state playing = true
    state silent = false
    state looping = false
    state autoplay = true
    state speed: U32 = 2
    state skip = 0
    state position = 0.0
    state duration = 0.0
    state failed = false

    state danmaku = true
    state draft = ""
    state sent: List<Bullet> = []

    state link = ""
    state liked = false
    state coins = 0
    state faved = false
    state followed = false
    state comments: List<Remark> = remarks()
    state comment = ""
    state next_remark = 100

    state notice = ""
    state showing = false

    computed wide: Bool = env.size_class == SizeClass::Expanded
    computed episode: Episode = episode_of(list, current, local_url, local_title)
    computed number: I64 = index_of(list, current) + 1
    computed flying: List<Bullet> = all_bullets(bullets(episode.id, episode.seconds), sent)
    computed rate: F32 = speed_at(speed)
    computed height: Dp = screen_height(env.window.logical_size.width, env.window.logical_size.height, wide)
    computed length: I64 = if duration > 0.0 { duration as I64 } else { episode.seconds }

    // Plays what the app was started with, else the first episode.
    effect start {
        transaction {
            silent = untracked(muted)
            let first = untracked(opened)
            if first.trim() != "" { open(first, file_name(first)) }
        }
    }

    // A notice shows for a moment.
    task linger() -> I64 {
        await time::sleep(2500ms)
        0
    }

    // The system's picker, answered once the user is done.
    task choose() -> Option<String> {
        await pick_video()
    }

    action say(message: String) {
        notice = message
        showing = true
        start linger() as lingering {
            policy = [TaskPolicy::keep_latest]
            success (_v) { showing = false }
        }
    }

    // A new video starts from the top, playing, with no bullets of the
    // user's own yet.
    action fresh() {
        sent = []
        position = 0.0
        duration = 0.0
        failed = false
        playing = true
    }

    action play_episode(id: I64) {
        if id == current && current != LOCAL { return }
        current = id
        fresh()
    }

    // Plays `url`, a path or a link, called `title`.
    action open(url: String, title: String) {
        let u = url.trim()
        if u == "" { return }
        local_url = u
        local_title = if title.trim() == "" { u } else { title }
        current = LOCAL
        fresh()
    }

    action step_episode(by: I64) {
        match list.get(index_of(list, current) + by) {
            Option::Some(e) => { play_episode(e.id) }
            Option::None => {
                if current == LOCAL {
                    match list.first() {
                        Option::Some(e) => { play_episode(e.id) }
                        Option::None => {}
                    }
                }
            }
        }
    }

    action finished() {
        if autoplay && current != LOCAL && index_of(list, current) + 1 < list.len() {
            say("Up next: {next_title(list, current)}")
            step_episode(1)
        }
    }

    action choose_file() {
        start choose() as picking {
            success (picked) {
                match picked {
                    Option::Some(url) => { open(url, file_name(url)) }
                    Option::None => {}
                }
            }
        }
    }

    action send() {
        let text = draft.trim()
        if text == "" { return }
        sent.push(Bullet { at: position + 0.25, text: text, mine: true })
        draft = ""
        danmaku = true
    }

    action faster(by: I64) {
        let next = speed as I64 + by
        if next >= 0 && next < speeds().len() {
            speed = next as U32
            say("Speed {speed_at(speed)}×")
        }
    }

    action coin() {
        if coins < 2 {
            coins += 1
            say("Thanks for the coin! {coins} of 2 given")
        } else {
            say("Two coins is the most a video takes")
        }
    }

    action share() {
        clipboard::write_text(episode.url)
        say("Link copied")
    }

    action post() {
        let text = comment.trim()
        if text == "" { return }
        comments.insert(0, Remark { id: next_remark, author: "You", text: text, likes: 0, ago: "just now" })
        next_remark += 1
        comment = ""
    }

    action like_remark(id: I64) {
        let mut out: List<Remark> = []
        for r in comments {
            if r.id == id {
                out.push(Remark { liked: !r.liked, likes: if r.liked { r.likes - 1 } else { r.likes + 1 }, ..r })
            } else {
                out.push(r)
            }
        }
        comments = out
    }

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.background

            KeyShortcut { chord: KeyChord { key: Key::space }; scope: ShortcutScope::window; on triggered { playing = !playing } }
            KeyShortcut { chord: KeyChord { key: Key::char('k') }; scope: ShortcutScope::window; on triggered { playing = !playing } }
            KeyShortcut { chord: KeyChord { key: Key::char('j') }; scope: ShortcutScope::window; on triggered { skip -= 1 } }
            KeyShortcut { chord: KeyChord { key: Key::char('l') }; scope: ShortcutScope::window; on triggered { skip += 1 } }
            KeyShortcut { chord: KeyChord { key: Key::char('d') }; scope: ShortcutScope::window; on triggered { danmaku = !danmaku } }
            KeyShortcut { chord: KeyChord { key: Key::char('m') }; scope: ShortcutScope::window; on triggered { silent = !silent } }
            KeyShortcut { chord: KeyChord { key: Key::char('n') }; scope: ShortcutScope::window; on triggered { step_episode(1) } }
            KeyShortcut { chord: KeyChord { key: Key::char('p') }; scope: ShortcutScope::window; on triggered { step_episode(-1) } }
            KeyShortcut { chord: KeyChord { key: Key::char('[') }; scope: ShortcutScope::window; on triggered { faster(-1) } }
            KeyShortcut { chord: KeyChord { key: Key::char(']') }; scope: ShortcutScope::window; on triggered { faster(1) } }

            // The top bar: the logo, a search field, the user.
            Row {
                width: fill
                gap: 14dp
                padding: if wide { EdgeInsets { start: 32dp, end: 32dp, top: 10dp, bottom: 10dp } } else { EdgeInsets { start: 12dp, end: 12dp, top: 10dp, bottom: 10dp } }
                align: Align::center
                background: theme.colors.surface
                border: Border { width: 1dp, color: theme.colors.outline }
                Svg(asset("icons/logo.svg")) { width: 30dp; height: 30dp }
                Text("Viso TV") { font_size: 20sp; font_weight: FontWeight::bold; color: PINK }
                Row { width: fill }
                if wide {
                    SearchField {
                        width: 320dp
                        placeholder: "Search videos"
                        label: "Search videos"
                        on submitted { say("Search is not part of this example") }
                    }
                }
                Avatar { name: "You"; width: 34dp; height: 34dp; tint: Option::Some(BLUE) }
            }

            Scroll {
                width: fill
                height: fill
                Flex {
                    axis: if wide { Axis::row } else { Axis::column }
                    width: fill
                    gap: 24dp
                    padding: if wide { EdgeInsets { start: 32dp, end: 32dp, top: 20dp, bottom: 20dp } } else { EdgeInsets::all(12dp) }
                    align: Align::start

                    // The main column.
                    Column {
                        width: fill
                        gap: 12dp

                        Column {
                            width: fill
                            gap: 6dp
                            Text(episode.title) {
                                width: fill
                                font_size: 22sp
                                font_weight: FontWeight::semibold
                                soft_wrap: true
                                semantics.role: Role::heading
                                semantics.heading_level: 1
                            }
                            Text("Open Movie Night · P{number} · {count(128406 + episode.id * 3907)} views · {count(flying.len())} bullet comments · {episode.note}") {
                                width: fill
                                font_size: 13sp
                                color: theme.colors.muted
                                soft_wrap: true
                            }
                        }

                        // The player, its bullet comments over it. A video
                        // file or link dropped on it plays.
                        Stack {
                            width: fill
                            height: height
                            corner_radius: if wide { 10dp } else { 6dp }
                            clip: true
                            background: #000000
                            drop_accepts: ["files", "uri", "text"]
                            drop_operation: DropOperation::copy
                            on drop(e) {
                                match e.files.first() {
                                    Option::Some(path) => { open(path, file_name(path)) }
                                    Option::None => { open(e.text, file_name(e.text)) }
                                }
                            }
                            Player {
                                width: fill
                                height: fill
                                url: episode.url
                                label: episode.title
                                bind playing <=> playing
                                muted: silent
                                looping: looping
                                rate: rate
                                skip: skip
                                on progress(at) { position = at }
                                on duration_changed(d) { duration = d }
                                on ended(_d) { finished() }
                                on failed(_u) { failed = true }
                            }
                            Danmaku {
                                position: position
                                bullets: flying
                                shown: danmaku && !failed
                            }
                        }

                        // The bar that sends bullet comments.
                        Flex {
                            axis: if wide { Axis::row } else { Axis::column }
                            width: fill
                            gap: 10dp
                            padding: EdgeInsets::axes(inline: 12dp, block: 8dp)
                            corner_radius: 8dp
                            background: theme.colors.surface
                            align: if wide { Align::center } else { Align::stretch }
                            Row {
                                gap: 10dp
                                align: Align::center
                                Text("{count(1200 + episode.id * 317)} watching · {clock(position as I64)} / {clock(length)}") {
                                    font_size: 13sp
                                    color: theme.colors.muted
                                }
                                Row { width: fill }
                                Toggle("Bullets") { bind checked <=> danmaku }
                            }
                            Row {
                                width: fill
                                gap: 8dp
                                align: Align::center
                                Svg(asset("icons/bullets.svg")) {
                                    width: 20dp
                                    height: 20dp
                                    tint: Option::Some(if danmaku { PINK } else { theme.colors.muted })
                                }
                                TextInput {
                                    styles: [Field]
                                    width: fill
                                    placeholder: "Send a bullet comment…"
                                    max_length: Option::Some(60)
                                    semantics.label: "Bullet comment"
                                    bind value <=> draft
                                    on submitted { send() }
                                }
                                Button("Send") {
                                    background: PINK
                                    color: #ffffff
                                    corner_radius: 8dp
                                    padding: EdgeInsets::axes(inline: 16dp, block: 8dp)
                                    enabled: draft.trim() != ""
                                    on click { send() }
                                }
                            }
                        }

                        // The playback bar.
                        Wrap {
                            width: fill
                            gap: 10dp
                            row_gap: 10dp
                            align: Align::center
                            Row {
                                gap: 2dp
                                align: Align::center
                                Tool { icon: asset("icons/previous.svg"); label: "Previous episode"; on pressed { step_episode(-1) } }
                                Tool { icon: asset("icons/back.svg"); label: "Back 10 seconds"; on pressed { skip -= 1 } }
                                Tool { icon: asset("icons/forward.svg"); label: "Forward 10 seconds"; on pressed { skip += 1 } }
                                Tool { icon: asset("icons/next.svg"); label: "Next episode"; on pressed { step_episode(1) } }
                            }
                            SegmentedControl {
                                bind selected <=> speed
                                semantics.label: "Speed"
                                Text("0.5×")
                                Text("0.75×")
                                Text("1×")
                                Text("1.25×")
                                Text("1.5×")
                                Text("2×")
                            }
                            Toggle("Loop") { bind checked <=> looping }
                            Toggle("Autoplay") { bind checked <=> autoplay }
                        }

                        // Likes, coins, favorites and share.
                        Row {
                            width: fill
                            gap: 8dp
                            padding: EdgeInsets { top: 4dp, bottom: 4dp }
                            border: Border { width: 1dp, color: theme.colors.outline }
                            corner_radius: 8dp
                            Action {
                                icon: asset("icons/like.svg")
                                text: count(12400 + episode.id * 811 + if liked { 1 } else { 0 })
                                label: if liked { "Unlike" } else { "Like" }
                                lit: liked
                                on pressed { liked = !liked }
                            }
                            Action {
                                icon: asset("icons/coin.svg")
                                text: count(3021 + episode.id * 97 + coins)
                                label: "Give a coin"
                                lit: coins > 0
                                on pressed { coin() }
                            }
                            Action {
                                icon: asset("icons/star.svg")
                                text: count(8210 + episode.id * 233 + if faved { 1 } else { 0 })
                                label: if faved { "Remove from favorites" } else { "Add to favorites" }
                                lit: faved
                                on pressed {
                                    faved = !faved
                                    say(if faved { "Added to favorites" } else { "Removed from favorites" })
                                }
                            }
                            Action {
                                icon: asset("icons/share.svg")
                                text: "Share"
                                label: "Copy the link"
                                on pressed { share() }
                            }
                        }

                        Card {
                            Text("A night of open movies: short films made in the open with free software, their sources, assets and renders free for anyone to watch, study and remix. Episodes stream over HLS or plain MP4, straight through the platform's own player; the last one plays with no network at all.") {
                                width: fill
                                font_size: 14sp
                                soft_wrap: true
                                line_height: Option::Some(1.5em)
                            }
                            Wrap {
                                width: fill
                                gap: 8dp
                                row_gap: 8dp
                                Chip { label: "#animation" }
                                Chip { label: "#openmovie" }
                                Chip { label: "#blender" }
                                Chip { label: "#hls" }
                                Chip { label: "#viso" }
                            }
                        }

                        Card {
                            title: "Comments"
                            note: "{comments.len()}"
                            Row {
                                width: fill
                                gap: 10dp
                                align: Align::center
                                Avatar { name: "You"; width: 40dp; height: 40dp; tint: Option::Some(BLUE) }
                                TextInput {
                                    styles: [Field]
                                    width: fill
                                    placeholder: "Leave a friendly comment"
                                    semantics.label: "Comment"
                                    bind value <=> comment
                                    on submitted { post() }
                                }
                                Button("Post") {
                                    background: PINK
                                    color: #ffffff
                                    corner_radius: 8dp
                                    padding: EdgeInsets::axes(inline: 16dp, block: 8dp)
                                    enabled: comment.trim() != ""
                                    on click { post() }
                                }
                            }
                            for r in comments key r.id {
                                RemarkRow { remark: r; on liked({ id }) { like_remark(id) } }
                            }
                        }
                    }

                    // The side column.
                    Column {
                        width: if wide { Sizing::fixed(360dp) } else { Sizing::fill { weight: 1.0 } }
                        gap: 16dp

                        Card {
                            Row {
                                width: fill
                                gap: 12dp
                                align: Align::center
                                Avatar { name: "Open Movie Club"; width: 48dp; height: 48dp; tint: Option::Some(PINK) }
                                Column {
                                    width: fill
                                    gap: 3dp
                                    Text("Open Movie Club") { font_size: 15sp; font_weight: FontWeight::semibold; color: PINK }
                                    Text("{count(if followed { 1204331 } else { 1204330 })} followers · 86 videos") { font_size: 12sp; color: theme.colors.muted }
                                }
                                Button(if followed { "Following" } else { "+ Follow" }) {
                                    background: if followed { theme.colors.background } else { PINK }
                                    color: if followed { theme.colors.muted } else { #ffffff }
                                    corner_radius: 8dp
                                    padding: EdgeInsets::axes(inline: 14dp, block: 7dp)
                                    on click { followed = !followed }
                                }
                            }
                        }

                        Card {
                            title: "Episodes"
                            note: if number > 0 { "{number}/{list.len()}" } else { "{list.len()}" }
                            tools {
                                Toggle("Autoplay") { bind checked <=> autoplay }
                            }
                            Column {
                                width: fill
                                gap: 2dp
                                for (i, e) in list.enumerate() key e.id {
                                    EpisodeRow {
                                        episode: e
                                        number: i + 1
                                        current: e.id == current
                                        on chosen({ id }) { play_episode(id) }
                                    }
                                }
                            }
                        }

                        Card {
                            title: "Open a video"
                            Text("A link — MP4, WebM, an HLS .m3u8 — or a path on this device.") {
                                width: fill
                                font_size: 13sp
                                color: theme.colors.muted
                                soft_wrap: true
                            }
                            Row {
                                width: fill
                                gap: 8dp
                                align: Align::center
                                TextInput {
                                    styles: [Field]
                                    width: fill
                                    placeholder: "https://…/video.m3u8"
                                    input: InputKind::url
                                    semantics.label: "Video link"
                                    bind value <=> link
                                    on submitted {
                                        open(link, file_name(link))
                                        link = ""
                                    }
                                }
                                Button("Play") {
                                    corner_radius: 8dp
                                    padding: EdgeInsets::axes(inline: 14dp, block: 8dp)
                                    enabled: link.trim() != ""
                                    on click {
                                        open(link, file_name(link))
                                        link = ""
                                    }
                                }
                            }
                            Row {
                                width: fill
                                gap: 10dp
                                align: Align::center
                                Button("Choose a file…") {
                                    corner_radius: 8dp
                                    padding: EdgeInsets::axes(inline: 14dp, block: 8dp)
                                    on click { choose_file() }
                                }
                                Text("or drop one on the player") { font_size: 13sp; color: theme.colors.muted }
                            }
                            if current == LOCAL {
                                Text("Playing {local_title}") {
                                    width: fill
                                    font_size: 13sp
                                    color: PINK
                                    max_lines: Option::Some(2)
                                    overflow: TextOverflow::ellipsis
                                    soft_wrap: true
                                }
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
                    margin: EdgeInsets { top: 72dp }
                    padding: EdgeInsets::axes(inline: 16dp, block: 10dp)
                    corner_radius: 20dp
                    background: #222529e6
                    semantics.live: LiveRegion::polite
                    Text(notice) { color: #ffffff; font_size: 14sp }
                }
            }
        }
    }
}

// The episode's bullet comments with the user's own among them, in order.
fn all_bullets(theirs: List<Bullet>, mine: List<Bullet>) -> List<Bullet> {
    if mine.is_empty() { return theirs }
    let mut out: List<Bullet> = theirs
    for b in mine { out.push(b) }
    out
}

// The title of the episode after `id`.
fn next_title(list: List<Episode>, id: I64) -> String {
    match list.get(index_of(list, id) + 1) {
        Option::Some(e) => e.title
        Option::None => ""
    }
}
