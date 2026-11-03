// The gallery's shell. On a wide window a sidebar lists the pages by
// category, a search narrowing them, beside the page shown; on a narrow one
// the home page is the list, a page opens over it and a bar leads back.

import gallery::Route
import catalog::{Category, categories, pages_of, title, category_title, category_icon, found}

// A page in the sidebar, lit while it shows.
component NavRow {
    input page: Route
    input current: Bool
    event chosen(page: Route)

    view {
        Row {
            width: fill
            corner_radius: 8dp
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::link
            semantics.label: title(page)
            styles: [Lit]
            on click { emit chosen(page) }
            Row {
                width: fill
                padding: EdgeInsets { start: 12dp, end: 10dp, top: 7dp, bottom: 7dp }
                corner_radius: 8dp
                background: if current { theme.colors.primary } else { #00000000 }
                Text(title(page)) {
                width: fill
                font_size: 13sp
                font_weight: if current { FontWeight::semibold } else { FontWeight::regular }
                color: if current { theme.colors.on_primary } else { theme.colors.on_surface }
                    max_lines: Option::Some(1)
                    overflow: TextOverflow::ellipsis
                }
            }
        }
    }
}

// A category's heading in the sidebar.
component CategoryHeading {
    input category: Category

    view {
        Row {
            width: fill
            gap: 8dp
            align: Align::center
            padding: EdgeInsets { start: 10dp, top: 14dp, bottom: 4dp }
            Svg(category_icon(category)) {
                width: 16dp
                height: 16dp
                tint: Option::Some(theme.colors.muted)
            }
            Text(category_title(category)) {
                font_size: 11sp
                font_weight: FontWeight::bold
                color: theme.colors.muted
                semantics.role: Role::heading
                semantics.heading_level: 2
            }
        }
    }
}

export component Shell {
    input nav: Navigator<Route>
    state query = ""

    computed wide: Bool = env.size_class == SizeClass::Expanded
    computed shown: Route = nav.current()
    computed results: List<Route> = found(query)
    computed no_match: String = "No page matches “" + query.trim() + "”"
    computed found_count: String = if results.len() == 1 { "1 page" } else { "{results.len()} pages" }

    // Shows `page` over the home page, whatever showed before.
    action open(page: Route) {
        nav.reset(Route::home)
        if page != Route::home { nav.push(page) }
    }

    view {
        Row {
            width: fill
            height: fill
            background: theme.colors.background
            Column {
                visible: wide
                width: 264dp
                height: fill
                background: theme.colors.surface
                border: Border { width: 1dp, color: theme.colors.outline }
                semantics.role: Role::navigation
                semantics.label: "Pages"
                Row {
                    width: fill
                    gap: 10dp
                    align: Align::center
                    padding: EdgeInsets { start: 18dp, end: 16dp, top: 20dp, bottom: 12dp }
                    focusable: true
                    cursor: Cursor::pointer
                    semantics.role: Role::link
                    semantics.label: "Viso Gallery"
                    on click { open(Route::home) }
                    Svg(asset("icons/logo.svg")) { width: 30dp; height: 30dp }
                    Column {
                        gap: 1dp
                        Text("Viso Gallery") { font_size: 16sp; font_weight: FontWeight::bold }
                        Text("Every widget, live") { font_size: 11sp; color: theme.colors.muted }
                    }
                }
                SearchField {
                    width: fill
                    margin: EdgeInsets { start: 14dp, end: 14dp, bottom: 6dp }
                    placeholder: "Search pages"
                    label: "Search pages"
                    bind value <=> query
                    on submitted {
                        match results.first() {
                            Option::Some(page) => { open(page) }
                            Option::None => {}
                        }
                    }
                }
                Scroll {
                    width: fill
                    height: fill
                    Column {
                        width: fill
                        padding: EdgeInsets { start: 8dp, end: 8dp, bottom: 16dp }
                        gap: 1dp
                        if query.trim().is_empty() {
                            for c in categories() key c {
                                CategoryHeading { category: c }
                                for page in pages_of(c) key title(page) {
                                    NavRow {
                                        page: page
                                        current: shown == page
                                        on chosen(e) { open(e.page) }
                                    }
                                }
                            }
                        } else if results.is_empty() {
                            Column {
                                width: fill
                                padding: 12dp
                                Text(no_match) {
                                    width: fill
                                    font_size: 13sp
                                    color: theme.colors.muted
                                    soft_wrap: true
                                }
                            }
                        } else {
                            Column {
                                padding: EdgeInsets { start: 10dp, top: 10dp, bottom: 4dp }
                                Text(found_count) {
                                    font_size: 11sp
                                    font_weight: FontWeight::bold
                                    color: theme.colors.muted
                                }
                            }
                            for page in results key title(page) {
                                NavRow {
                                    page: page
                                    current: shown == page
                                    on chosen(e) { open(e.page) }
                                }
                            }
                        }
                    }
                }
            }
            Column {
                width: fill
                height: fill
                Row {
                    visible: !wide && nav.can_pop()
                    width: fill
                    gap: 4dp
                    align: Align::center
                    padding: EdgeInsets { start: 6dp, end: 12dp, top: 6dp, bottom: 6dp }
                    background: theme.colors.surface
                    border: Border { width: 1dp, color: theme.colors.outline }
                    Row {
                        gap: 2dp
                        align: Align::center
                        padding: EdgeInsets { start: 6dp, end: 10dp, top: 6dp, bottom: 6dp }
                        corner_radius: 8dp
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::button
                        semantics.label: "Back to the gallery"
                        styles: [Lit]
                        on click { let _ = nav.pop() }
                        Svg(asset("icons/back.svg")) {
                            width: 20dp
                            height: 20dp
                            tint: Option::Some(theme.colors.primary)
                        }
                        Text("Gallery") { color: theme.colors.primary; font_size: 15sp }
                    }
                    Text(title(shown)) {
                        width: fill
                        font_size: 15sp
                        font_weight: FontWeight::semibold
                        align: TextAlign::center
                        semantics.hidden: true
                    }
                    Column { width: 84dp }
                }
                RouterView {
                    navigator: nav
                    width: fill
                    height: fill
                }
            }
        }
    }
}

// A row that lights under the pointer and while pressed.
style Lit for Row {
    when hover {
        background: #3b6cf014
    }
    when pressed {
        background: #3b6cf026
    }
}
