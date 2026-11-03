// Spectra's shell: the pages of the showcase, and the one showing. On a wide
// window the pages are a sidebar beside the scene; on a narrow one, a tab bar
// under it.

import model::{Page, pages, title, caption, icon}
import zoom::{ZoomPage}
import shaders::{ShaderPage}
import stress::{StressPage}
import glass::{GlassPage}
import typography::{TypePage}
import parts::{two}

const INK: Color = #e8ecf4
const MUTED: Color = #8a93a6
const ACCENT: Color = #8ab4ff

// One page in the sidebar: its icon, name and caption, lit while it shows.
component NavItem {
    input page: Page
    input current: Bool
    event chosen(page: Page)

    view {
        Row {
            width: fill
            gap: 12dp
            padding: EdgeInsets { start: 12dp, end: 12dp, top: 10dp, bottom: 10dp }
            align: Align::center
            corner_radius: 12dp
            background: if current { #ffffff14 } else { #ffffff00 }
            transition.background: Transition { duration: 180ms }
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::tab
            semantics.label: title(page)
            on click { emit chosen(page) }
            Svg(icon(page)) {
                width: 20dp
                height: 20dp
                tint: Option::Some(if current { ACCENT } else { MUTED })
            }
            Column {
                width: fill
                gap: 2dp
                Text(title(page)) {
                    font_size: 14sp
                    font_weight: FontWeight::semibold
                    color: if current { INK } else { #c4cad6 }
                }
                Text(caption(page)) { font_size: 11sp; color: MUTED }
            }
        }
    }
}

// One page on the tab bar of a narrow window: its icon over its name.
component TabItem {
    input page: Page
    input current: Bool
    event chosen(page: Page)

    view {
        Column {
            width: fill
            gap: 3dp
            padding: EdgeInsets { top: 8dp, bottom: 6dp }
            align: Align::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::tab
            semantics.label: title(page)
            on click { emit chosen(page) }
            Svg(icon(page)) {
                width: 22dp
                height: 22dp
                tint: Option::Some(if current { ACCENT } else { MUTED })
            }
            Text(title(page)) {
                font_size: 10sp
                color: if current { ACCENT } else { MUTED }
            }
        }
    }
}

export component Spectra {
    state page: Page = Page::zoom
    state fps: F32 = 0.0
    state mean: F32 = 0.0
    state worst: F32 = 0.0

    view {
        Flex {
            axis: if wide(env.size_class) { Axis::row } else { Axis::column }
            width: fill
            height: fill
            background: #05060a
            Column {
                visible: wide(env.size_class)
                width: 248dp
                height: fill
                padding: EdgeInsets { start: 14dp, end: 14dp, top: 30dp, bottom: 18dp }
                gap: 4dp
                background: [
                    #0b0d14,
                    Fill::linear { angle: 160deg, colors: [#1b2140, #0b0d1400], stops: [0.0, 0.6] },
                ]
                border: Border { width: 1dp, color: #ffffff10 }
                semantics.role: Role::navigation
                Text("Spectra") {
                    font_size: 26sp
                    font_weight: FontWeight::bold
                    margin: EdgeInsets { start: 12dp }
                    spans: [
                        Span { text: "Spec", color: Option::Some(#8ab4ff) },
                        Span { text: "tra", color: Option::Some(#d38bff) },
                    ]
                }
                Text("What the renderer can draw") {
                    font_size: 12sp
                    color: MUTED
                    margin: EdgeInsets { start: 12dp, bottom: 18dp }
                }
                for p in pages() key p {
                    NavItem {
                        page: p
                        current: page == p
                        on chosen(e) { page = e.page }
                    }
                }
                Column { height: fill }
                // The window's own pace, while anything moves.
                Pace {
                    width: 0dp
                    height: 0dp
                    on measured(v) { fps = v }
                    on mean(v) { mean = v }
                    on worst(v) { worst = v }
                }
                Column {
                    width: fill
                    padding: EdgeInsets::axes(inline: 12dp, block: 10dp)
                    gap: 3dp
                    corner_radius: 12dp
                    background: #ffffff08
                    semantics.label: "Pace"
                    semantics.value: Option::Some(if fps > 0.0 { "{two(fps)} fps" } else { "at rest" })
                    Text("At rest: nothing to draw") {
                        visible: fps == 0.0
                        font_size: 11sp
                        color: MUTED
                    }
                    Row {
                        visible: fps > 0.0
                        gap: 6dp
                        align: Align::end
                        Text(two(fps)) { font_size: 18sp; font_weight: FontWeight::bold; color: INK }
                        Text("fps") { font_size: 11sp; color: ACCENT }
                    }
                    Row {
                        visible: fps > 0.0
                        gap: 10dp
                        Text("mean") { font_size: 10sp; color: MUTED }
                        Text(two(mean)) { font_size: 10sp; color: INK }
                        Text("worst") { font_size: 10sp; color: MUTED }
                        Text(two(worst)) { font_size: 10sp; color: INK }
                        Text("ms") { font_size: 10sp; color: MUTED }
                    }
                }
            }
            Stack {
                width: fill
                height: fill
                clip: true
                match page {
                    Page::zoom => { ZoomPage {} }
                    Page::shaders => { ShaderPage {} }
                    Page::stress => { StressPage {} }
                    Page::glass => { GlassPage {} }
                    Page::text => { TypePage {} }
                }
            }
            Row {
                visible: !wide(env.size_class)
                width: fill
                padding: 4dp
                background: #0b0d14
                border: Border { width: 1dp, color: #ffffff10 }
                semantics.role: Role::tab_list
                for p in pages() key p {
                    TabItem {
                        page: p
                        current: page == p
                        on chosen(e) { page = e.page }
                    }
                }
            }
        }
    }
}

// Whether a window of class `c` has room for a sidebar beside the page.
fn wide(c: SizeClass) -> Bool {
    c == SizeClass::Expanded
}
