// What the gallery holds: its pages, each in a category, with a title, a
// line saying what it shows and words a search finds it by.

import gallery::Route

@derive(Eq, StableKey)
export enum Category {
    controls
    layout
    overlays
    content
    motion
    access
}

export fn categories() -> List<Category> {
    [Category::controls, Category::layout, Category::overlays, Category::content, Category::motion, Category::access]
}

export fn category_title(c: Category) -> String {
    match c {
        Category::controls => "Controls"
        Category::layout => "Containers & layout"
        Category::overlays => "Overlays"
        Category::content => "Content"
        Category::motion => "Motion & state"
        Category::access => "Accessibility"
    }
}

export fn category_icon(c: Category) -> SvgAsset {
    match c {
        Category::controls => asset("icons/controls.svg")
        Category::layout => asset("icons/layout.svg")
        Category::overlays => asset("icons/overlays.svg")
        Category::content => asset("icons/content.svg")
        Category::motion => asset("icons/motion.svg")
        Category::access => asset("icons/access.svg")
    }
}

// The pages of category `c`, in the order the sidebar lists them.
export fn pages_of(c: Category) -> List<Route> {
    match c {
        Category::controls => [Route::buttons, Route::toggles, Route::chips, Route::sliders, Route::choices, Route::text_fields, Route::color_picking, Route::dates, Route::forms]
        Category::layout => [Route::flex, Route::wrap_grid, Route::stack, Route::scroll, Route::virtual_list, Route::lazy_grid, Route::pager, Route::splitter, Route::adaptive, Route::tabs, Route::dock, Route::data_grid, Route::file_tree, Route::viewer, Route::gestures, Route::drag_drop]
        Category::overlays => [Route::menus, Route::dialogs, Route::notices, Route::windows]
        Category::content => [Route::typography, Route::rich_text, Route::documents, Route::images, Route::icons, Route::avatars, Route::progress, Route::video, Route::shader, Route::materials]
        Category::motion => [Route::transitions, Route::animations, Route::reduced_motion, Route::state, Route::tasks, Route::resources, Route::persistence, Route::i18n, Route::theme, Route::environment]
        Category::access => [Route::semantics, Route::focus]
    }
}

// Every page, category by category.
export fn all_pages() -> List<Route> {
    let mut out: List<Route> = []
    for c in categories() {
        for page in pages_of(c) { out.push(page) }
    }
    out
}

export fn category(page: Route) -> Category {
    match page {
        Route::home => Category::controls
        Route::buttons => Category::controls
        Route::toggles => Category::controls
        Route::chips => Category::controls
        Route::sliders => Category::controls
        Route::choices => Category::controls
        Route::text_fields => Category::controls
        Route::color_picking => Category::controls
        Route::dates => Category::controls
        Route::forms => Category::controls
        Route::flex => Category::layout
        Route::wrap_grid => Category::layout
        Route::stack => Category::layout
        Route::scroll => Category::layout
        Route::virtual_list => Category::layout
        Route::lazy_grid => Category::layout
        Route::pager => Category::layout
        Route::splitter => Category::layout
        Route::adaptive => Category::layout
        Route::tabs => Category::layout
        Route::dock => Category::layout
        Route::data_grid => Category::layout
        Route::file_tree => Category::layout
        Route::viewer => Category::layout
        Route::gestures => Category::layout
        Route::drag_drop => Category::layout
        Route::menus => Category::overlays
        Route::dialogs => Category::overlays
        Route::notices => Category::overlays
        Route::windows => Category::overlays
        Route::typography => Category::content
        Route::rich_text => Category::content
        Route::documents => Category::content
        Route::images => Category::content
        Route::icons => Category::content
        Route::avatars => Category::content
        Route::progress => Category::content
        Route::video => Category::content
        Route::shader => Category::content
        Route::materials => Category::content
        Route::transitions => Category::motion
        Route::animations => Category::motion
        Route::reduced_motion => Category::motion
        Route::state => Category::motion
        Route::tasks => Category::motion
        Route::resources => Category::motion
        Route::persistence => Category::motion
        Route::i18n => Category::motion
        Route::theme => Category::motion
        Route::environment => Category::motion
        Route::semantics => Category::access
        Route::focus => Category::access
    }
}

