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
    [controls, layout, overlays, content, motion, access]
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
        Category::controls => [buttons, toggles, chips, sliders, choices, text_fields, color_picking, dates, forms]
        Category::layout => [flex, wrap_grid, stack, scroll, virtual_list, lazy_grid, pager, splitter, adaptive, tabs, dock, data_grid, file_tree, viewer, gestures, drag_drop]
        Category::overlays => [menus, dialogs, notices, windows]
        Category::content => [typography, rich_text, documents, images, icons, avatars, progress, video, Route::shader, materials]
        Category::motion => [transitions, animations, reduced_motion, state, tasks, resources, persistence, i18n, Route::theme, environment]
        Category::access => [semantics, focus]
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
        Route::home => controls
        Route::buttons => controls
        Route::toggles => controls
        Route::chips => controls
        Route::sliders => controls
        Route::choices => controls
        Route::text_fields => controls
        Route::color_picking => controls
        Route::dates => controls
        Route::forms => controls
        Route::flex => layout
        Route::wrap_grid => layout
        Route::stack => layout
        Route::scroll => layout
        Route::virtual_list => layout
        Route::lazy_grid => layout
        Route::pager => layout
        Route::splitter => layout
        Route::adaptive => layout
        Route::tabs => layout
        Route::dock => layout
        Route::data_grid => layout
        Route::file_tree => layout
        Route::viewer => layout
        Route::gestures => layout
        Route::drag_drop => layout
        Route::menus => overlays
        Route::dialogs => overlays
        Route::notices => overlays
        Route::windows => overlays
        Route::typography => content
        Route::rich_text => content
        Route::documents => content
        Route::images => content
        Route::icons => content
        Route::avatars => content
        Route::progress => content
        Route::video => content
        Route::shader => content
        Route::materials => content
        Route::transitions => motion
        Route::animations => motion
        Route::reduced_motion => motion
        Route::state => motion
        Route::tasks => motion
        Route::resources => motion
        Route::persistence => motion
        Route::i18n => motion
        Route::theme => motion
        Route::environment => motion
        Route::semantics => access
        Route::focus => access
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
        Route::dialogs => "Dialogs & sheets"
        Route::notices => "Notices"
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
        Route::buttons => "Filled, tonal, outlined and text buttons; disabled; access keys; icon buttons; a split button, a speed dial and a toolbar."
        Route::toggles => "Check boxes, switches and radio groups, each bound both ways to a state."
        Route::chips => "Filter chips that select, input chips that remove, a tag field, and action chips."
        Route::sliders => "Sliders with steps, marks and an origin; a knob; steppers; a range slider; a star rating."
        Route::choices => "A segmented control, a select, a multi-select, a combo box that filters as you type, a tree select and a transfer."
        Route::text_fields => "Single and multi-line input, secure entry, input kinds, verification codes, limits, numbers and search."
        Route::color_picking => "A square or a wheel of hue, with or without opacity, bound to a color; wide-gamut and HDR colors."
        Route::dates => "Calendars for a day or a range, date and time pickers, and a wheel picker."
        Route::forms => "Validation as computed values, errors in a live region, a submit that runs as a task, and a property inspector."
        Route::flex => "Main-axis justification, cross-axis alignment, gaps and weighted fill."
        Route::wrap_grid => "Rows that wrap, track grids with spans, named areas and adaptive columns."
        Route::stack => "Layers aligned in one box, and children placed by their insets."
        Route::scroll => "Vertical and horizontal viewports, snapping, sticky headers, pull to refresh."
        Route::virtual_list => "A hundred thousand rows, of which only those in view are mounted."
        Route::lazy_grid => "A virtual list laid in lanes: a photo wall, and cards in masonry."
        Route::pager => "Full pages that snap one at a time, with dots; a carousel of cards; page numbers."
        Route::splitter => "Two panes and a divider that drags between them."
        Route::adaptive => "Size classes, adaptive scopes, and a list beside its detail when there is room."
        Route::tabs => "Tabs over their pages, expandable sections, an accordion, a breadcrumb, and a navigation stack."
        Route::dock => "Panels docked in splits and tab groups, dragged between them."
        Route::data_grid => "Sortable columns, row selection and thousands of rows."
        Route::file_tree => "Folders that expand, files to select, keyboard navigation."
        Route::viewer => "Content to pan and zoom by drag, pinch, wheel and keys."
        Route::gestures => "Swipe rows, reorderable lists, taps, double taps, long presses and drags."
        Route::drag_drop => "Sources that carry text, targets that accept kinds, previews that follow."
        Route::menus => "Popup menus, context menus, a radial menu, a menu bar, popovers, a command palette and a shortcut editor."
        Route::dialogs => "Alerts, confirmations and action sheets in a line, a modal, and sheets from every edge with detents."
        Route::notices => "A toast that announces itself and leaves, banners, empty states, tooltips and a guided tour."
        Route::windows => "Mini programs in windows of their own, each with its own state."
        Route::typography => "Sizes, weights, styles, families, line height, wrapping, ellipsis, selection."
        Route::rich_text => "Spans with their own style, raised and struck text, links in a paragraph."
        Route::documents => "Markdown and HTML rendered as native text, headings and lists."
        Route::images => "Raster and vector images in every fit, tinted, as backgrounds, and a QR code."
        Route::icons => "Vector icons tinted by the theme, at every size."
        Route::avatars => "Initials and photos, counts and dots."
        Route::progress => "Bars and rings with and without a value, spinners, skeletons, a timeline, a waveform, a voice wave and meters."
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
        Route::buttons => "press click action split menu speed dial fab toolbar overflow"
        Route::toggles => "checkbox switch radio toggle"
        Route::chips => "chip tag filter tagfield token"
        Route::sliders => "slider knob stepper range rating stars"
        Route::choices => "segmented select dropdown combo multiselect checkbox tree transfer shuttle"
        Route::text_fields => "input text password number search"
        Route::color_picking => "color picker hue p3 hdr"
        Route::dates => "calendar date range time picker wheel spinner"
        Route::forms => "form validation submit property inspector editor"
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
        Route::menus => "menu popup context radial pie ring menu bar popover command palette hotkey shortcut keybinding"
        Route::dialogs => "alert confirm action sheet modal dialog sheet bottom sheet"
        Route::notices => "toast snackbar banner alert empty state tooltip tour onboarding coach mark"
        Route::windows => "window multiple mini program popup"
        Route::typography => "text font typography"
        Route::rich_text => "spans rich text link"
        Route::documents => "markdown html document"
        Route::images => "image svg picture fit qr code barcode"
        Route::icons => "icon svg glyph chevron"
        Route::avatars => "avatar badge count"
        Route::progress => "progress spinner skeleton placeholder shimmer loading timeline steps waveform audio voice meter level needle gauge"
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
