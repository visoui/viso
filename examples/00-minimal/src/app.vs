// The smallest app: one view of one line of text, centered in the window.
export component Hello {
    view {
        Column {
            width: fill
            height: fill
            align: Align::center
            justify: Justify::center
            Text("Hello, Viso") { font_size: 32sp }
        }
    }
}