export fn title(page: Route) -> String {
    match page {
        Route::home => "Viso Gallery"
        Route::buttons => "Buttons"
        Route::toggles => "Toggles"
        Route::chips => "Chips"
        Route::sliders => "Sliders & steppers"
        Route::choices => "Choices"
        Route::text_fields => "Text fields"
        Route::color_picking => "Color picker"
        Route::dates => "Dates & times"
        Route::forms => "Forms"
        Route::flex => "Row, Column & Flex"
        Route::wrap_grid => "Wrap & Grid"
        Route::stack => "Stack & Absolute"
        Route::scroll => "Scroll"
        Route::virtual_list => "Virtual list"
        Route::lazy_grid => "Lazy grid"
        Route::pager => "Pager & carousel"
        Route::splitter => "Splitter"
        Route::adaptive => "Adaptive layout"
        Route::tabs => "Tabs & disclosure"
        Route::dock => "Dock"
        Route::data_grid => "Data grid"
        Route::file_tree => "File tree"
        Route::viewer => "Interactive viewer"
        Route::gestures => "Gestures"
        Route::drag_drop => "Drag & drop"
        Route::menus => "Menus"
        Route::dialogs => "Modals & sheets"
        Route::notices => "Toasts & tooltips"
        Route::windows => "Windows"
        Route::typography => "Typography"
        Route::rich_text => "Rich text & links"
        Route::documents => "Documents"
        Route::images => "Images"
        Route::icons => "Icons"
        Route::avatars => "Avatars & badges"
        Route::progress => "Progress"
        Route::video => "Video"
        Route::shader => "Shader view"
        Route::materials => "Materials"
        Route::transitions => "Transitions"
        Route::animations => "Animations"
        Route::reduced_motion => "Reduced motion"
        Route::state => "State & effects"
        Route::tasks => "Tasks & timers"
        Route::resources => "Resources"
        Route::persistence => "Persistence"
        Route::i18n => "Language & direction"
        Route::theme => "Theme"
        Route::environment => "Environment"
        Route::semantics => "Semantics"
        Route::focus => "Focus & keyboard"
    }
}

export fn summary(page: Route) -> String {
    match page {
        Route::home => "Every widget and framework feature, with live samples."
        Route::buttons => "Filled, tonal, outlined and text buttons; disabled; access keys; icon buttons."
        Route::toggles => "Check boxes, switches and radio groups, each bound both ways to a state."
        Route::chips => "Filter chips that select, input chips that remove, and plain action chips."
        Route::sliders => "Sliders with steps, marks and an origin; a knob; steppers; a range slider."
        Route::choices => "A segmented control, a select, and a combo box that filters as you type."
        Route::text_fields => "Single and multi-line input, secure entry, input kinds, limits, numbers and search."
        Route::color_picking => "A square or a wheel of hue, with or without opacity, bound to a color; wide-gamut and HDR colors."
        Route::dates => "A month calendar, a date picker field and a time picker."
        Route::forms => "Validation as computed values, errors in a live region, a submit that runs as a task."
        Route::flex => "Main-axis justification, cross-axis alignment, gaps and weighted fill."
        Route::wrap_grid => "Rows that wrap, track grids with spans, named areas and adaptive columns."
        Route::stack => "Layers aligned in one box, and children placed by their insets."
        Route::scroll => "Vertical and horizontal viewports, snapping, sticky headers, pull to refresh."
        Route::virtual_list => "A hundred thousand rows, of which only those in view are mounted."
        Route::lazy_grid => "A virtual list laid in lanes: a photo wall, and cards in masonry."
        Route::pager => "Full pages that snap one at a time, with dots; a carousel of cards."
        Route::splitter => "Two panes and a divider that drags between them."
        Route::adaptive => "Size classes, adaptive scopes, and a list beside its detail when there is room."
        Route::tabs => "Tabs over their pages, expandable sections, and a navigation stack."
        Route::dock => "Panels docked in splits and tab groups, dragged between them."
        Route::data_grid => "Sortable columns, row selection and thousands of rows."
        Route::file_tree => "Folders that expand, files to select, keyboard navigation."
        Route::viewer => "Content to pan and zoom by drag, pinch, wheel and keys."
        Route::gestures => "Swipe rows, reorderable lists, taps, double taps, long presses and drags."
        Route::drag_drop => "Sources that carry text, targets that accept kinds, previews that follow."
        Route::menus => "Popup menus, context menus, a menu bar and popovers."
        Route::dialogs => "A modal dialog, and sheets from every edge with detents."
        Route::notices => "A toast that announces itself and leaves, and tooltips on hover."
        Route::windows => "Mini programs in windows of their own, each with its own state."
        Route::typography => "Sizes, weights, styles, families, line height, wrapping, ellipsis, selection."
        Route::rich_text => "Spans with their own style, raised and struck text, links in a paragraph."
        Route::documents => "Markdown and HTML rendered as native text, headings and lists."
        Route::images => "Raster and vector images in every fit, tinted, as backgrounds."
        Route::icons => "Vector icons tinted by the theme, at every size."
        Route::avatars => "Initials and photos, counts and dots."
        Route::progress => "Bars and rings with and without a value, spinners and skeletons."
        Route::video => "A clip played by the platform's player under the framework's controls."
        Route::shader => "A brush written in .vs, its parameters driven by state."
        Route::materials => "Fills, gradients, borders, corners, shadows, glass and ink on it."
        Route::transitions => "Properties that move to their new value with an easing or a spring."
        Route::animations => "Imperative animations and keyframe tracks on a named node."
        Route::reduced_motion => "What the system's reduced motion setting changes, and what it keeps."
        Route::state => "State, computed values, actions and effects that run when values change."
        Route::tasks => "Work that runs off the view: sleeps, timers, cancellation and policies."
        Route::resources => "A value that loads: loading, ready and error, and a retry."
        Route::persistence => "State that outlives the run of the app."
        Route::i18n => "Translated messages with plurals and dates, right-to-left layout."
        Route::theme => "The theme's colors, type, spacing and radii, and the scheme it follows."
        Route::environment => "What the view knows of its window: size class, insets, input and more."
        Route::semantics => "Roles, names, hints, values, live regions, merged rows and hidden decoration."
        Route::focus => "Focus order, focus scopes that trap, shortcuts, and keyboard paths."
    }
}

