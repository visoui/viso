// A card whose photo is its background, under its caption.
export component Backdrop {
    view {
        Stack {
            width: 320dp
            height: 160dp
            corner_radius: 12dp
            background: Fill::image { asset: asset("photos/night.jpg"), fit: ImageFit::cover }
            content_align: Alignment2D::bottom_start
            Text("Tonight") { color: #ffffff; margin: 12dp }
        }
    }
}
