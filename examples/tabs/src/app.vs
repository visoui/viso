import viso::appearance::{prefer_light, prefer_dark, set_window_material, set_window_blur, WindowMaterial}

// A window that draws its own title bar: tabs beside the system's window
// buttons, a toolbar and a page under them, over a tint the desktop shows
// through. Tabs open, close, pin, reorder by dragging and take a color;
// every menu is the app's own.

// One tab: its title, the letter and color of its badge, and whether it is
// pinned to the start of the strip.
@derive(Eq)
record Tab {
    id: I64
    title: String
    glyph: String
    color: Color
    pinned: Bool
}

// The menu showing: none, a tab's, the strip's or the page's.
@derive(Eq)
enum Menu { none; tab; strip; page }

// The strip's height, a tab's, a pinned tab's width and the new-tab
// button's.
const STRIP: Dp = 36dp
const TAB_HEIGHT: Dp = 31dp
// What a tab's label keeps under it, so it sits level with the system's
// window buttons.
const LIFT: Dp = 6dp
const PINNED: F64 = 44.0
const NEW_TAB: F64 = 36.0
// What the strip keeps beside the tabs: the system's buttons on macOS and
// a band that drags the window.
const KEPT: F64 = 170.0
const MENU_WIDTH: F64 = 236.0

