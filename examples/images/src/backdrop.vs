// A card whose photo is its background, under its caption.
export component Backdrop {
    view {
        Stack {
            width: 320dp
            height: 160dp
            corner_radius: 12dp
            background: image { asset: asset("photos/night.jpg"), fit: cover }
            content_align: bottom_start
            Text("Tonight") { color: #ffffff; margin: 12dp }
        }
    }
}
