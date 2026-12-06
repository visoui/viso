// The smallest app: one view of one line of text, centered in the window.
export component Hello {
    view {
        Column {
            width: fill
            height: fill
            align: center
            justify: center
            Text("Hello, Viso") { font_size: 32sp }
        }
    }
}
