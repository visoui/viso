// The home page. On a wide window, beside the sidebar, it is an overview: a
// card for every page, by category. On a narrow one it is the list itself:
// a search over the categories, each page a row that opens it.

import gallery::Route
import catalog::{Category, categories, pages_of, title, summary, category_title, category_icon, found, all_pages}

// A page's card in the overview.
component PageCard {
    input page: Route
    event chosen(page: Route)

    view {
        Column {
            width: fill
            height: fill
            gap: 4dp
            padding: 14dp
            corner_radius: 12dp
            background: theme.colors.surface
            border: Border { width: 1dp, color: theme.colors.outline }
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::link
            semantics.label: title(page)
            semantics.hint: summary(page)
            styles: [Raised]
            on click { emit chosen(page) }
            Text(title(page)) { font_size: 14sp; font_weight: FontWeight::semibold }
            Text(summary(page)) {
                width: fill
                font_size: 12sp
                line_height: 1.35em
                color: theme.colors.muted
                soft_wrap: true
                max_lines: Option::Some(3)
                overflow: TextOverflow::ellipsis
            }
        }
    }
}

// A page's row in the narrow list.
component PageRow {
    input page: Route
    event chosen(page: Route)

    view {
        Row {
            width: fill
            gap: 12dp
            align: Align::center
            padding: EdgeInsets { start: 16dp, end: 12dp, top: 10dp, bottom: 10dp }
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::link
            semantics.label: title(page)
            styles: [Pressed]
            on click { emit chosen(page) }
            Column {
                width: fill
                gap: 2dp
                Text(title(page)) { font_size: 15sp }
                Text(summary(page)) {
                    width: fill
                    font_size: 12sp
                    color: theme.colors.muted
                    max_lines: Option::Some(1)
                    overflow: TextOverflow::ellipsis
                }
            }
            Svg(asset("icons/chevron.svg")) {
                width: 16dp
                height: 16dp
                tint: Option::Some(theme.colors.muted)
            }
        }
    }
}

// A category's heading: its icon and name.
component Heading {
    input category: Category
    input count: I64

    view {
        Row {
            width: fill
            gap: 10dp
            align: Align::center
            Stack {
                width: 30dp
                height: 30dp
                corner_radius: 8dp
                background: theme.colors.primary
                content_align: Alignment2D::center
                Svg(category_icon(category)) {
                    width: 18dp
                    height: 18dp
                    tint: Option::Some(theme.colors.on_primary)
                }
            }
            Text(category_title(category)) {
                font_size: 17sp
                font_weight: FontWeight::bold
                semantics.role: Role::heading
                semantics.heading_level: 2
            }
            Text("{count}") { font_size: 13sp; color: theme.colors.muted }
        }
    }
}

export component Home {
    input nav: Navigator<Route>
    state query = ""

    computed wide: Bool = env.size_class == SizeClass::Expanded
    computed results: List<Route> = found(query)

    view {
        Scroll {
            width: fill
            height: fill
            if wide {
                Column {
                    width: fill
                    align: Align::center
                    padding: EdgeInsets { start: 28dp, end: 28dp, top: 28dp, bottom: 40dp }
                    Column {
                        width: fill
                        max_width: 1040dp
                        gap: 22dp
                        Row {
                            width: fill
                            gap: 16dp
                            align: Align::center
                            padding: 22dp
                            corner_radius: 18dp
                            background: Fill::linear { angle: 120deg, colors: [#4b3fd8, #3b6cf0, #1fa2c4] }
                            Svg(asset("icons/logo.svg")) { width: 56dp; height: 56dp }
                            Column {
                                width: fill
                                gap: 4dp
                                Text("Viso Gallery") {
                                    font_size: 30sp
                                    font_weight: FontWeight::bold
                                    color: #ffffff
                                    semantics.role: Role::heading
                                    semantics.heading_level: 1
                                }
                                Text("Every built-in widget and framework feature, live. Each page holds samples to try, and says what they show.") {
                                    width: fill
                                    font_size: 14sp
                                    color: #ffffffd9
                                    soft_wrap: true
                                }
                            }
                            Column {
                                gap: 2dp
                                align: Align::end
                                Text("{all_pages().len()}") {
                                    font_size: 30sp
                                    font_weight: FontWeight::bold
                                    color: #ffffff
                                }
                                Text("pages") { font_size: 12sp; color: #ffffffd9 }
                            }
                        }
                        for c in categories() key c {
                            Column {
                                width: fill
                                gap: 10dp
                                Heading { category: c; count: pages_of(c).len() }
                                Grid {
                                    width: fill
                                    height: Sizing::fit
                                    adaptive_columns: AdaptiveColumns { min: 220dp }
                                    column_gap: 10dp
                                    row_gap: 10dp
                                    for page in pages_of(c) key title(page) {
                                        PageCard {
                                            page: page
                                            on chosen(e) { nav.push(e.page) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                Column {
                    width: fill
                    padding: EdgeInsets { bottom: 24dp }
                    Row {
                        width: fill
                        gap: 12dp
                        align: Align::center
                        padding: EdgeInsets { start: 16dp, end: 16dp, top: 18dp, bottom: 8dp }
                        Svg(asset("icons/logo.svg")) { width: 36dp; height: 36dp }
                        Column {
                            width: fill
                            gap: 2dp
                            Text("Viso Gallery") {
                                font_size: 24sp
                                font_weight: FontWeight::bold
                                semantics.role: Role::heading
                                semantics.heading_level: 1
                            }
                            Text("Every widget and feature, live") { font_size: 13sp; color: theme.colors.muted }
                        }
                    }
                    SearchField {
                        width: fill
                        margin: EdgeInsets { start: 16dp, end: 16dp, top: 4dp, bottom: 8dp }
                        placeholder: "Search pages"
                        label: "Search pages"
                        bind value <=> query
                    }
                    if query.trim().is_empty() {
                        for c in categories() key c {
                            Column {
                                width: fill
                                padding: EdgeInsets { start: 16dp, end: 16dp, top: 14dp, bottom: 4dp }
                                Heading { category: c; count: pages_of(c).len() }
                            }
                            Column {
                                width: fill
                                margin: EdgeInsets { start: 12dp, end: 12dp }
                                corner_radius: 12dp
                                background: theme.colors.surface
                                clip: true
                                for page in pages_of(c) key title(page) {
                                    PageRow {
                                        page: page
                                        on chosen(e) { nav.push(e.page) }
                                    }
                                }
                            }
                        }
                    } else {
                        Column {
                            width: fill
                            margin: EdgeInsets { start: 12dp, end: 12dp }
                            corner_radius: 12dp
                            background: theme.colors.surface
                            clip: true
                            for page in results key title(page) {
                                PageRow {
                                    page: page
                                    on chosen(e) { nav.push(e.page) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// A card that lifts under the pointer.
style Raised for Column {
    when hover {
        border: Border { width: 1dp, color: theme.colors.primary }
        shadow: Shadow { y: 4dp, blur: 14dp, color: #0000001f }
    }
}

// A row that darkens while pressed.
style Pressed for Row {
    when hover {
        background: #3b6cf00f
    }
    when pressed {
        background: #3b6cf01f
    }
}
