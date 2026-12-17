// Dates and times: a month calendar, a date field whose calendar opens
// below it, a range of days on either, a time picker and a wheel of
// options.

import gallery::Route
import kit::{Page, Sample, Readout}

fn two(n: U32) -> String {
    if n < 10 { "0{n}" } else { "{n}" }
}

fn day_text(day: Option<Date>) -> String {
    match day {
        Some(d) => "{d.year}-{two(d.month)}-{two(d.day)}"
        None => "none"
    }
}

fn range_text(range: Option<DateRange>) -> String {
    match range {
        Some(r) => "{day_text(Some(r.start))} – {day_text(Some(r.end))}"
        None => "none"
    }
}

fn time_text(at: Option<Time>) -> String {
    match at {
        Some(t) => "{two(t.hour)}:{two(t.minute)}"
        None => "none"
    }
}

fn sizes() -> List<String> {
    ["XS", "S", "M", "L", "XL", "XXL"]
}

export component DatesPage {
    state day: Option<Date> = Some(Date { year: 2026, month: 11, day: 12 })
    state due: Option<Date> = None
    state at: Option<Time> = Some(Time { hour: 9, minute: 30 })
    state stay: Option<DateRange> = Some(DateRange {
        start: Date { year: 2026, month: 11, day: 12 }
        end: Date { year: 2026, month: 11, day: 15 }
    })
    state trip: Option<DateRange> = None
    state numbers = false
    state size: U32 = 2

    view {
        Page {
            page: dates
            Sample {
                title: "Calendar"
                caption: "One month as six weeks: the buttons and Page Up and Page Down move a month, the arrows a day or a week. Its weeks start on the locale's first day; ISO week numbers may lead them."
                CheckBox("Week numbers") { bind checked <=> numbers }
                Calendar { label: "Calendar"; week_numbers: numbers; bind value <=> day }
                Readout { label: "picked"; value: day_text(day) }
            }
            Sample {
                title: "Date picker"
                caption: "A field showing a date; a press on it, Space or Enter opens a calendar below it to pick another, and Escape closes it unchanged."
                DatePicker { width: 260dp; label: "Due"; placeholder: "Due date"; bind value <=> due }
                Readout { label: "due"; value: day_text(due) }
            }
            Sample {
                title: "Date range"
                caption: "A RangeCalendar picks a range: a first press its start, a second its end, the days between on a band. A drag across the days picks one too, and Shift with the arrows moves its end; min_days and max_days bound how long it is. A DateRangePicker holds one in a field."
                RangeCalendar { label: "Stay"; min_days: 2; max_days: 14; bind value <=> stay }
                Readout { label: "stay"; value: range_text(stay) }
                DateRangePicker { width: 300dp; label: "Trip"; placeholder: "Trip dates"; bind value <=> trip }
                Readout { label: "trip"; value: range_text(trip) }
            }
            Sample {
                title: "Time picker"
                caption: "Hours and minutes as spin fields in the locale's hour cycle; the arrows step each one, minute_step sets how far."
                TimePicker { label: "Alarm"; minute_step: 5; bind value <=> at }
                Readout { label: "time"; value: time_text(at) }
            }
            Sample {
                title: "Wheel picker"
                caption: "Options on a wheel that scrolls and snaps one under the band; a press on one turns it there, and the arrows step it."
                WheelPicker { label: "Size"; options: sizes(); bind selected <=> size }
                Readout { label: "size"; value: "{sizes().get(size as I64) ?? ""}, {size + 1} of {sizes().len()}" }
            }
        }
    }
}
