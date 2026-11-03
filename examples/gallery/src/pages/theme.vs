// The theme: the palette, type, spacing, radii, shadows and motion every
// view reads, and the app's choice of a light or dark scheme.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined, Tonal}
import viso::appearance::{prefer_light, prefer_dark, follow_system}

// A color of the palette, named.
component Token {
    input name: String
    input color: Color

    view {
        Column {
            width: 120dp
            gap: 4dp
            Stack {
                width: fill
                height: 44dp
                corner_radius: 10dp
                background: color
                border: Border { width: 1dp, color: theme.colors.outline }
            }
            Text(name) { font_size: 11sp; font_family: FontFamily::monospace; color: theme.colors.muted }
        }
    }
}

export component ThemePage {
    state chosen: U32 = 2

    computed scheme: String = match env.color_scheme {
        ColorScheme::light => "light"
        ColorScheme::dark => "dark"
    }

    view {
        Page {
            page: Route::theme
            Sample {
                title: "Light and dark"
                caption: "The window follows the system's scheme until the app picks one: prefer_light() and prefer_dark() hold it, follow_system() lets it follow again. env.color_scheme reads the scheme in effect; everything that reads theme repaints, nothing is laid out again."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    SegmentedControl {
                        width: 280dp
                        max_width: 100%
                        semantics.label: "Color scheme"
                        bind selected <=> chosen
                        on selected_changed(e) {
                            match e.value {
                                0 => { prefer_light() }
                                1 => { prefer_dark() }
                                _ => { follow_system() }
                            }
                        }
                        Text("Light")
                        Text("Dark")
                        Text("System")
                    }
                    Readout { label: "env.color_scheme"; value: scheme }
                }
            }
            Sample {
                title: "Colors"
                caption: "theme.colors is the palette the controls draw with by default; the pages of this gallery read it too, so they follow the scheme."
                Wrap {
                    width: fill
                    gap: 10dp
                    row_gap: 12dp
                    Token { name: "background"; color: theme.colors.background }
                    Token { name: "foreground"; color: theme.colors.foreground }
                    Token { name: "surface"; color: theme.colors.surface }
                    Token { name: "on_surface"; color: theme.colors.on_surface }
                    Token { name: "primary"; color: theme.colors.primary }
                    Token { name: "on_primary"; color: theme.colors.on_primary }
                    Token { name: "primary_hover"; color: theme.colors.primary_hover }
                    Token { name: "accent"; color: theme.colors.accent }
                    Token { name: "muted"; color: theme.colors.muted }
                    Token { name: "outline"; color: theme.colors.outline }
                    Token { name: "error"; color: theme.colors.error }
                    Token { name: "on_error"; color: theme.colors.on_error }
                    Token { name: "focus_ring"; color: theme.colors.focus_ring }
                    Token { name: "scrim"; color: theme.colors.scrim }
                }
            }
            Sample {
                title: "Type, space, radii and shadows"
                caption: "theme.typography sizes text relative to its base; spacing, radius and elevation are the scales layouts and cards reach for."
                Column {
                    gap: 4dp
                    Text("Headline") { font_size: theme.typography.headline_size; font_weight: FontWeight::bold }
                    Text("Title") { font_size: theme.typography.title_size; font_weight: FontWeight::semibold }
                    Text("Body at the base size") { font_size: theme.typography.base_size }
                    Text("Caption") { font_size: theme.typography.caption_size; color: theme.colors.muted }
                }
                Row {
                    gap: 16dp
                    align: Align::end
                    Stack { width: theme.spacing.xsmall * 4.0; height: 24dp; background: theme.colors.primary }
                    Stack { width: theme.spacing.small * 4.0; height: 24dp; background: theme.colors.primary }
                    Stack { width: theme.spacing.medium * 4.0; height: 24dp; background: theme.colors.primary }
                    Stack { width: theme.spacing.large * 4.0; height: 24dp; background: theme.colors.primary }
                    Stack { width: theme.spacing.xlarge * 4.0; height: 24dp; background: theme.colors.primary }
                    Text("spacing × 4") { font_size: 12sp; color: theme.colors.muted }
                }
                Row {
                    gap: 18dp
                    padding: EdgeInsets { top: 6dp, bottom: 10dp }
                    Stack { width: 90dp; height: 60dp; corner_radius: theme.radius.small; background: theme.colors.background; shadow: theme.elevation.low }
                    Stack { width: 90dp; height: 60dp; corner_radius: theme.radius.medium; background: theme.colors.background; shadow: theme.elevation.medium }
                    Stack { width: 90dp; height: 60dp; corner_radius: theme.radius.large; background: theme.colors.background; shadow: theme.elevation.high }
                }
            }
            Note { text: "A package can declare its own theme with theme Name {{ colors = ColorPalette {{ .. }} }}; the app's choice of scheme applies to the default themes, and an app with its own theme keeps it." }
        }
    }
}
