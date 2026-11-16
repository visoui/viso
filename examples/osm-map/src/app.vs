// Viso Maps' page: OpenStreetMap filling the window, a panel over it to
// search, browse places nearby and read about one, the map's own buttons
// on the other side, and the credit OpenStreetMap's data asks for.
//
// Search asks Nominatim for the places a query names, those around the
// view first. A category asks the Overpass API for the places of that kind
// around the view's center; once the map moved, "Search this area" asks
// again there. A long press drops a pin and looks up its address. A result
// or marker picked opens its card: what and where it is, how far from the
// view's center, its hours, web site and phone, and its page on
// openstreetmap.org. On a phone the panel spans the top and the card the
// bottom.

import viso::clipboard
import viso::time
import osm::{Place, Spot, search, reverse, nearby, distance, coordinates, link}

// A category of places nearby: the key the lookup takes and its name.
record Category {
    key: String
    label: String
}

fn categories() -> List<Category> {
    [
        Category { key: "cafe", label: "Cafes" },
        Category { key: "restaurant", label: "Restaurants" },
        Category { key: "bar", label: "Bars" },
        Category { key: "park", label: "Parks" },
        Category { key: "museum", label: "Museums" },
        Category { key: "hotel", label: "Hotels" },
        Category { key: "pharmacy", label: "Pharmacies" },
        Category { key: "supermarket", label: "Supermarkets" },
    ]
}

fn label_of(key: String) -> String {
    for c in categories() {
        if c.key == key { return c.label }
    }
    key
}

// Whether a pin was dropped.
fn dropped(pin: Option<Spot>) -> Bool {
    match pin {
        Option::Some(_) => true
        Option::None => false
    }
}

// The place `id` of `places`.
fn find(places: List<Place>, id: I64) -> Option<Place> {
    for p in places {
        if p.id == id { return Option::Some(p) }
    }
    Option::None
}

const ACCENT: Color = #2a7b5f
const HOVER: Color = #8080801a
const PRESS: Color = #80808030