export fn keywords(page: Route) -> String {
    match page {
        Route::home => ""
        Route::buttons => "press click action"
        Route::toggles => "checkbox switch radio toggle"
        Route::chips => "chip tag filter"
        Route::sliders => "slider knob stepper range"
        Route::choices => "segmented select dropdown combo"
        Route::text_fields => "input text password number search"
        Route::color_picking => "color picker hue p3 hdr"
        Route::dates => "calendar date time picker"
        Route::forms => "form validation submit"
        Route::flex => "row column flex justify align"
        Route::wrap_grid => "wrap grid tracks areas"
        Route::stack => "stack absolute overlay layer"
        Route::scroll => "scroll snap sticky refresh"
        Route::virtual_list => "virtual list rows 100k"
        Route::lazy_grid => "grid masonry lanes lazy"
        Route::pager => "pager carousel pages dots"
        Route::splitter => "split pane divider"
        Route::adaptive => "adaptive responsive size class split"
        Route::tabs => "tabs disclosure accordion navigation"
        Route::dock => "dock panels ide"
        Route::data_grid => "table data grid columns"
        Route::file_tree => "tree folders files"
        Route::viewer => "zoom pan pinch viewer"
        Route::gestures => "swipe reorder gesture tap long press"
        Route::drag_drop => "drag drop dnd"
        Route::menus => "menu popup context menu bar popover"
        Route::dialogs => "modal dialog sheet bottom sheet"
        Route::notices => "toast snackbar tooltip"
        Route::windows => "window multiple mini program popup"
        Route::typography => "text font typography"
        Route::rich_text => "spans rich text link"
        Route::documents => "markdown html document"
        Route::images => "image svg picture fit"
        Route::icons => "icon svg glyph"
        Route::avatars => "avatar badge count"
        Route::progress => "progress spinner skeleton loading"
        Route::video => "video player media"
        Route::shader => "shader gpu brush"
        Route::materials => "glass blur gradient shadow material corner smooth concentric ink"
        Route::transitions => "transition easing spring animation"
        Route::animations => "animation keyframes animate"
        Route::reduced_motion => "reduced motion accessibility"
        Route::state => "state computed effect action"
        Route::tasks => "task async timer"
        Route::resources => "resource loading error"
        Route::persistence => "persist storage save"
        Route::i18n => "i18n rtl locale translate"
        Route::theme => "theme dark light colors"
        Route::environment => "env environment size safe area"
        Route::semantics => "accessibility semantics screen reader"
        Route::focus => "focus keyboard shortcut tab"
    }
}

// Whether `page` answers `query`: a title, summary or keyword holding it,
// whatever its case.
export fn matches(page: Route, query: String) -> Bool {
    let q = query.trim().to_lowercase()
    if q.is_empty() { return true }
    title(page).to_lowercase().contains(q) || summary(page).to_lowercase().contains(q) || keywords(page).contains(q)
}

// The pages answering `query`.
export fn found(query: String) -> List<Route> {
    let mut out: List<Route> = []
    for page in all_pages() {
        if matches(page, query) { out.push(page) }
    }
    out
}
