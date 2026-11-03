// The pages of the showcase, their names and their icons.

@derive(Eq, StableKey)
export enum Page {
    zoom
    shaders
    stress
    glass
    text
}

export fn pages() -> List<Page> {
    [Page::zoom, Page::shaders, Page::stress, Page::glass, Page::text]
}

export fn title(page: Page) -> String {
    match page {
        Page::zoom => "Infinite zoom"
        Page::shaders => "Shader art"
        Page::stress => "Stress"
        Page::glass => "Glass & light"
        Page::text => "Typography"
    }
}

export fn caption(page: Page) -> String {
    match page {
        Page::zoom => "Vectors sharp at 10 000×"
        Page::shaders => "Brushes written in .vs"
        Page::stress => "Thousands of shapes a frame"
        Page::glass => "Blur, materials, shadows"
        Page::text => "Scripts, weights, motion"
    }
}

export fn icon(page: Page) -> SvgAsset {
    match page {
        Page::zoom => asset("icons/zoom.svg")
        Page::shaders => asset("icons/shader.svg")
        Page::stress => asset("icons/stress.svg")
        Page::glass => asset("icons/glass.svg")
        Page::text => asset("icons/type.svg")
    }
}
