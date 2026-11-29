//! The grid puts the header above, the sidebar beside the content and the
//! footer below, and the wrap lays the cards along a line.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso_example_02_layout::App;

fn app() -> DrivenApp<App> {
    drive_accessible::<App>(Duration::from_millis(16))
}

use viso::platform::SemanticsRect;

fn bounds(app: &DrivenApp<App>, label: &str) -> SemanticsRect {
    app.published_on_screen()
        .expect("published")
        .into_iter()
        .find(|n| n.label.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("{label} is published"))
        .bounds
}

#[test]
fn the_areas_sit_where_the_grid_puts_them() {
    let app = app();
    let (header, sidebar, footer) = (
        bounds(&app, "Header"),
        bounds(&app, "Sidebar"),
        bounds(&app, "Footer"),
    );
    let (one, two) = (bounds(&app, "One"), bounds(&app, "Two"));
    assert!(header.y + header.height <= sidebar.y, "the header is above");
    assert!(
        sidebar.x + sidebar.width <= one.x,
        "the content is right of the sidebar"
    );
    assert!(footer.y >= one.y + one.height, "the footer is below");
    assert_eq!(one.y, two.y, "the cards share a line");
    assert!(two.x > one.x);
    assert_eq!(header.width, footer.width, "both span the two columns");
}
