// Viso Vector Map's page: OpenStreetMap's vector tiles filling the window
// in the app's own style, a card to pick the theme and the labels'
// language, the map's buttons on the other side, and the credit the data
// asks for. Where the window's buttons sit over the map, a frosted title
// bar shows under them while the pointer is there; the cards and the
// credit keep clear of it and of what a phone draws over the map.



// A choice of a segmented control: its key and what it says.
record Choice {
    key: String
    label: String
}

export component VectorMaps {
    // Where the map opens.
    input lat: F64 = 51.5072
    input lon: F64 = -0.1276
    input zoom: F64 = 14.0

    state look = "streets"
    state lang = "local"
    state at_zoom: F64 = zoom
    state zooms = 0
    state norths = 0
    state tilts = 0
    // The pointer is over the title bar.
    state over_bar = false

    computed night: Bool = look == "dark"
    computed surface: Color = if night { #232833f2 } else { #fffffff2 }
    computed ink: Color = if night { #e4e8ef } else { #1f2328 }
    computed muted: Color = if night { #9aa3b2 } else { #6b7079 }
    // The overlays' room from the window's edges, clear of its title bar
    // and of a phone's bars and notch.
    computed clear: EdgeInsets = EdgeInsets {
        top: env.safe_area.top + 16dp,
        end: env.safe_area.right + 16dp,
        bottom: env.safe_area.bottom + 16dp,
        start: env.safe_area.left + 16dp,
    }

    view {
        Stack {
            width: fill
            height: fill

            VectorMap {
                width: fill
                height: fill
                start_lat: lat
                start_lon: lon
                start_zoom: zoom
                theme: look
                lang: lang
                zoom: zooms
                north: norths
                tilt: tilts
                on moved(c) { at_zoom = c.zoom }
            }

            // The title bar under the window's buttons: it drags the window,
            // and frosts the map under it while the pointer is over it. As
            // tall as the buttons' room, none where no buttons sit over the
            // map: a phone, a browser, full screen, a caption of its own.
            Row {
                stack.align: Option::Some(Alignment2D::top)
                width: fill
                backdrop: if over_bar {
                    Option::Some(Backdrop {
                        blur: 20dp,
                        saturation: 1.8,
                        tint: if night { #262a33b8 } else { #f7f7f9b8 },
                        fallback: Option::Some(surface),
                    })
                } else {
                    Option::None
                }
                on hover_enter { over_bar = true }
                on hover_leave { over_bar = false }
                SystemButtonsRoom {}
                WindowDragArea { width: fill; height: fill }
            }

            // The card: what the map is, its theme and its labels' language.
            Column {
                stack.align: Option::Some(Alignment2D::top_start)
                margin: clear
                padding: 14dp
                gap: 12dp
                corner_radius: 14dp
                background: surface
                shadow: [Shadow { y: 2dp, blur: 12dp, color: #00000038 }]

                Column {
                    gap: 2dp
                    Text("Vector Map") { font_size: 17sp; font_weight: FontWeight::semibold; color: ink }
                    Text("OpenStreetMap, drawn by Viso") { font_size: 12sp; color: muted }
                }
                Segments {
                    choices: [
                        Choice { key: "streets", label: "Streets" },
                        Choice { key: "light", label: "Light" },
                        Choice { key: "dark", label: "Dark" },
                    ]
                    picked: look
                    night: night
                    on picked_one({ key }) { look = key }
                }
                Segments {
                    choices: [
                        Choice { key: "local", label: "Local names" },
                        Choice { key: "en", label: "English" },
                    ]
                    picked: lang
                    night: night
                    on picked_one({ key }) { lang = key }
                }
            }

            // The map's buttons.
            Column {
                stack.align: Option::Some(Alignment2D::top_end)
                margin: clear
                gap: 1dp
                corner_radius: 12dp
                background: surface
                shadow: [Shadow { y: 2dp, blur: 8dp, color: #00000033 }]
                clip: true
                IconButton { icon: asset("icons/plus.svg"); label: "Zoom in"; ink: ink; on pressed { zooms += 1 } }
                IconButton { icon: asset("icons/minus.svg"); label: "Zoom out"; ink: ink; on pressed { zooms -= 1 } }
                IconButton { icon: asset("icons/north.svg"); label: "Face north"; ink: ink; on pressed { norths += 1 } }
                IconButton { icon: asset("icons/tilt.svg"); label: "Lean the map"; ink: ink; on pressed { tilts += 1 } }
            }

            // The zoom, and the credit and the invitation the data asks for.
            Row {
                stack.align: Option::Some(Alignment2D::bottom_end)
                margin: EdgeInsets {
                    end: env.safe_area.right,
                    bottom: env.safe_area.bottom,
                }
                gap: 10dp
                padding: EdgeInsets::axes(inline: 8dp, block: 3dp)
                background: if night { #1b1f27cc } else { #ffffffcc }
                corner_radius: 6dp
                align: Align::center
                Text("zoom {round1(at_zoom)}") { font_size: 11sp; color: muted }
                LinkLabel("© OpenStreetMap contributors") {
                    url: "https://www.openstreetmap.org/copyright"
                    font_size: 11sp
                }
                LinkLabel("Improve this map") {
                    url: "https://www.openstreetmap.org/fixthemap"
                    font_size: 11sp
                }
            }
        }
    }
}

// `z` to one decimal.
fn round1(z: F64) -> F64 {
    ((z * 10.0) as I64) as F64 / 10.0
}

// A row of choices, one picked.
component Segments {
    input choices: List<Choice>
    input picked: String
    input night: Bool
    event picked_one(key: String)

    view {
        Row {
            gap: 2dp
            padding: 3dp
            corner_radius: 10dp
            background: if night { #ffffff14 } else { #0000000d }
            for c in choices key c.key {
                Stack {
                    styles: [Tappable]
                    padding: EdgeInsets::axes(inline: 12dp, block: 6dp)
                    corner_radius: 8dp
                    background: if c.key == picked { if night { #3a4150 } else { #ffffff } } else { #00000000 }
                    shadow: if c.key == picked && !night { [Shadow { y: 1dp, blur: 3dp, color: #0000002a }] } else { [] }
                    focusable: true
                    cursor: Cursor::pointer
                    semantics.role: Role::button
                    semantics.label: c.label
                    on click { emit picked_one(c.key) }
                    Text(c.label) {
                        font_size: 13sp
                        font_weight: if c.key == picked { FontWeight::semibold } else { FontWeight::regular }
                        color: if night { #e4e8ef } else { #1f2328 }
                    }
                }
            }
        }
    }
}

// A square button with an icon.
component IconButton {
    input icon: SvgAsset
    input label: String
    input ink: Color
    event pressed()

    view {
        Stack {
            styles: [Tappable]
            width: 40dp
            height: 40dp
            content_align: Alignment2D::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: label
            on click { emit pressed() }
            Svg(icon) { width: 20dp; height: 20dp; tint: Option::Some(ink) }
        }
    }
}

export style Tappable for Stack {
    when hover {
        background: #8080801a
    }
    when pressed {
        background: #80808030
    }
}
