// An interactive viewer: content to pan and zoom by dragging, pinching,
// the wheel and the keys, kept within its bounds.

import gallery::Route
import kit::{Page, Sample, Note}

export component ViewerPage {
    view {
        Page {
            page: Route::viewer
            Sample {
                title: "Pan and zoom"
                caption: "Drag to pan, pinch or Ctrl with the wheel to zoom at the pointer, double click to zoom in and again to zoom back. Focused, the arrow keys pan, + and - zoom, 0 resets. Scale stays between min_scale and max_scale."
                InteractiveViewer {
                    width: fill
                    height: 340dp
                    min_scale: 1.0
                    max_scale: 6.0
                    corner_radius: 12dp
                    background: #1b1f24
                    semantics.label: "A landscape at dusk"
                    Image(asset("photos/landscape.png")) {
                        width: 640dp
                        height: 400dp
                        semantics.label: "A landscape at dusk"
                    }
                }
                Note { text: "The content lays out once at scale one; panning and zooming only move its transform, so a large image zooms without re-layout." }
            }
        }
    }
}