export component Maps {
    // Where the map opens.
    input lat: F64 = 51.5074
    input lon: F64 = -0.1278
    input zoom: F64 = 13.0

    // Where the map looks, as it last came to rest.
    state at_lat: F64 = lat
    state at_lon: F64 = lon
    state at_zoom: F64 = zoom
    // Where the last lookup looked, to offer looking again once moved.
    state looked_lat: F64 = lat
    state looked_lon: F64 = lon
    state looked_zoom: F64 = zoom

    state query = ""
    state results: List<Place> = []
    state heading = ""
    state category = ""
    state busy = false
    state problem = ""

    state selected: I64 = 0
    state pin: Option<Spot> = Option::None
    state pinned: Option<Place> = Option::None
    state pinning = false

    state zooms = 0
    state norths = 0
    state homes = 0
    state fits = 0

    state notice = ""
    state showing = false

    computed wide: Bool = env.size_class != SizeClass::Compact
    computed focus: Option<Place> = if selected == 0 { pinned } else { find(results, selected) }
    computed card: Bool = selected != 0 || dropped(pin)
    computed moved_away: Bool = category != "" && !busy && screens(looked_lat, looked_lon, looked_zoom, at_lat, at_lon, at_zoom) > 0.35

    task find_places(q: String, la: F64, lo: F64, z: F64) -> Result<List<Place>, String> {
        await search(q, la, lo, z)
    }

    task find_nearby(kind: String, la: F64, lo: F64, z: F64) -> Result<List<Place>, String> {
        await nearby(kind, la, lo, z)
    }

    task find_address(lat: F64, lon: F64) -> Result<Place, String> {
        await reverse(lat, lon)
    }

    task linger() -> I64 {
        await time::sleep(2200ms)
        0
    }

    action say(message: String) {
        notice = message
        showing = true
        start linger() as lingering {
            policy = [TaskPolicy::keep_latest]
            success (_v) { showing = false }
        }
    }

    // The places a lookup found replace those before.
    action found(list: List<Place>, title: String) {
        busy = false
        results = list
        heading = if list.is_empty() { "Nothing found" } else { title }
        problem = ""
        fits += 1
    }

    action run_search() {
        let q = query.trim()
        if q == "" { return }
        category = ""
        selected = 0
        busy = true
        problem = ""
        look_here()
        start find_places(q, at_lat, at_lon, at_zoom) as looking {
            policy = [TaskPolicy::keep_latest]
            success (answer) { found(answer, "Results for “{q}”") }
            error (e) { busy = false; problem = e }
        }
    }

    action browse(key: String) {
        if key == category {
            clear()
            return
        }
        category = key
        query = ""
        selected = 0
        busy = true
        problem = ""
        look_here()
        let title = "{label_of(key)} nearby"
        start find_nearby(key, at_lat, at_lon, at_zoom) as looking {
            policy = [TaskPolicy::keep_latest]
            success (answer) { found(answer, title) }
            error (e) { busy = false; problem = e }
        }
    }

    action look_here() {
        looked_lat = at_lat
        looked_lon = at_lon
        looked_zoom = at_zoom
    }

    action again() {
        let key = category
        category = ""
        browse(key)
    }

    action clear() {
        results = []
        heading = ""
        category = ""
        query = ""
        selected = 0
        problem = ""
        busy = false
    }

    action drop_pin(at: Spot) {
        pin = Option::Some(at)
        pinned = Option::None
        selected = 0
        pinning = true
        start find_address(at.lat, at.lon) as addressing {
            policy = [TaskPolicy::keep_latest]
            success (p) {
                pinning = false
                pinned = Option::Some(p)
            }
            error (e) {
                pinning = false
                say(e)
            }
        }
    }

    action close_card() {
        selected = 0
        pin = Option::None
        pinned = Option::None
    }

    action copy(text: String) {
        clipboard::write_text(text)
        say("Copied")
    }

    view {
        Stack {
            width: fill
            height: fill

            KeyShortcut {
                chord: KeyChord { key: Key::escape }
                scope: ShortcutScope::window
                on triggered { if card { close_card() } else { clear() } }
            }

            OsmMap {
                width: fill
                height: fill
                start_lat: lat
                start_lon: lon
                start_zoom: zoom
                places: results
                selected: selected
                pin: pin
                zoom: zooms
                north: norths
                home: homes
                fit: fits
                inset: if wide { 412.0 } else { 0.0 }
                on moved(c) {
                    at_lat = c.lat
                    at_lon = c.lon
                    at_zoom = c.zoom
                }
                on marker_tapped(id) {
                    if id == 0 {
                        selected = 0
                    } else {
                        selected = id
                        pin = Option::None
                        pinned = Option::None
                    }
                }
                on long_pressed(at) { drop_pin(at) }
                on tapped(_at) {
                    if selected != 0 { selected = 0 }
                }
            }

            // The panel: search, categories, and what they found or the
            // card of the place picked.
            Column {
                stack.align: Option::Some(if wide { Alignment2D::top_start } else { Alignment2D::top })
                width: if wide { Sizing::fixed(380dp) } else { Sizing::fill { weight: 1.0 } }
                max_height: Option::Some(if wide { 100% } else { 62% })
                margin: if wide { EdgeInsets::all(16dp) } else { EdgeInsets::all(8dp) }
                gap: 10dp

                Column {
                    width: fill
                    gap: 10dp
                    padding: 12dp
                    corner_radius: 14dp
                    background: theme.colors.surface
                    shadow: [Shadow { y: 2dp, blur: 10dp, color: #00000033 }]

                    Row {
                        width: fill
                        gap: 8dp
                        align: Align::center
                        Svg(asset("icons/logo.svg")) { width: 28dp; height: 28dp }
                        TextInput {
                            styles: [Field]
                            width: fill
                            placeholder: "Search places and addresses"
                            semantics.label: "Search places and addresses"
                            bind value <=> query
                            on submitted { run_search() }
                        }
                        if results.len() > 0 || query != "" {
                            IconButton { icon: asset("icons/close.svg"); label: "Clear the search"; on pressed { clear() } }
                        }
                        IconButton { icon: asset("icons/search.svg"); label: "Search"; on pressed { run_search() } }
                    }

                    Scroll {
                        width: fill
                        axis: Axis::row
                        Row {
                            gap: 6dp
                            for c in categories() key c.key {
                                Chip {
                                    label: c.label
                                    selected: category == c.key
                                    on changed(_e) { browse(c.key) }
                                }
                            }
                        }
                    }

                    if busy {
                        Row {
                            gap: 8dp
                            align: Align::center
                            Spinner { label: "Looking it up" }
                            Text("Asking OpenStreetMap…") { font_size: 13sp; color: theme.colors.muted }
                        }
                    }
                    if problem != "" {
                        Text(problem) { width: fill; font_size: 13sp; color: #c62828; soft_wrap: true }
                    }
                    if moved_away {
                        Button("Search this area") {
                            corner_radius: 16dp
                            padding: EdgeInsets::axes(inline: 14dp, block: 6dp)
                            on click { again() }
                        }
                    }
                }

                // What a search or category found, until one is picked.
                if heading != "" && !card {
                    Column {
                        width: fill
                        height: Sizing::fit
                        corner_radius: 14dp
                        background: theme.colors.surface
                        shadow: [Shadow { y: 2dp, blur: 10dp, color: #00000033 }]
                        clip: true
                        Row {
                            width: fill
                            padding: EdgeInsets::axes(inline: 14dp, block: 10dp)
                            align: Align::center
                            Text(heading) { font_size: 15sp; font_weight: FontWeight::semibold; semantics.role: Role::heading }
                            Row { width: fill }
                            if results.len() > 1 {
                                IconButton { icon: asset("icons/fit.svg"); label: "Show them all"; on pressed { fits += 1 } }
                            }
                        }
                        Scroll {
                            width: fill
                            height: Sizing::fit
                            Column {
                                width: fill
                                for p in results key p.id {
                                    ResultRow {
                                        place: p
                                        away: distance(at_lat, at_lon, p.lat, p.lon)
                                        on chosen({ id }) { selected = id; pin = Option::None; pinned = Option::None }
                                    }
                                }
                            }
                        }
                    }
                }

                if wide && card {
                    PlaceCard {
                        place: focus
                        pin: pin
                        looking: pinning
                        center_lat: at_lat
                        center_lon: at_lon
                        on closed { close_card() }
                        on copied({ text }) { copy(text) }
                    }
                }
            }

            // On a phone the card stands at the bottom.
            if !wide && card {
                Column {
                    stack.align: Option::Some(Alignment2D::bottom)
                    width: fill
                    margin: EdgeInsets::all(8dp)
                    PlaceCard {
                        place: focus
                        pin: pin
                        looking: pinning
                        center_lat: at_lat
                        center_lon: at_lon
                        on closed { close_card() }
                        on copied({ text }) { copy(text) }
                    }
                }
            }

            // The map's buttons.
            Column {
                stack.align: Option::Some(if wide { Alignment2D::top_end } else { Alignment2D::end })
                margin: EdgeInsets::all(16dp)
                gap: 1dp
                corner_radius: 12dp
                background: theme.colors.surface
                shadow: [Shadow { y: 2dp, blur: 8dp, color: #00000033 }]
                clip: true
                IconButton { icon: asset("icons/plus.svg"); label: "Zoom in"; on pressed { zooms += 1 } }
                IconButton { icon: asset("icons/minus.svg"); label: "Zoom out"; on pressed { zooms -= 1 } }
                IconButton { icon: asset("icons/north.svg"); label: "Face north"; on pressed { norths += 1 } }
                IconButton { icon: asset("icons/home.svg"); label: "Back to the start"; on pressed { homes += 1 } }
            }

            // Where the view looks, and the credit the data asks for.
            Row {
                stack.align: Option::Some(Alignment2D::bottom_end)
                gap: 10dp
                padding: EdgeInsets::axes(inline: 8dp, block: 3dp)
                background: #ffffffcc
                corner_radius: 6dp
                align: Align::center
                if wide {
                    Text("{coordinates(at_lat, at_lon)} · zoom {at_zoom as I64}") {
                        font_size: 11sp
                        color: #4a5058
                    }
                }
                LinkLabel("© OpenStreetMap contributors") {
                    url: "https://www.openstreetmap.org/copyright"
                    font_size: 11sp
                }
            }

            Toast {
                open: showing
                content_align: Alignment2D::bottom
                Row {
                    width: Sizing::fit
                    margin: EdgeInsets { bottom: 48dp }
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

// A round button with an icon.
component IconButton {
    input icon: SvgAsset
    input label: String
    event pressed()

    view {
        Stack {
            styles: [Tappable]
            width: 40dp
            height: 40dp
            corner_radius: 10dp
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

// A place a lookup found: what, where and how far.
component ResultRow {
    input place: Place
    input away: String
    event chosen(id: I64)

    view {
        Row {
            styles: [Pressable]
            width: fill
            gap: 12dp
            padding: EdgeInsets::axes(inline: 14dp, block: 9dp)
            align: Align::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: "{place.name}, {place.kind}, {away}"
            on click { emit chosen(place.id) }
            Stack {
                width: 34dp
                height: 34dp
                corner_radius: 17dp
                background: #2a7b5f22
                content_align: Alignment2D::center
                Svg(asset("icons/pin.svg")) { width: 18dp; height: 18dp; tint: Option::Some(ACCENT) }
            }
            Column {
                width: fill
                gap: 2dp
                Text(place.name) { font_size: 14sp; font_weight: FontWeight::medium; max_lines: Option::Some(1); overflow: TextOverflow::ellipsis }
                Text(if place.detail == "" { place.kind } else { "{place.kind} · {place.detail}" }) {
                    font_size: 12sp
                    color: theme.colors.muted
                    max_lines: Option::Some(1)
                    overflow: TextOverflow::ellipsis
                }
            }
            Text(away) { font_size: 12sp; color: theme.colors.muted }
        }
    }
}

// The card of the place picked, or of the dropped pin and its address.
component PlaceCard {
    input place: Option<Place>
    input pin: Option<Spot>
    input looking: Bool
    // Where the map's center is, to say how far the place lies.
    input center_lat: F64
    input center_lon: F64
    event closed()
    event copied(text: String)

    computed lat: F64 = match place {
        Option::Some(p) => p.lat
        Option::None => match pin {
            Option::Some(s) => s.lat
            Option::None => 0.0
        }
    }
    computed lon: F64 = match place {
        Option::Some(p) => p.lon
        Option::None => match pin {
            Option::Some(s) => s.lon
            Option::None => 0.0
        }
    }

    view {
        Column {
            width: fill
            gap: 8dp
            padding: 16dp
            corner_radius: 14dp
            background: theme.colors.surface
            shadow: [Shadow { y: 2dp, blur: 10dp, color: #00000033 }]
            semantics.role: Role::group

            Row {
                width: fill
                gap: 8dp
                align: Align::start
                Column {
                    width: fill
                    gap: 3dp
                    match place {
                        Option::Some(p) => {
                            Text(p.name) { width: fill; font_size: 18sp; font_weight: FontWeight::semibold; soft_wrap: true; semantics.role: Role::heading }
                            Text(p.kind) { font_size: 13sp; color: ACCENT }
                        }
                        Option::None => {
                            Text("Dropped pin") { font_size: 18sp; font_weight: FontWeight::semibold; semantics.role: Role::heading }
                            if looking {
                                Row {
                                    gap: 6dp
                                    align: Align::center
                                    Spinner { label: "Looking up the address" }
                                    Text("Looking up the address…") { font_size: 13sp; color: theme.colors.muted }
                                }
                            }
                        }
                    }
                }
                IconButton { icon: asset("icons/close.svg"); label: "Close"; on pressed { emit closed() } }
            }

            match place {
                Option::Some(p) => {
                    if p.detail != "" {
                        Text(p.detail) { width: fill; font_size: 14sp; soft_wrap: true; selectable: true }
                    }
                    if p.hours != "" {
                        Fact { icon: asset("icons/clock.svg"); text: p.hours }
                    }
                    if p.phone != "" {
                        Row {
                            gap: 10dp
                            align: Align::center
                            Svg(asset("icons/phone.svg")) { width: 16dp; height: 16dp; tint: Option::Some(theme.colors.muted) }
                            LinkLabel(p.phone) { url: "tel:{p.phone}"; font_size: 14sp }
                        }
                    }
                    if p.website != "" {
                        Row {
                            width: fill
                            gap: 10dp
                            align: Align::center
                            Svg(asset("icons/globe.svg")) { width: 16dp; height: 16dp; tint: Option::Some(theme.colors.muted) }
                            LinkLabel(p.website) { url: p.website; font_size: 14sp; max_lines: Option::Some(1); overflow: TextOverflow::ellipsis }
                        }
                    }
                }
                Option::None => {}
            }

            Fact { icon: asset("icons/pin.svg"); text: "{coordinates(lat, lon)} · {distance(center_lat, center_lon, lat, lon)} from the center" }

            Row {
                width: fill
                gap: 8dp
                padding: EdgeInsets { top: 4dp }
                align: Align::center
                Button("Copy coordinates") {
                    corner_radius: 16dp
                    padding: EdgeInsets::axes(inline: 12dp, block: 6dp)
                    on click { emit copied(coordinates(lat, lon)) }
                }
                Row { width: fill }
                LinkLabel("Open on OpenStreetMap") {
                    url: match place {
                        Option::Some(p) => if p.page != "" { p.page } else { link(lat, lon, 17.0) }
                        Option::None => link(lat, lon, 17.0)
                    }
                    font_size: 13sp
                }
            }
        }
    }
}

// A line of the card: an icon and what it says.
component Fact {
    input icon: SvgAsset
    input text: String

    view {
        Row {
            width: fill
            gap: 10dp
            align: Align::center
            Svg(icon) { width: 16dp; height: 16dp; tint: Option::Some(theme.colors.muted) }
            Text(text) { width: fill; font_size: 13sp; color: theme.colors.muted; soft_wrap: true; selectable: true }
        }
    }
}

// How far the view moved since a lookup, in screens: the share of a
// view's width (roughly) at its zoom, or a whole screen for a zoom of more
// than a level.
fn screens(la: F64, lo: F64, za: F64, lb: F64, lob: F64, zb: F64) -> F64 {
    let dz = za - zb
    if dz > 1.0 || dz < -1.0 { return 1.0 }
    let span = 360.0 / pow2(zb) * 4.0
    let dx = (lo - lob) / span
    let dy = (la - lb) / span
    let d = if dx < 0.0 { -dx } else { dx }
    let e = if dy < 0.0 { -dy } else { dy }
    if d > e { d } else { e }
}

// 2 to the `zoom`.
fn pow2(zoom: F64) -> F64 {
    let mut out = 1.0
    let mut z = zoom
    while z >= 1.0 {
        out = out * 2.0
        z = z - 1.0
    }
    out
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

export style Field for TextInput {
    background: theme.colors.background
    corner_radius: 10dp
    padding: EdgeInsets { start: 12dp, end: 12dp, top: 9dp, bottom: 9dp }

    when focused {
        border: Border { width: 1.5dp, color: ACCENT }
    }
}
