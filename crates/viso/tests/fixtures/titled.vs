// A view titled by the Rust that mounts it, its body behind a branch.
component Titled {
    input title: String
    state open = true

    view {
        Column {
            Text(title)
            if open {
                Text("{title} body")
            }
        }
    }
}
