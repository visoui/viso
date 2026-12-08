component Opener {
    state opened = "nothing"
    view {
        Column {
            width: 200dp
            height: 100dp
            on open_url(e) {
                let id = viso::text::parse_int(viso::url::path(e.url)[0]) ?? 0
                let tab = viso::url::query(e.url, "tab") ?? "-"
                opened = "{viso::url::scheme(e.url)} {viso::url::host(e.url)} {id + 1} {tab}"
            }
            on open_files(e) { opened = "files {e.paths[0]}" }
            Text("{opened}") { width: 200dp; height: 20dp }
        }
    }
}
