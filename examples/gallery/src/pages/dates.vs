// Dates and times: a month calendar, a date field whose calendar opens
// below it, and a time picker. These are Rust widgets the page shows
// through the gallery's samples package.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

export component DatesPage {
    state day = "2026-11-12"
    state due = ""
    state at = "09:30"
    state numbers = false

    view {
        Page {
            page: Route::dates
            Sample {
                title: "Calendar"
                caption: "One month as six weeks: the buttons and Page Up and Page Down move a month, the arrows a day or a week. Its weeks start on the locale's first day; ISO week numbers may lead them."
                CheckBox("Week numbers") { bind checked <=> numbers }
                CalendarSample { week_numbers: numbers; bind value <=> day }
                Readout { label: "picked"; value: day }
            }
            Sample {
                title: "Date picker"
                caption: "A field showing a date, a calendar opening below it to pick another; typing a date into it works too."
                DatePickerSample { width: 260dp; placeholder: "Due date"; bind value <=> due }
                Readout { label: "due"; value: if due == "" { "none" } else { due } }
            }
            Sample {
                title: "Time picker"
                caption: "Hours and minutes as spin fields in the locale's hour cycle; the arrows step each one."
                TimePickerSample { bind value <=> at }
                Readout { label: "time"; value: at }
            }
            Note { text: "viso::widgets::calendar, date_picker and time_picker are Rust widgets; .vs does not name them yet. The pages show them through Rust widgets of a native package, whose two-way values bind to the page's state as any control's do." }
        }
    }
}
