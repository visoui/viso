// Language and direction: messages in the reader's language with its
// plural rules, numbers and dates, and layouts that mirror right to left.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Outlined}
import viso::i18n::tr

fn who_of(at: U32) -> String {
    match at {
        0 => "she"
        1 => "he"
        _ => "they"
    }
}

export component I18nPage {
    state count = 1
    state rank = 2
    state amount: F64 = 1234567.5
    state who: U32 = 0
    state rtl = false

    computed direction: String = match env.layout_direction {
        LayoutDirection::ltr => "ltr"
        LayoutDirection::rtl => "rtl"
    }

    view {
        Page {
            page: Route::i18n
            Sample {
                title: "Messages"
                caption: "tr(\"key\", name: value) finds the message in the catalog for the reader's locale (i18n/en.toml, de.toml, ar.toml here), falling back along the CLDR chain to the source. Plurals, ordinals and selects follow that language's rules; numbers, dates and times its formats."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    Readout { label: "env.locale"; value: env.locale.tag }
                    Readout { label: "env.layout_direction"; value: direction }
                }
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Stepper { value: count as F64; min: Option::Some(0.0); max: Option::Some(200.0); label: "Messages"; on changed(v) { count = v.value as I64 } }
                    Stepper { value: rank as F64; min: Option::Some(1.0); max: Option::Some(30.0); label: "Place"; on changed(v) { rank = v.value as I64 } }
                    SegmentedControl {
                        width: 220dp
                        max_width: 100%
                        semantics.label: "Who"
                        bind selected <=> who
                        Text("she")
                        Text("he")
                        Text("they")
                    }
                }
                Column {
                    width: fill
                    gap: 6dp
                    padding: 14dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    Text(tr("gallery.greeting", name: "Ada")) { font_size: 16sp; font_weight: FontWeight::semibold }
                    Text(tr("gallery.unread", count: count))
                    Text(tr("gallery.place", rank: rank))
                    Text(tr("gallery.pronoun", who: who_of(who)))
                    Text(tr("gallery.price", amount: amount))
                    Text(tr("gallery.due", day: Date { year: 2026, month: 11, day: 3 }))
                    Text(tr("gallery.alarm", at: Time { hour: 7, minute: 30 }))
                }
            }
            Sample {
                title: "Right to left"
                caption: "Layout is written in start and end: an AdaptiveScope with layout_direction mirrors its subtree — rows run from the right, sliders grow leftward, chevrons turn — while text inside is ordered by its own script. Focus order stays the source order."
                CheckBox("Right to left") { bind checked <=> rtl }
                AdaptiveScope {
                    width: fill
                    gap: 10dp
                    padding: 14dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    layout_direction: if rtl { Option::Some(LayoutDirection::rtl) } else { Option::None }
                    Row {
                        width: fill
                        gap: 10dp
                        align: Align::center
                        Avatar { name: "Layla Ahmed" }
                        Column {
                            width: fill
                            gap: 2dp
                            Text("ليلى أحمد") { font_weight: FontWeight::semibold }
                            Text("The meeting is at 10:30, مرحبا!") { color: theme.colors.muted; font_size: 13sp }
                        }
                        Svg(asset("icons/chevron.svg")) { width: 16dp; height: 16dp; tint: Option::Some(theme.colors.muted) }
                    }
                    Row {
                        width: fill
                        gap: 10dp
                        align: Align::center
                        Text("Volume")
                        Slider { width: fill; value: 0.3; semantics.label: "Volume" }
                    }
                    Row {
                        gap: 8dp
                        Button("One") { styles: [Outlined] }
                        Button("Two") { styles: [Outlined] }
                        Button("שָׁלוֹם") { styles: [Outlined] }
                    }
                }
            }
            Note { text: "The reader's locale comes from the system; .vs reads it as env.locale and cannot set it. The catalogs here show in German or Arabic when the system is set to one of them." }
        }
    }
}