// The colors a tab or the window takes.
const COLORS: List<Color> = [#5b8cff, #ff8a3d, #a66bff, #2fbf71, #ff5c8a, #f2c230, #26b5c9, #8d96a8]
const TINTS: List<Color> = [#1d2028, #10243a, #2a1830, #13281f, #2b2118, #eef0f4, #f6ede3, #e7eef8]

fn starter() -> List<Tab> {
    [
        Tab { id: 1, title: "Calendar", glyph: "C", color: #ff5c8a, pinned: true },
        Tab { id: 2, title: "Music", glyph: "M", color: #a66bff, pinned: true },
        Tab { id: 3, title: "Appearance", glyph: "A", color: #5b8cff, pinned: false },
        Tab { id: 4, title: "Inbox", glyph: "I", color: #ff8a3d, pinned: false },
        Tab { id: 5, title: "Design review", glyph: "D", color: #2fbf71, pinned: false },
        Tab { id: 6, title: "Release notes", glyph: "R", color: #26b5c9, pinned: false },
    ]
}

// Where the tab `id` is in `tabs`, or -1.
fn index_of(tabs: List<Tab>, id: I64) -> I64 {
    let mut at = -1
    for (i, t) in tabs.enumerate() {
        if t.id == id { at = i }
    }
    at
}

fn pinned_count(tabs: List<Tab>) -> I64 {
    let mut n = 0
    for t in tabs {
        if t.pinned { n += 1 }
    }
    n
}

// The tab `id`, or the first.
fn tab_of(tabs: List<Tab>, id: I64) -> Tab {
    let at = index_of(tabs, id)
    match tabs.get(if at < 0 { 0 } else { at }) {
        Option::Some(t) => t
        Option::None => Tab { id: 0, title: "New Tab", glyph: "N", color: #5b8cff, pinned: false }
    }
}

// An unpinned tab's width: the room left shared among them, kept between a
// narrow and a wide tab.
fn tab_width(window: Dp, tabs: List<Tab>, compact: Bool) -> F64 {
    let pinned = pinned_count(tabs)
    let open = tabs.len() - pinned
    let room = window / 1dp - KEPT - NEW_TAB - pinned as F64 * PINNED
    let widest = if compact { 150.0 } else { 232.0 }
    if open <= 0 { widest } else {
        let each = room / open as F64
        if each > widest { widest } else if each < 64.0 { 64.0 } else { each }
    }
}

fn summary(open: I64, pinned: I64, closed: I64) -> String {
    "{open} tabs open, {pinned} pinned, {closed} closed"
}

fn percent(of: F32) -> String {
    "{(of * 100.0) as I64}%"
}

fn points(n: F32) -> String {
    "{n as I64}dp"
}

fn address(title: String) -> String {
    "viso://{title.to_lowercase()}"
}

// Two crossed strokes: a close mark that needs no glyph.
component Cross {
    input ink: Color
    input size: Dp = 9dp

    view {
        Stack {
            width: size
            height: size
            content_align: Alignment2D::center
            Column { width: size; height: 1.5dp; corner_radius: 1dp; background: ink; rotation: 45deg }
            Column { width: size; height: 1.5dp; corner_radius: 1dp; background: ink; rotation: -45deg }
        }
    }
}

// A plus of two strokes.
component Plus {
    input ink: Color

    view {
        Stack {
            width: 12dp
            height: 12dp
            content_align: Alignment2D::center
            Column { width: 12dp; height: 1.5dp; corner_radius: 1dp; background: ink }
            Column { width: 1.5dp; height: 12dp; corner_radius: 1dp; background: ink }
        }
    }
}

// A tab's badge: its letter on its color.
component Badge {
    input glyph: String
    input color: Color

    view {
        Stack {
            width: 18dp
            height: 18dp
            corner_radius: 5dp
            background: color
            content_align: Alignment2D::center
            Text(glyph) { font_size: 11sp; font_weight: FontWeight::bold; color: #ffffff }
        }
    }
}

// One tab of the strip. The active tab takes the page's color and joins the
// toolbar under it; the others show the window through.
component TabChip {
    input tab: Tab
    input width: Dp
    input active: Bool
    input hovered: Bool
    input closable: Bool
    input shift: Dp
    input surface: Color
    input hover: Color
    input ink: Color
    input muted: Color
    input accent: Color
    input radius: Dp
    event chose()
    event closed()
    event entered()
    event left()
    event menu()

    view {
        Stack {
            width: width
            height: TAB_HEIGHT
            translate: Offset { x: shift, y: 0dp }
            cursor: Cursor::default
            focusable: true
            semantics.role: Role::tab
            semantics.label: tab.title
            on hover_enter { emit entered() }
            on hover_leave { emit left() }
            on pointer_down(e) {
                match e.button {
                    PointerButton::primary => { emit chose() }
                    PointerButton::secondary => { emit menu() }
                    PointerButton::middle => { if !tab.pinned { emit closed() } }
                }
            }
            on click { emit chose() }

            // The tab's body: rounded on top, and when it is the shown tab
            // running square into the toolbar, its lower corners clipped off.
            Column {
                width: fill
                height: fill
                clip: active
                Column {
                    width: fill
                    height: if active { TAB_HEIGHT + radius } else { TAB_HEIGHT }
                    corner_radius: radius
                    background: if active { surface } else if hovered { hover } else { #00000000 }
                }
            }
            Row {
                width: fill
                height: fill
                padding: EdgeInsets { start: if tab.pinned { 0dp } else { 10dp }, end: if tab.pinned { 0dp } else { 6dp }, bottom: LIFT }
                gap: 8dp
                align: Align::center
                justify: if tab.pinned { Justify::center } else { Justify::start }
                Badge { glyph: tab.glyph; color: tab.color }
                if !tab.pinned {
                    Text(tab.title) {
                        width: fill
                        font_size: 13sp
                        color: if active { ink } else { muted }
                        max_lines: Option::Some(1)
                        overflow: TextOverflow::ellipsis
                    }
                    if closable {
                        Stack {
                            width: 20dp
                            height: 20dp
                            corner_radius: 10dp
                            content_align: Alignment2D::center
                            cursor: Cursor::pointer
                            styles: [Lit]
                            semantics.role: Role::button
                            focusable: true
                            semantics.label: "Close tab"
                            on pointer_down(e) { e.stop_propagation() }
                            on click(e) { e.stop_propagation(); emit closed() }
                            Cross { ink: muted }
                        }
                    }
                }
            }
        }
    }
}

style Lit for Stack {
    when hover {
        background: #8080803a
    }
    when pressed {
        background: #80808060
    }
}

style LitRow for Row {
    when hover {
        background: #8080802e
    }
    when pressed {
        background: #80808050
    }
}

// A round button of the toolbar.
component RoundButton {
    input label: String
    input enabled: Bool = true
    event pressed()

    view {
        Stack {
            width: 30dp
            height: 30dp
            corner_radius: 15dp
            content_align: Alignment2D::center
            cursor: Cursor::pointer
            focusable: true
            enabled: enabled
            opacity: if enabled { 1.0 } else { 0.35 }
            styles: [Lit]
            semantics.role: Role::button
            semantics.label: label
            on click { emit pressed() }
            slot
        }
    }
}

// A line of a menu: its label and, on the right, its shortcut.
component MenuLine {
    input label: String
    input shortcut: String = ""
    input ink: Color
    input muted: Color
    input enabled: Bool = true
    input danger: Bool = false
    event picked()

    view {
        Row {
            width: fill
            height: 28dp
            padding: EdgeInsets { start: 10dp, end: 10dp }
            corner_radius: 6dp
            align: Align::center
            gap: 10dp
            enabled: enabled
            opacity: if enabled { 1.0 } else { 0.4 }
            cursor: Cursor::pointer
            focusable: true
            styles: [LitRow]
            semantics.role: Role::menu_item
            semantics.label: label
            on click { emit picked() }
            Text(label) { width: fill; font_size: 13sp; color: if danger { #ff6b6b } else { ink } }
            Text(shortcut) { font_size: 12sp; color: muted }
        }
    }
}

component MenuRule {
    input color: Color

    view {
        Column { width: fill; height: 1dp; margin: EdgeInsets { top: 4dp, bottom: 4dp }; background: color }
    }
}

// A round swatch of `color`, ringed when it is the one chosen.
component Swatch {
    input color: Color
    input chosen: Bool
    input ring: Color
    input size: Dp = 22dp
    event picked()

    view {
        Stack {
            width: size
            height: size
            corner_radius: 99dp
            background: color
            border: Border { width: if chosen { 2dp } else { 1dp }, color: if chosen { ring } else { #8080804d } }
            cursor: Cursor::pointer
            focusable: true
            semantics.role: Role::button
            semantics.label: "Color"
            on click { emit picked() }
        }
    }
}

// A card of the page: a title over what it holds.
component Card {
    input title: String
    input caption: String = ""
    input background: Color
    input ink: Color
    input muted: Color
    input outline: Color
    input radius: Dp

    view {
        Column {
            width: fill
            padding: 20dp
            gap: 14dp
            corner_radius: radius
            background: background
            border: Border { width: 1dp, color: outline }
            Column {
                gap: 4dp
                Text(title) { font_size: 15sp; font_weight: FontWeight::semibold }
                if caption != "" {
                    Text(caption) { font_size: 12sp; color: muted; soft_wrap: true; width: fill }
                }
            }
            slot
        }
    }
}

// A label beside what it sets.
component Setting {
    input label: String
    input ink: Color

    view {
        Row {
            width: fill
            gap: 14dp
            align: Align::center
            Text(label) { width: 150dp; font_size: 13sp }
            slot
        }
    }
}

component Hint {
    input keys: String
    input does: String
    input ink: Color
    input muted: Color
    input outline: Color

    view {
        Row {
            gap: 10dp
            align: Align::center
            Row {
                padding: EdgeInsets { start: 7dp, end: 7dp, top: 2dp, bottom: 2dp }
                corner_radius: 5dp
                border: Border { width: 1dp, color: outline }
                Text(keys) { font_size: 12sp }
            }
            Text(does) { font_size: 13sp; color: muted }
        }
    }
}

export component TabsWindow {
    state tabs: List<Tab> = starter()
    state active: I64 = 3
    state next_id: I64 = 7
    state closed: List<Tab> = []
    state hovered: I64 = -1

    // The window: its tint, how much of it covers the desktop, light or
    // dark, the accent and the corners.
    state tint: Color = #1d2028
    state glass: F32 = 0.65
    state scheme: U32 = 0
    // What shows behind the window: the desktop blurred (0), as it is (1),
    // or nothing but the window's own color (2).
    state behind: U32 = 0
    // How far the desktop behind is blurred, in points: the system's own 30
    // at first.
    state blur: F32 = 30.0
    state accent: Color = #5b8cff
    state corners: F32 = 9.0
    state close_always = false
    state compact = false
    state custom_tint = false

    // The menu showing, where, and the tab it is for.
    state menu: Menu = Menu::none
    state menu_x: F64 = 0.0
    state menu_y: F64 = 0.0
    state menu_tab: I64 = -1

    // The tab pressed, the tab being dragged, where along the strip its
    // place starts and how far it is from it.
    state grabbed: I64 = -1
    state dragging: I64 = -1
    state drag_from: F64 = 0.0
    state drag_by: F64 = 0.0

    computed light: Bool = scheme == 1
    computed ink: Color = if light { #1b1f27 } else { #eef1f6 }
    computed muted: Color = if light { #5d6573 } else { #9aa3b2 }
    computed surface: Color = if light { #ffffff2e } else { #ffffff07 }
    computed hover: Color = if light { #0000000a } else { #ffffff06 }
    computed card: Color = if light { #ffffff52 } else { #ffffff05 }
    computed outline: Color = if light { #00000014 } else { #ffffff0c }
    computed popup: Color = if light { #fbfbfdf2 } else { #262a33f2 }
    computed current: Tab = tab_of(tabs, active)
    // A secondary press on a tab reaches the tab, which names itself, and
    // then the strip, which opens its menu: a strip menu with a tab named is
    // that tab's.
    computed shown: Menu = if menu == Menu::strip && menu_tab >= 0 { Menu::tab } else { menu }
    computed pins: I64 = pinned_count(tabs)
    computed width: F64 = tab_width(env.window.logical_size.width, tabs, compact)

    // Opens a tab after `at` and shows it.
    action open_after(at: I64, title: String, glyph: String) {
        let color = match COLORS.get(next_id % COLORS.len()) {
            Option::Some(c) => c
            Option::None => accent
        }
        let place = if at < pins { pins } else { at + 1 }
        tabs.insert(if place > tabs.len() { tabs.len() } else { place }, Tab { id: next_id, title: title, glyph: glyph, color: color, pinned: false })
        active = next_id
        next_id += 1
    }

    action new_tab() {
        open_after(tabs.len() - 1, "New Tab", "N")
    }

    // Closes the tab `id`, showing its neighbor if it was shown; the last
    // tab gives way to a new one.
    action close(id: I64) {
        let at = index_of(tabs, id)
        if at < 0 { return }
        let gone = tabs.remove(at)
        closed.push(gone)
        if tabs.is_empty() {
            open_after(0, "New Tab", "N")
        } else if active == id {
            let next = if at < tabs.len() { at } else { tabs.len() - 1 }
            match tabs.get(next) {
                Option::Some(t) => { active = t.id }
                Option::None => {}
            }
        }
        if hovered == id { hovered = -1 }
    }

    action reopen() {
        match closed.pop() {
            Option::Some(t) => {
                let place = if t.pinned { pins } else { tabs.len() }
                tabs.insert(place, t)
                active = t.id
            }
            Option::None => {}
        }
    }

    // Pins the tab `id` after the pinned ones, or unpins it to just after
    // them.
    action set_pinned(id: I64, pin: Bool) {
        let at = index_of(tabs, id)
        if at < 0 { return }
        let tab = tabs.remove(at)
        let place = pinned_count(tabs)
        tabs.insert(place, Tab { pinned: pin, ..tab })
    }

    action duplicate(id: I64) {
        let at = index_of(tabs, id)
        if at < 0 { return }
        let tab = tab_of(tabs, id)
        let place = if tab.pinned { pins } else { at + 1 }
        tabs.insert(place, Tab { id: next_id, pinned: false, ..tab })
        active = next_id
        next_id += 1
    }

    action recolor(id: I64, color: Color) {
        let at = index_of(tabs, id)
        if at >= 0 { tabs[at].color = color }
    }

    action rename(id: I64, title: String) {
        let at = index_of(tabs, id)
        if at >= 0 { tabs[at].title = title }
    }

    action close_others(id: I64) {
        let mut gone: List<Tab> = []
        for t in tabs {
            if t.id != id && !t.pinned { gone.push(t) }
        }
        for t in gone { closed.push(t) }
        tabs.retain(|t| t.id == id || t.pinned)
        active = id
    }

    action close_right(id: I64) {
        let at = index_of(tabs, id)
        if at < 0 { return }
        while tabs.len() > at + 1 {
            closed.push(tabs.remove(at + 1))
        }
        if index_of(tabs, active) < 0 { active = id }
    }

    // Shows the next tab after the shown one, `by` places along, round.
    action cycle(by: I64) {
        let n = tabs.len()
        let at = index_of(tabs, active)
        match tabs.get(((at + by) % n + n) % n) {
            Option::Some(t) => { active = t.id }
            Option::None => {}
        }
    }

    // The pointer dragging a tab is `x` along the strip: the tab follows
    // it, and past half a neighbor's width it trades places with it, within
    // its own group.
    action drag(x: F64) {
        let at = index_of(tabs, dragging)
        if at < 0 { return }
        let tab = tab_of(tabs, dragging)
        let step = if tab.pinned { PINNED } else { width }
        drag_by = x - drag_from
        if drag_by > step / 2.0 && at + 1 < tabs.len() {
            match tabs.get(at + 1) {
                Option::Some(next) => {
                    if next.pinned == tab.pinned {
                        let moved = tabs.remove(at)
                        tabs.insert(at + 1, moved)
                        drag_from += step
                        drag_by -= step
                    }
                }
                Option::None => {}
            }
        } else if drag_by < -step / 2.0 && at > 0 {
            match tabs.get(at - 1) {
                Option::Some(prev) => {
                    if prev.pinned == tab.pinned {
                        let moved = tabs.remove(at)
                        tabs.insert(at - 1, moved)
                        drag_from -= step
                        drag_by += step
                    }
                }
                Option::None => {}
            }
        }
    }

    action hide() {
        menu = Menu::none
        menu_tab = -1
    }

    action set_scheme(to: U32) {
        scheme = to
        tint = if to == 1 { #eef0f4 } else { #1d2028 }
    }

    // The system draws the window's buttons in the scheme chosen too.
    effect appearance when (scheme) {
        transaction { if scheme == 1 { prefer_light() } else { prefer_dark() } }
    }

    effect material when (behind) {
        transaction {
            set_window_material(match behind {
                1 => WindowMaterial::transparent,
                2 => WindowMaterial::none,
                _ => WindowMaterial::blur,
            })
        }
    }

    effect blurring when (blur) {
        transaction { set_window_blur(blur) }
    }

    action reset_window() {
        set_scheme(0)
        behind = 0
        blur = 30.0
        glass = 0.65
        accent = #5b8cff
        corners = 9.0
    }

    // Shows `kind`'s menu at the pointer, kept inside the window.
    action show_menu(kind: Menu, x: Dp, y: Dp, window: SizeDp) {
        let w = window.width / 1dp
        let h = window.height / 1dp
        let rows = match kind {
            Menu::tab => 360.0
            Menu::strip => 130.0
            _ => 280.0
        }
        let left = x / 1dp
        let top = y / 1dp
        menu_x = if left + MENU_WIDTH + 8.0 > w { w - MENU_WIDTH - 8.0 } else { left }
        menu_y = if top + rows + 8.0 > h { h - rows - 8.0 } else { top }
        menu = kind
    }

    view {
        Stack {
            width: fill
            height: fill

            // The window's tint, as much of it as covers the desktop.
            Column { width: fill; height: fill; background: tint; opacity: glass }

            Column {
                width: fill
                height: fill

                // The strip: room for the system's buttons, the tabs, the
                // new-tab button and a band that drags the window.
                Row {
                    width: fill
                    height: STRIP
                    padding: EdgeInsets { start: 8dp, end: 8dp }
                    align: Align::end
                    gap: 2dp
                    semantics.role: Role::tab_list
                    semantics.label: "Tabs"
                    // Focused, the arrows move between tabs and Delete
                    // closes the one shown.
                    focusable: true
                    on key_down(e) {
                        match e.key {
                            Key::arrow_right => { cycle(1) }
                            Key::arrow_left => { cycle(-1) }
                            Key::delete => { close(active) }
                            _ => {}
                        }
                    }
                    // Enter or Space on the focused strip opens its menu.
                    on click(e) {
                        match e.position {
                            Option::None => { show_menu(Menu::strip, 96dp, STRIP, env.window.logical_size) }
                            Option::Some(_) => {}
                        }
                    }
                    // A tab pressed and moved drags along the strip: the
                    // strip hears the drag, in its own coordinates.
                    on drag_start(e) {
                        let at = index_of(tabs, grabbed)
                        if at >= 0 {
                            dragging = grabbed
                            drag_from = e.position.x / 1dp - drag_by
                            drag_by = 0.0
                        }
                    }
                    on drag_move(e) { drag(e.position.x / 1dp) }
                    on drag_end { dragging = -1; grabbed = -1; drag_by = 0.0 }
                    on pointer_up { grabbed = -1 }
                    on pointer_down(e) {
                        match e.button {
                            PointerButton::secondary => { show_menu(Menu::strip, e.position.x, e.position.y, env.window.logical_size) }
                            _ => {}
                        }
                    }
                    SystemButtonsRoom { height: fill }
                    Column { width: 6dp }
                    for tab in tabs key tab.id {
                        TabChip {
                            tab: tab
                            width: (if tab.pinned { PINNED } else { width }) as F32 * 1dp
                            active: tab.id == active
                            hovered: tab.id == hovered
                            closable: close_always || tab.id == active || tab.id == hovered
                            shift: (if tab.id == dragging { drag_by } else { 0.0 }) as F32 * 1dp
                            surface: surface
                            hover: hover
                            ink: ink
                            muted: muted
                            accent: accent
                            radius: corners as F32 * 1dp
                            on chose { active = tab.id; grabbed = tab.id; hide() }
                            on closed { close(tab.id) }
                            on entered { hovered = tab.id }
                            on left { if hovered == tab.id { hovered = -1 } }
                            on menu { menu_tab = tab.id }
                        }
                    }
                    Stack {
                        width: NEW_TAB as F32 * 1dp
                        height: TAB_HEIGHT
                        padding: EdgeInsets { bottom: LIFT }
                        content_align: Alignment2D::center
                        Stack {
                            width: 28dp
                            height: 28dp
                            corner_radius: 14dp
                            content_align: Alignment2D::center
                            cursor: Cursor::pointer
                            focusable: true
                            styles: [Lit]
                            semantics.role: Role::button
                            semantics.label: "New tab"
                            on click { new_tab() }
                            Plus { ink: muted }
                        }
                    }
                    // Empty strip: a press drags the window, a double
                    // click zooms it, a secondary click opens the strip's
                    // menu.
                    WindowDragArea { width: fill; height: fill }
                }

                // The toolbar, of the shown tab's color.
                Row {
                    width: fill
                    height: 44dp
                    padding: EdgeInsets { start: 10dp, end: 10dp }
                    gap: 6dp
                    align: Align::center
                    background: surface
                    RoundButton { label: "Back"; enabled: false; Text("<") { font_size: 15sp } }
                    RoundButton { label: "Forward"; enabled: false; Text(">") { font_size: 15sp } }
                    RoundButton { label: "Reload"; Text("R") { font_size: 13sp } }
                    Row {
                        width: fill
                        height: 30dp
                        padding: EdgeInsets { start: 12dp, end: 12dp }
                        corner_radius: 15dp
                        gap: 8dp
                        align: Align::center
                        background: hover
                        border: Border { width: 1dp, color: outline }
                        Badge { glyph: current.glyph; color: current.color }
                        Text(address(current.title)) { width: fill; font_size: 13sp; color: muted; max_lines: Option::Some(1); overflow: TextOverflow::ellipsis }
                    }
                    RoundButton {
                        label: "Menu"
                        on pressed { show_menu(Menu::page, (env.window.logical_size.width / 1dp - MENU_WIDTH - 12.0) as F32 * 1dp, 84dp, env.window.logical_size) }
                        Column {
                            gap: 3dp
                            align: Align::center
                            Column { width: 3dp; height: 3dp; corner_radius: 2dp; background: ink }
                            Column { width: 3dp; height: 3dp; corner_radius: 2dp; background: ink }
                            Column { width: 3dp; height: 3dp; corner_radius: 2dp; background: ink }
                        }
                    }
                }
                Column { width: fill; height: 1dp; background: outline }

                // The page, of the same color.
                Scroll {
                    width: fill
                    height: fill
                    background: surface
                    on pointer_down(e) {
                        match e.button {
                            PointerButton::secondary => { show_menu(Menu::page, e.position.x, (e.position.y / 1dp + STRIP / 1dp + 45.0) as F32 * 1dp, env.window.logical_size) }
                            _ => {}
                        }
                    }
                    Column {
                        width: fill
                        padding: EdgeInsets { start: 32dp, end: 32dp, top: 28dp, bottom: 40dp }
                        gap: 18dp
                        align: Align::center
                        Column {
                            width: fill
                            max_width: Option::Some(760dp)
                            gap: 18dp

                            Row {
                                gap: 14dp
                                align: Align::center
                                Stack {
                                    width: 44dp
                                    height: 44dp
                                    corner_radius: 12dp
                                    background: current.color
                                    content_align: Alignment2D::center
                                    shadow: Shadow { y: 4dp, blur: 16dp, color: #00000033 }
                                    Text(current.glyph) { font_size: 20sp; font_weight: FontWeight::bold; color: #ffffff }
                                }
                                Column {
                                    gap: 2dp
                                    Text(current.title) { font_size: 24sp; font_weight: FontWeight::bold; color: ink; semantics.role: Role::heading; semantics.heading_level: Option::Some(1) }
                                    Text(summary(tabs.len(), pins, closed.len())) { font_size: 13sp; color: muted }
                                }
                            }

                            Card {
                                title: "This tab"
                                caption: "Rename it, give it a color, pin it to the start of the strip."
                                background: card; ink: ink; muted: muted; outline: outline
                                radius: (corners + 4.0) as F32 * 1dp
                                Setting {
                                    label: "Title"; ink: ink
                                    TextInput {
                                        width: fill
                                        value: current.title
                                        placeholder: "Tab title"
                                        padding: EdgeInsets { start: 10dp, end: 10dp, top: 7dp, bottom: 7dp }
                                        corner_radius: 8dp
                                        background: hover
                                        border: Border { width: 1dp, color: outline }
                                        semantics.label: "Tab title"
                                        on changed(e) { rename(active, e.value) }
                                    }
                                }
                                Setting {
                                    label: "Color"; ink: ink
                                    Row {
                                        gap: 8dp
                                        for (i, c) in COLORS.enumerate() key i {
                                            Swatch { color: c; chosen: c == current.color; ring: ink; on picked { recolor(active, c) } }
                                        }
                                    }
                                }
                                Setting {
                                    label: "Pinned"; ink: ink
                                    Toggle {
                                        checked: current.pinned
                                        semantics.label: "Pinned"
                                        on changed(e) { set_pinned(active, e.value) }
                                    }
                                }
                            }

                            Card {
                                title: "Window"
                                caption: "The window is a tint over the desktop: the less of it there is, the more of the desktop shows through."
                                background: card; ink: ink; muted: muted; outline: outline
                                radius: (corners + 4.0) as F32 * 1dp
                                Setting {
                                    label: "Appearance"; ink: ink
                                    SegmentedControl {
                                        width: 220dp
                                        tint: Option::Some(ink)
                                        semantics.label: "Appearance"
                                        selected: scheme
                                        on selected_changed(e) { set_scheme(e.value) }
                                        Text("Dark") { color: ink }
                                        Text("Light") { color: ink }
                                    }
                                }
                                Setting {
                                    label: "Behind"; ink: ink
                                    SegmentedControl {
                                        width: 300dp
                                        tint: Option::Some(ink)
                                        semantics.label: "Behind the window"
                                        bind selected <=> behind
                                        Text("Blurred") { color: ink }
                                        Text("Clear") { color: ink }
                                        Text("Solid") { color: ink }
                                    }
                                }
                                if behind == 0 {
                                    Setting {
                                        label: "Blur"; ink: ink
                                        Slider { width: fill; min: 0.0; max: 80.0; semantics.label: "Desktop blur"; bind value <=> blur; tint: Option::Some(accent) }
                                        Text(points(blur)) { width: 44dp; font_size: 13sp; color: muted }
                                    }
                                }
                                Setting {
                                    label: "Tint"; ink: ink
                                    Row {
                                        gap: 8dp
                                        for (i, c) in TINTS.enumerate() key i {
                                            Swatch { color: c; chosen: c == tint; ring: accent; on picked { tint = c } }
                                        }
                                    }
                                }
                                Setting {
                                    label: "Any tint"; ink: ink
                                    Toggle("Pick a color of my own") { bind checked <=> custom_tint }
                                }
                                if custom_tint {
                                    Row {
                                        padding: EdgeInsets { start: 164dp }
                                        ColorPicker { label: "Window tint"; alpha: false; bind value <=> tint }
                                    }
                                }
                                Setting {
                                    label: "Opacity"; ink: ink
                                    Slider { width: fill; min: 0.0; max: 1.0; semantics.label: "Window opacity"; bind value <=> glass; tint: Option::Some(accent) }
                                    Text(percent(glass)) { width: 44dp; font_size: 13sp; color: muted }
                                }
                                Setting {
                                    label: "Accent"; ink: ink
                                    Row {
                                        gap: 8dp
                                        for (i, c) in COLORS.enumerate() key i {
                                            Swatch { color: c; chosen: c == accent; ring: ink; on picked { accent = c } }
                                        }
                                    }
                                }
                            }

                            Card {
                                title: "Tab strip"
                                background: card; ink: ink; muted: muted; outline: outline
                                radius: (corners + 4.0) as F32 * 1dp
                                Setting {
                                    label: "Corners"; ink: ink
                                    Slider { width: fill; min: 0.0; max: 16.0; semantics.label: "Tab corners"; bind value <=> corners; tint: Option::Some(accent) }
                                    Text(points(corners)) { width: 44dp; font_size: 13sp; color: muted }
                                }
                                Setting {
                                    label: "Close buttons"; ink: ink
                                    Toggle("On every tab") { bind checked <=> close_always }
                                }
                                Setting {
                                    label: "Compact tabs"; ink: ink
                                    Toggle("Narrower tabs") { bind checked <=> compact }
                                }
                                Row {
                                    gap: 10dp
                                    Button("New tab") { on click { new_tab() } }
                                    Button("Reopen closed tab") { enabled: !closed.is_empty(); on click { reopen() } }
                                    Button("Reset window") { on click { reset_window() } }
                                }
                            }

                            Card {
                                title: "Try"
                                background: card; ink: ink; muted: muted; outline: outline
                                radius: (corners + 4.0) as F32 * 1dp
                                Hint { keys: "Drag a tab"; does: "move it along the strip"; ink: ink; muted: muted; outline: outline }
                                Hint { keys: "Right-click"; does: "a tab, the strip or the page for its menu"; ink: ink; muted: muted; outline: outline }
                                Hint { keys: "Middle-click"; does: "close a tab"; ink: ink; muted: muted; outline: outline }
                                Hint { keys: "Double-click"; does: "the empty strip to zoom the window"; ink: ink; muted: muted; outline: outline }
                                Hint { keys: "Cmd T  Cmd W"; does: "open and close a tab"; ink: ink; muted: muted; outline: outline }
                                Hint { keys: "Cmd Shift T"; does: "reopen the last closed tab"; ink: ink; muted: muted; outline: outline }
                                Hint { keys: "Ctrl Tab"; does: "show the next tab"; ink: ink; muted: muted; outline: outline }
                            }
                        }
                    }
                }
            }

            KeyShortcut { chord: KeyChord { key: Key::char('t'), primary: true }; scope: ShortcutScope::window; on triggered { new_tab() } }
            KeyShortcut { chord: KeyChord { key: Key::char('w'), primary: true }; scope: ShortcutScope::window; on triggered { close(active) } }
            KeyShortcut { chord: KeyChord { key: Key::char('t'), primary: true, shift: true }; scope: ShortcutScope::window; on triggered { reopen() } }
            KeyShortcut { chord: KeyChord { key: Key::tab, control: true }; scope: ShortcutScope::window; on triggered { cycle(1) } }
            KeyShortcut { chord: KeyChord { key: Key::tab, control: true, shift: true }; scope: ShortcutScope::window; on triggered { cycle(-1) } }

            // The menu showing, over everything: a press outside it closes
            // it.
            if shown != Menu::none {
                Absolute {
                    width: fill
                    height: fill
                    semantics.label: "Close menu"
                    on pointer_down { hide() }
                    KeyShortcut { chord: KeyChord { key: Key::escape }; scope: ShortcutScope::window; on triggered { hide() } }
                    Column {
                        absolute.start: menu_x as F32 * 1dp
                        absolute.top: menu_y as F32 * 1dp
                        width: MENU_WIDTH as F32 * 1dp
                        padding: 5dp
                        corner_radius: 10dp
                        background: popup
                        border: Border { width: 1dp, color: outline }
                        shadow: Shadow { y: 8dp, blur: 28dp, color: #00000055 }
                        semantics.role: Role::menu
                        on pointer_down(e) { e.stop_propagation() }
                        match shown {
                            Menu::tab => {
                                TabMenu {
                                    tab: tab_of(tabs, menu_tab)
                                    last: index_of(tabs, menu_tab) == tabs.len() - 1
                                    alone: tabs.len() - pins <= 1
                                    ink: ink; muted: muted; outline: outline
                                    on new_right { open_after(index_of(tabs, menu_tab), "New Tab", "N"); hide() }
                                    on duplicate { duplicate(menu_tab); hide() }
                                    on pin({ to }) { set_pinned(menu_tab, to); hide() }
                                    on recolor({ color }) { recolor(menu_tab, color) }
                                    on close { close(menu_tab); hide() }
                                    on close_others { close_others(menu_tab); hide() }
                                    on close_right { close_right(menu_tab); hide() }
                                }
                            }
                            Menu::strip => {
                                MenuLine { label: "New tab"; shortcut: "Cmd T"; ink: ink; muted: muted; on picked { new_tab(); hide() } }
                                MenuLine { label: "Reopen closed tab"; shortcut: "Cmd Shift T"; ink: ink; muted: muted; enabled: !closed.is_empty(); on picked { reopen(); hide() } }
                                MenuRule { color: outline }
                                MenuLine { label: "Unpin all tabs"; ink: ink; muted: muted; enabled: pins > 0; on picked { for t in tabs { if t.pinned { set_pinned(t.id, false) } }; hide() } }
                                MenuLine { label: if compact { "Wide tabs" } else { "Compact tabs" }; ink: ink; muted: muted; on picked { compact = !compact; hide() } }
                            }
                            _ => {
                                Row {
                                    width: fill
                                    padding: EdgeInsets { start: 10dp, end: 10dp, top: 6dp, bottom: 8dp }
                                    gap: 7dp
                                    for (i, c) in TINTS.enumerate() key i {
                                        Swatch { color: c; chosen: c == tint; ring: accent; size: 20dp; on picked { tint = c } }
                                    }
                                }
                                MenuLine { label: "More see-through"; ink: ink; muted: muted; enabled: glass > 0.0; on picked { glass = if glass - 0.15 < 0.0 { 0.0 } else { glass - 0.15 } } }
                                MenuLine { label: "Less see-through"; ink: ink; muted: muted; enabled: glass < 1.0; on picked { glass = if glass + 0.15 > 1.0 { 1.0 } else { glass + 0.15 } } }
                                MenuLine { label: if behind == 0 { "Stop blurring the desktop" } else { "Blur the desktop" }; ink: ink; muted: muted; on picked { behind = if behind == 0 { 1 } else { 0 }; hide() } }
                                MenuLine { label: if light { "Dark appearance" } else { "Light appearance" }; ink: ink; muted: muted; on picked { set_scheme(if light { 0 } else { 1 }); hide() } }
                                MenuRule { color: outline }
                                MenuLine { label: "New tab"; shortcut: "Cmd T"; ink: ink; muted: muted; on picked { new_tab(); hide() } }
                                MenuLine { label: "Close tab"; shortcut: "Cmd W"; ink: ink; muted: muted; on picked { close(active); hide() } }
                                MenuRule { color: outline }
                                MenuLine { label: "Reset window"; ink: ink; muted: muted; on picked { reset_window(); hide() } }
                            }
                        }
                    }
                }
            }
        }
    }
}

// A tab's menu.
component TabMenu {
    input tab: Tab
    input last: Bool
    input alone: Bool
    input ink: Color
    input muted: Color
    input outline: Color
    event new_right()
    event duplicate()
    event pin(to: Bool)
    event recolor(color: Color)
    event close()
    event close_others()
    event close_right()

    view {
        Column {
            width: fill
            MenuLine { label: "New tab to the right"; ink: ink; muted: muted; on picked { emit new_right() } }
            MenuLine { label: "Duplicate"; ink: ink; muted: muted; on picked { emit duplicate() } }
            MenuLine { label: if tab.pinned { "Unpin" } else { "Pin" }; ink: ink; muted: muted; on picked { emit pin(!tab.pinned) } }
            MenuRule { color: outline }
            Row {
                width: fill
                padding: EdgeInsets { start: 10dp, end: 10dp, top: 6dp, bottom: 6dp }
                gap: 7dp
                for (i, c) in COLORS.enumerate() key i {
                    Swatch { color: c; chosen: c == tab.color; ring: ink; size: 20dp; on picked { emit recolor(c) } }
                }
            }
            MenuRule { color: outline }
            MenuLine { label: "Close"; shortcut: "Cmd W"; ink: ink; muted: muted; enabled: !tab.pinned; on picked { emit close() } }
            MenuLine { label: "Close other tabs"; ink: ink; muted: muted; enabled: !alone; on picked { emit close_others() } }
            MenuLine { label: "Close tabs to the right"; ink: ink; muted: muted; enabled: !last; danger: false; on picked { emit close_right() } }
        }
    }
}
