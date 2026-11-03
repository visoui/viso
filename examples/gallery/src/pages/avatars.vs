// Avatars and badges: people shown by photo or initials, and counts or
// dots that mark something new.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Outlined}

export component AvatarsPage {
    state count = 5

    view {
        Page {
            page: Route::avatars
            Sample {
                title: "Avatars"
                caption: "An Avatar shows its photo cropped to a circle, or the initials of the first and last words of the name on a color the name picks, the same name always the same color."
                Wrap {
                    gap: 12dp
                    row_gap: 12dp
                    align: Align::center
                    Avatar { name: "Ada Lovelace"; image: Option::Some(asset("photos/portrait.png")) }
                    Avatar { name: "Grace Hopper" }
                    Avatar { name: "Alan Turing" }
                    Avatar { name: "Edsger W. Dijkstra" }
                    Avatar { name: "Barbara Liskov" }
                    Avatar { name: "ليلى أحمد" }
                }
                Row {
                    gap: 12dp
                    align: Align::end
                    Avatar { name: "Ken Thompson"; width: 24dp; height: 24dp }
                    Avatar { name: "Ken Thompson"; width: 40dp; height: 40dp }
                    Avatar { name: "Ken Thompson"; width: 64dp; height: 64dp }
                    Avatar { name: "Ken Thompson"; width: 88dp; height: 88dp; corner_radius: 20dp }
                }
            }
            Sample {
                title: "Badges"
                caption: "A Badge counts up to its max and then shows max+; with no count it is a dot. Stacked on an icon or an avatar it marks it."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Stepper { value: count as F64; min: Option::Some(0.0); max: Option::Some(150.0); step: 5.0; label: "Count"; on changed(v) { count = v.value as I64 } }
                    Badge { count: Option::Some(count as I32) }
                    Badge { count: Option::Some(count as I32); max: 9; tint: Option::Some(#3b6cf0) }
                    Badge {}
                    Badge { count: Option::Some(count as I32); label: "{count} new"; tint: Option::Some(#0ca678) }
                }
                Wrap {
                    gap: 28dp
                    row_gap: 28dp
                    align: Align::center
                    Stack {
                        width: 40dp
                        height: 40dp
                        Stack {
                            width: 40dp
                            height: 40dp
                            corner_radius: 10dp
                            background: theme.colors.background
                            content_align: Alignment2D::center
                            Svg(asset("icons/bell.svg")) { width: 22dp; height: 22dp; tint: Option::Some(theme.colors.foreground); semantics.label: "Notifications" }
                        }
                        Badge { count: Option::Some(count as I32); stack.align: Alignment2D::top_end; margin: EdgeInsets { top: -6dp, end: -8dp } }
                    }
                    Stack {
                        width: 48dp
                        height: 48dp
                        Avatar { name: "Grace Hopper"; width: 48dp; height: 48dp }
                        Badge { tint: Option::Some(#0ca678); label: "Online"; width: 12dp; height: 12dp; border: Border { width: 2dp, color: theme.colors.surface }; stack.align: Alignment2D::bottom_end }
                    }
                    Stack {
                        width: 40dp
                        height: 40dp
                        Stack {
                            width: 40dp
                            height: 40dp
                            corner_radius: 10dp
                            background: theme.colors.background
                            content_align: Alignment2D::center
                            Svg(asset("icons/mail.svg")) { width: 22dp; height: 22dp; tint: Option::Some(theme.colors.foreground); semantics.label: "Mail" }
                        }
                        Badge { stack.align: Alignment2D::top_end }
                    }
                }
            }
        }
    }
}
