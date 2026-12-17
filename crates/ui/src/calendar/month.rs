//! The [`Calendar`] control — a month of days to pick a date from.
//!
//! A calendar shows one month as six weeks: a header with the month and its
//! year between buttons to the month before and after, a row naming the
//! days of the week, and the weeks, each a row of seven days, the days of
//! the months either side quieter. Its weeks start on the day the locale's
//! do ([`viso_ui::calendar::first_weekday`]) unless
//! [`first_weekday`](Calendar::first_weekday) says otherwise, and may lead
//! with their ISO week numbers. The selected day sits on a disc, today in a
//! ring, and the day under the pointer on a faint disc.
//!
//! A click on a day picks it — one of a month either side shows that month.
//! The days are one Tab stop, landing on the selected day; the arrows move a
//! day (across, mirrored right to left) or a week (up and down), Home and
//! End to the start and end of the week, Page Up and Page Down a month, with
//! Shift a year, moving to the month they reach; Enter or Space picks. Days
//! before [`min`](Calendar::min), after [`max`](Calendar::max) or that
//! [`unavailable`](Calendar::unavailable) refuses show quieter, cannot be
//! picked, and the keys pass over them. Each pick fires `on_change` with the
//! date.
//!
//! Semantics: a group named by its label holding the two buttons and a
//! table named by the month — a row of column headers naming the days of
//! the week, then a row for each week whose cells are its days, each named
//! by its full date, announcing whether it is selected, with a hint for
//! today and for a day that cannot be picked.
//!
//! Invalidation: the date lives in one reactive cell, the month shown in
//! another; a structure hook relabels just the days whose date or look
//! changed, and marks each week's selected day and today.
//!
//! ```
//! use viso_ui::calendar::calendar;
//! use viso_ui::calendar::Date;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let due = calendar("Due")
//!     .value(Date::new(2026, 10, 24).unwrap())
//!     .min(Date::new(2026, 1, 1).unwrap())
//!     .week_numbers(true)
//!     .on_change(|_ev, date| {
//!         let _ = date;
//!     });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! due.build(&mut cx);
//! ```

use crate::ColorToken;
use crate::LengthToken;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::adaptive::EnvField;
use crate::calendar::{Date, DateRange, Days, NO_DATE, Weekday, first_weekday};
use crate::{
    Access, Align, Axis, BoxStyle, BuildCx, Component, DispatchPhase, EventCx, FlexStyle, FontSize,
    FontWeight, Handle, InteractionStyle, Justify, Key, LeafStyle, Length, LengthTerms, NodeId,
    PointerButtons, PointerPhase, Rgba, Role, SemanticState, Semantics, Sizing, StateId,
    StateValue, StructureCx, TextAlign, TextRequest, TextStyle,
};

use crate::glyphs::{chevron_end, chevron_start};

/// What runs with a picked date.
type SharedChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, Date)>>>>;

/// What a picker holding a calendar does once a pick is made.
type Done = RefCell<Option<Box<dyn Fn(&mut EventCx<'_>)>>>;

/// What runs with a picked range.
pub(crate) type SharedRangeChange =
    Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, DateRange)>>>>;

/// Which days cannot be picked.
type Refusal = Rc<dyn Fn(Date) -> bool>;

/// The weeks a month shows, and the days in each.
const WEEKS: usize = 6;
const DAYS: usize = 7;

/// The names a calendar gives months, days and its parts, and how it
/// writes a date.
#[derive(Debug, Clone)]
pub struct DateNames {
    /// January first.
    pub months: [String; 12],
    pub short_months: [String; 12],
    /// Monday first.
    pub weekdays: [String; 7],
    /// What heads each day's column, Monday first.
    pub short_weekdays: [String; 7],
    /// The buttons to the month before and the month after.
    pub previous: String,
    pub next: String,
    /// The hints on today and on a day that cannot be picked.
    pub today: String,
    pub unavailable: String,
    /// What a week number is called.
    pub week: String,
    /// A month and its year: "October 2026".
    pub title: fn(&DateNames, Date) -> String,
    /// A date in full: "Saturday, October 24, 2026".
    pub long: fn(&DateNames, Date) -> String,
    /// A date in brief: "Oct 24, 2026".
    pub short: fn(&DateNames, Date) -> String,
    /// A range in brief: "Nov 12 – 18, 2026", "Nov 28 – Dec 3, 2026".
    pub range: fn(&DateNames, DateRange) -> String,
    /// A range in full: "Thursday, November 12, 2026 to Wednesday,
    /// November 18, 2026".
    pub long_range: fn(&DateNames, DateRange) -> String,
}

fn strings<const N: usize>(names: [&str; N]) -> [String; N] {
    names.map(str::to_owned)
}

impl Default for DateNames {
    fn default() -> Self {
        DateNames {
            months: strings([
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ]),
            short_months: strings([
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]),
            weekdays: strings([
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday",
            ]),
            short_weekdays: strings(["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]),
            previous: "Previous month".to_owned(),
            next: "Next month".to_owned(),
            today: "Today".to_owned(),
            unavailable: "Unavailable".to_owned(),
            week: "Week".to_owned(),
            title: |names, d| format!("{} {}", names.month(d), d.year()),
            long: |names, d| {
                format!(
                    "{}, {} {}, {}",
                    names.weekday(d.weekday()),
                    names.month(d),
                    d.day(),
                    d.year()
                )
            },
            short: |names, d| {
                format!(
                    "{} {}, {}",
                    names.short_months[d.month() as usize - 1],
                    d.day(),
                    d.year()
                )
            },
            range: |names, r| {
                let (a, b) = (r.start, r.end);
                let month = |d: Date| &names.short_months[d.month() as usize - 1];
                if a == b {
                    (names.short)(names, a)
                } else if a.year() != b.year() {
                    format!("{} – {}", (names.short)(names, a), (names.short)(names, b))
                } else if a.month() != b.month() {
                    format!(
                        "{} {} – {} {}, {}",
                        month(a),
                        a.day(),
                        month(b),
                        b.day(),
                        b.year()
                    )
                } else {
                    format!("{} {} – {}, {}", month(a), a.day(), b.day(), b.year())
                }
            },
            long_range: |names, r| {
                format!(
                    "{} to {}",
                    (names.long)(names, r.start),
                    (names.long)(names, r.end)
                )
            },
        }
    }
}

impl DateNames {
    /// The name of `date`'s month.
    pub fn month(&self, date: Date) -> &str {
        &self.months[date.month() as usize - 1]
    }

    pub fn weekday(&self, day: Weekday) -> &str {
        &self.weekdays[day.index() as usize]
    }
}

/// How a calendar looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalendarStyle {
    /// The side of a day's square.
    pub cell: f32,
    pub font_size: f32,
    /// The month and year's size.
    pub title_size: f32,
    /// A day of the month shown.
    pub ink: Rgba,
    /// The days of other months, the column heads and the week numbers.
    pub quiet: Rgba,
    /// The day on the selected disc.
    pub selected_ink: Rgba,
    /// The selected disc and today's ring.
    pub accent: Rgba,
    /// The disc under the pointer, and under a button it is over.
    pub hover: Rgba,
    /// The band under a range's days.
    pub band: Rgba,
    /// The band while a range's end is being picked, the end it would take
    /// on the `band`'s disc.
    pub preview: Rgba,
}

impl Default for CalendarStyle {
    fn default() -> Self {
        CalendarStyle {
            cell: 36.0,
            font_size: 14.0,
            title_size: 15.0,
            ink: ColorToken::Foreground.rgba(),
            quiet: ColorToken::Muted.rgba(),
            selected_ink: ColorToken::OnPrimary.rgba(),
            accent: ColorToken::Primary.rgba(),
            hover: ColorToken::Muted.alpha(0.14),
            band: ColorToken::Primary.alpha(0.18),
            preview: ColorToken::Primary.alpha(0.08),
        }
    }
}

/// A month of days to pick a date from. Construct one with [`calendar`].
pub struct Calendar {
    pub(crate) label: String,
    pub(crate) value: Option<Date>,
    pub(crate) cell: Option<StateId>,
    pub(crate) min: Option<Date>,
    pub(crate) max: Option<Date>,
    pub(crate) unavailable: Option<Refusal>,
    pub(crate) first_weekday: Option<Weekday>,
    pub(crate) week_numbers: bool,
    pub(crate) today: Option<Date>,
    pub(crate) names: DateNames,
    pub(crate) style: CalendarStyle,
    pub(crate) on_change: SharedChange,
}

/// A calendar named `label` with no date picked, showing this month.
pub fn calendar(label: impl Into<String>) -> Calendar {
    Calendar {
        label: label.into(),
        value: None,
        cell: None,
        min: None,
        max: None,
        unavailable: None,
        first_weekday: None,
        week_numbers: false,
        today: None,
        names: DateNames::default(),
        style: CalendarStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

impl Calendar {
    /// Run `handler` with each date picked.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, Date) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Start with `date` picked, showing its month.
    pub fn value(mut self, date: Date) -> Self {
        self.value = Some(date);
        self
    }

    /// Keep the date in `cell`, which it shows and writes: the date's
    /// [`Date::to_state`], [`NO_DATE`] for none.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }

    /// Let no day before `date` be picked.
    pub fn min(mut self, date: Date) -> Self {
        self.min = Some(date);
        self
    }

    /// Let no day after `date` be picked.
    pub fn max(mut self, date: Date) -> Self {
        self.max = Some(date);
        self
    }

    /// Let no day be picked that `refuse` refuses.
    pub fn unavailable(mut self, refuse: impl Fn(Date) -> bool + 'static) -> Self {
        self.unavailable = Some(Rc::new(refuse));
        self
    }

    /// Start the weeks on `day` rather than the locale's first.
    pub fn first_weekday(mut self, day: Weekday) -> Self {
        self.first_weekday = Some(day);
        self
    }

    /// Lead each week with its ISO week number.
    pub fn week_numbers(mut self, on: bool) -> Self {
        self.week_numbers = on;
        self
    }

    /// Ring `date` as today rather than the system clock's.
    pub fn today(mut self, date: Date) -> Self {
        self.today = Some(date);
        self
    }

    /// Name the months, the days and its parts, and write dates, as `names`
    /// do.
    pub fn names(mut self, names: DateNames) -> Self {
        self.names = names;
        self
    }

    /// Replace the whole [`CalendarStyle`].
    pub fn style(mut self, style: CalendarStyle) -> Self {
        self.style = style;
        self
    }
}

/// How a day shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    /// A day of the month shown.
    Plain,
    /// A day of a month either side.
    Other,
    Selected,
    /// A day inside a range, between its ends.
    Banded,
    /// One that cannot be picked.
    Off,
}

/// What a range calendar keeps beside its start, the value cell.
pub(crate) struct Span {
    /// The range's last day; [`NO_DATE`] while it is being picked.
    pub(crate) end: StateId,
    /// The day the pointer or the focus is on while the end is picked,
    /// previewing the range; [`NO_DATE`] for none.
    preview: StateId,
    /// The day the range was started from: the end Shift with the arrows
    /// keeps.
    anchor: Cell<Option<Date>>,
    /// The day a press started a range on, for its release over another to
    /// end it.
    pressed: Cell<Option<Date>>,
    min_days: u32,
    max_days: u32,
    on_change: SharedRangeChange,
}

impl Span {
    /// Whether a range from `anchor` to `date` holds as many days as it may.
    fn fits(&self, anchor: Date, date: Date) -> bool {
        let n = DateRange::new(anchor, date).days();
        n >= self.min_days && n <= self.max_days
    }
}

/// What a range calendar is built with.
pub(crate) struct SpanSeed {
    pub(crate) end: StateId,
    pub(crate) min_days: u32,
    pub(crate) max_days: u32,
    pub(crate) on_change: SharedRangeChange,
}

/// What a calendar shares between its handlers and its hook.
pub(crate) struct Month {
    /// The picked date and the month shown, a [`Date::month_index`].
    pub(crate) value: StateId,
    month: StateId,
    /// The day the grid starts on, and the weeks' first day.
    pub(crate) start: Cell<Date>,
    first: Cell<Weekday>,
    fixed_first: Option<Weekday>,
    min: Option<Date>,
    max: Option<Date>,
    unavailable: Option<Refusal>,
    today: Option<Date>,
    title: NodeId,
    table: NodeId,
    pub(crate) previous: NodeId,
    pub(crate) next: NodeId,
    heads: [NodeId; DAYS],
    weeks: [NodeId; WEEKS],
    numbers: Option<[NodeId; WEEKS]>,
    days: [[NodeId; DAYS]; WEEKS],
    /// What each day last showed.
    shown: RefCell<[Option<(Date, Look)>; WEEKS * DAYS]>,
    names: DateNames,
    style: CalendarStyle,
    on_change: SharedChange,
    /// A range calendar's end and its picking.
    pub(crate) span: Option<Span>,
    /// What a picker holding it does once a date or a range is picked, before
    /// it reports: close its panel.
    pub(crate) done: Done,
}

impl Month {
    /// Run what a picker holding it does once a pick is made.
    fn finish(&self, ev: &mut EventCx<'_>) {
        if let Some(done) = self.done.borrow().as_ref() {
            done(ev);
        }
    }

    /// While a range's end is picked, preview the range to `date`.
    fn preview(&self, ev: &mut EventCx<'_>, date: Date) {
        let Some(span) = &self.span else { return };
        let picking = Date::of_state(ev.get(self.value)).is_some()
            && Date::of_state(ev.get(span.end)).is_none();
        let to = if picking {
            date.to_state()
        } else {
            StateValue::Int(NO_DATE)
        };
        if ev.get(span.preview) != Some(to) {
            ev.set(span.preview, to);
        }
    }

    /// Whether `date` may be picked.
    fn available(&self, date: Date) -> bool {
        self.min.is_none_or(|m| date >= m)
            && self.max.is_none_or(|m| date <= m)
            && self.unavailable.as_ref().is_none_or(|refuse| !refuse(date))
    }

    fn day(&self, k: usize) -> NodeId {
        self.days[k / DAYS][k % DAYS]
    }

    /// The month shown, as its first.
    fn shown_month(&self, value: Option<StateValue>) -> Date {
        match value {
            Some(StateValue::Int(m)) => Date::of_month_index(m),
            _ => Date::today().first_of_month(),
        }
    }

    /// Turn to the month of the date the value cell holds, when it holds one:
    /// a date set from outside shows where it falls.
    fn follow(&self, s: &mut StructureCx<'_>) {
        if let Some(date) = Date::of_state(s.states.get(self.value)) {
            let index = StateValue::Int(date.month_index());
            if s.states.get(self.month) != Some(index) {
                s.states.set(self.month, index);
            }
        }
    }

    /// Show the month and the date the cells hold.
    fn show(&self, s: &mut StructureCx<'_>) {
        let first = self
            .fixed_first
            .unwrap_or_else(|| first_weekday(&s.states.env().environment().locale));
        self.first.set(first);
        let month = self.shown_month(s.states.get(self.month));
        let start = month.grid_start(first);
        self.start.set(start);
        let picked = Date::of_state(s.states.get(self.value));
        // A range calendar's range, or the one its end being picked would
        // make, and the day it was started from while its end is picked.
        let mut range = None;
        let mut anchor = None;
        if let Some(span) = &self.span {
            match (picked, Date::of_state(s.states.get(span.end))) {
                (Some(a), Some(b)) => range = Some((DateRange::new(a, b), false)),
                (Some(a), None) => {
                    anchor = Some(a);
                    range = Date::of_state(s.states.get(span.preview))
                        .filter(|&p| p != a && span.fits(a, p) && self.available(p))
                        .map(|p| (DateRange::new(a, p), true));
                }
                _ => {}
            }
        }
        let ends_too_near = |date: Date| {
            anchor.is_some_and(|a| {
                date != a && self.span.as_ref().is_some_and(|span| !span.fits(a, date))
            })
        };
        let today = self.today.unwrap_or_else(Date::today);
        let style = &self.style;
        let title = (self.names.title)(&self.names, month);
        if s.store
            .semantics(self.table)
            .and_then(|t| t.label.as_deref())
            != Some(&title)
        {
            s.store.set_text(
                self.title,
                line(
                    &title,
                    style.title_size,
                    style.ink,
                    FontWeight(600),
                    TextAlign::Center,
                    None,
                ),
            );
            s.store
                .set_semantics(self.table, Semantics::role(Role::Table).with_label(title));
        }
        for (i, &head) in self.heads.iter().enumerate() {
            let day = first.after(i as u32);
            let name = &self.names.short_weekdays[day.index() as usize];
            s.store.set_text(
                head,
                line(
                    name,
                    style.font_size * 0.85,
                    style.quiet,
                    FontWeight(500),
                    TextAlign::Center,
                    Some(style.cell),
                ),
            );
            s.store.set_semantics(
                head,
                Semantics::role(Role::ColumnHeader).with_label(self.names.weekday(day)),
            );
        }
        let mut shown = self.shown.borrow_mut();
        for (w, &row) in self.weeks.iter().enumerate() {
            let mut marks = Days::new(u8::from(self.numbers.is_some()), style.accent, style.hover);
            if let Some((_, preview)) = range {
                marks.band_fill = if preview { style.preview } else { style.band };
                marks.end_fill = if preview { style.band } else { style.accent };
            }
            for d in 0..DAYS {
                let k = w * DAYS + d;
                let date = start.add_days(k as i32);
                let in_month = date.month() == month.month();
                let settled = range.filter(|&(_, preview)| !preview).map(|(r, _)| r);
                let refused = !self.available(date);
                let look = if refused {
                    Look::Off
                } else if picked == Some(date)
                    || settled.is_some_and(|r| date == r.start || date == r.end)
                {
                    Look::Selected
                } else if settled.is_some_and(|r| r.contains(date)) {
                    Look::Banded
                } else if ends_too_near(date) {
                    Look::Off
                } else if !in_month {
                    Look::Other
                } else {
                    Look::Plain
                };
                if picked == Some(date) && in_month {
                    marks.selected = Some(d as u8);
                }
                if let Some((r, _)) = range.filter(|_| in_month && !refused) {
                    let other = if picked == Some(r.start) {
                        r.end
                    } else {
                        r.start
                    };
                    if date == other && picked != Some(other) {
                        marks.end = Some(d as u8);
                    }
                    if r.contains(date) {
                        let (first, last) = marks.band.unwrap_or((d as u8, d as u8));
                        marks.band = Some((first.min(d as u8), last.max(d as u8)));
                        if date == r.start {
                            marks.band_ends.0 = true;
                        }
                        if date == r.end {
                            marks.band_ends.1 = true;
                        }
                    }
                }
                if date == today && month.month() == date.month() {
                    marks.today = Some(d as u8);
                }
                if shown[k] == Some((date, look)) {
                    continue;
                }
                let cell = self.day(k);
                let (ink, weight) = match look {
                    Look::Plain | Look::Banded => (style.ink, FontWeight(400)),
                    Look::Selected if date.month() == month.month() => {
                        (style.selected_ink, FontWeight(600))
                    }
                    Look::Selected | Look::Other => (style.quiet, FontWeight(400)),
                    Look::Off => (crate::theme::fade(style.quiet, 0.45), FontWeight(400)),
                };
                s.store.set_text(
                    cell,
                    line(
                        &date.day().to_string(),
                        style.font_size,
                        ink,
                        weight,
                        TextAlign::Center,
                        Some(style.cell),
                    ),
                );
                let mut semantics =
                    Semantics::role(Role::Cell).with_label((self.names.long)(&self.names, date));
                if refused {
                    semantics.hint = Some(self.names.unavailable.clone());
                } else if date == today {
                    semantics.hint = Some(self.names.today.clone());
                }
                s.store.set_semantics(cell, semantics);
                s.store.set_semantic_state(
                    cell,
                    SemanticState {
                        selected: Some(matches!(look, Look::Selected | Look::Banded)),
                        ..SemanticState::default()
                    },
                );
                shown[k] = Some((date, look));
            }
            s.store.set_days(row, marks);
            if let Some(numbers) = self.numbers {
                // The week's number is its Thursday's, whichever day it
                // starts on.
                let thursday = (0..DAYS)
                    .map(|d| start.add_days((w * DAYS + d) as i32))
                    .find(|d| d.weekday() == Weekday::Thursday)
                    .unwrap_or(start);
                let n = thursday.iso_week();
                s.store.set_text(
                    numbers[w],
                    line(
                        &n.to_string(),
                        style.font_size * 0.8,
                        style.quiet,
                        FontWeight(400),
                        TextAlign::Center,
                        Some(style.cell),
                    ),
                );
                s.store.set_semantics(
                    numbers[w],
                    Semantics::role(Role::Label).with_label(format!("{} {n}", self.names.week)),
                );
            }
        }
        let before = month.add_days(-1);
        let after = month.add_months(1);
        s.store
            .set_enabled(self.previous, self.min.is_none_or(|m| before >= m));
        s.store
            .set_enabled(self.next, self.max.is_none_or(|m| after <= m));
    }

    /// Pick `date`, showing its month and focusing it. A range calendar
    /// starts a range on it, or ends the one whose end is being picked there
    /// when the range holds as many days as it may.
    fn pick(&self, ev: &mut EventCx<'_>, date: Date) {
        if !self.available(date) {
            return;
        }
        self.go(ev, date);
        if let Some(span) = &self.span {
            let start = Date::of_state(ev.get(self.value));
            let end = Date::of_state(ev.get(span.end));
            ev.set(span.preview, StateValue::Int(NO_DATE));
            if let (Some(a), None) = (start, end)
                && span.fits(a, date)
            {
                let range = DateRange::new(a, date);
                span.anchor.set(Some(a));
                span.pressed.set(None);
                self.settle_range(ev, span, range);
                self.finish(ev);
                if let Some(f) = span.on_change.borrow_mut().as_mut() {
                    f(ev, range);
                }
            } else {
                span.anchor.set(Some(date));
                span.pressed.set(Some(date));
                ev.set(self.value, date.to_state());
                ev.set(span.end, StateValue::Int(NO_DATE));
            }
            return;
        }
        if Date::of_state(ev.get(self.value)) == Some(date) {
            self.finish(ev);
            return;
        }
        ev.set(self.value, date.to_state());
        self.finish(ev);
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, date);
        }
    }

    /// Hold `range` in the start and end cells.
    fn settle_range(&self, ev: &mut EventCx<'_>, span: &Span, range: DateRange) {
        if Date::of_state(ev.get(self.value)) != Some(range.start) {
            ev.set(self.value, range.start.to_state());
        }
        if Date::of_state(ev.get(span.end)) != Some(range.end) {
            ev.set(span.end, range.end.to_state());
        }
    }

    /// A release over `date` after a press started a range on another day
    /// ends the range there: a drag across the days picks it.
    fn release(&self, ev: &mut EventCx<'_>, date: Date) {
        let Some(span) = &self.span else { return };
        let Some(from) = span.pressed.take() else {
            return;
        };
        if from != date
            && Date::of_state(ev.get(self.value)) == Some(from)
            && Date::of_state(ev.get(span.end)).is_none()
        {
            self.pick(ev, date);
        }
    }

    /// Shift with an arrow: move the end that is not the anchor to `target`,
    /// starting a range on `from` when there is none.
    fn extend(&self, ev: &mut EventCx<'_>, span: &Span, from: Date, target: Date) {
        let start = Date::of_state(ev.get(self.value));
        let end = Date::of_state(ev.get(span.end));
        let anchor = span
            .anchor
            .get()
            .filter(|&a| Some(a) == start || Some(a) == end)
            .or(start)
            .unwrap_or(from);
        self.go(ev, target);
        if !span.fits(anchor, target) {
            return;
        }
        let range = DateRange::new(anchor, target);
        span.anchor.set(Some(anchor));
        ev.set(span.preview, StateValue::Int(NO_DATE));
        self.settle_range(ev, span, range);
        if let Some(f) = span.on_change.borrow_mut().as_mut() {
            f(ev, range);
        }
    }

    /// Focus `date`, showing its month.
    pub(crate) fn go(&self, ev: &mut EventCx<'_>, date: Date) {
        let index = date.month_index();
        if ev.get(self.month) != Some(StateValue::Int(index)) {
            ev.set(self.month, StateValue::Int(index));
        }
        let start = Date::of_month_index(index).grid_start(self.first.get());
        let k = (date.days() - start.days()).clamp(0, (WEEKS * DAYS) as i32 - 1) as usize;
        let cell = self.day(k);
        if ev.focused() != Some(cell) {
            ev.request_focus(cell);
        }
    }

    /// The day to focus on arriving: the picked one, else today, the
    /// nearest that may be picked.
    pub(crate) fn landing(&self, ev: &EventCx<'_>) -> Option<Date> {
        let from = Date::of_state(ev.get(self.value))
            .unwrap_or_else(|| self.today.unwrap_or_else(Date::today));
        self.settle(from, 1).or_else(|| self.settle(from, -1))
    }

    /// Its Tab stops in order, as a panel going round them has them: the
    /// buttons that can turn the month, then the day to land on in the month
    /// shown — the picked one, else the first that may be picked.
    pub(crate) fn stops(&self, ev: &EventCx<'_>) -> Vec<NodeId> {
        let month = self.shown_month(ev.get(self.month));
        let before = month.add_days(-1);
        let after = month.add_months(1);
        let mut stops = Vec::with_capacity(3);
        if self.min.is_none_or(|m| before >= m) {
            stops.push(self.previous);
        }
        if self.max.is_none_or(|m| after <= m) {
            stops.push(self.next);
        }
        let picked =
            Date::of_state(ev.get(self.value)).filter(|d| d.month_index() == month.month_index());
        let day = picked.or_else(|| {
            self.settle(month, 1)
                .filter(|d| d.month_index() == month.month_index())
        });
        if let Some(day) = day {
            let start = month.grid_start(self.first.get());
            let k = (day.days() - start.days()).clamp(0, (WEEKS * DAYS) as i32 - 1) as usize;
            stops.push(self.day(k));
        }
        stops
    }

    /// Whether `node` is one of its days.
    pub(crate) fn holds(&self, node: NodeId) -> bool {
        self.days.iter().flatten().any(|&d| d == node)
    }

    /// Show the month `by` months on.
    fn turn(&self, ev: &mut EventCx<'_>, by: i32) {
        let month = self.shown_month(ev.get(self.month)).add_months(by);
        ev.set(self.month, StateValue::Int(month.month_index()));
    }

    /// The nearest day from `date` that may be picked, held within the
    /// bounds and passing over refused days the way `way` steps.
    fn settle(&self, date: Date, way: i32) -> Option<Date> {
        let mut date = date;
        if let Some(min) = self.min {
            date = date.max(min);
        }
        if let Some(max) = self.max {
            date = date.min(max);
        }
        let way = if way == 0 { 1 } else { way.signum() };
        for _ in 0..=366 {
            if self.available(date) {
                return Some(date);
            }
            let next = date.add_days(way);
            if self.min.is_some_and(|m| next < m) || self.max.is_some_and(|m| next > m) {
                return None;
            }
            date = next;
        }
        None
    }

    /// What a key on day `k` asks.
    fn key(&self, ev: &mut EventCx<'_>, k: usize) {
        if ev.focus_change().is_some() {
            return;
        }
        let date = self.start.get().add_days(k as i32);
        if ev.access() == Some(Access::Key) {
            ev.stop_propagation();
            self.pick(ev, date);
            return;
        }
        let Some(key) = ev.key().copied().filter(|k| k.pressed) else {
            return;
        };
        let across = if ev.reads_rtl() { -1 } else { 1 };
        let into_week = (date.weekday().index() + 7 - self.first.get().index()) % 7;
        let shift = key.modifiers.shift;
        if let Some(span) = &self.span
            && shift
            && matches!(key.key, Key::Left | Key::Right | Key::Up | Key::Down)
        {
            ev.stop_propagation();
            let (target, way) = match key.key {
                Key::Right => (date.add_days(across), across),
                Key::Left => (date.add_days(-across), -across),
                Key::Down => (date.add_days(7), 1),
                _ => (date.add_days(-7), -1),
            };
            if let Some(target) = self.settle(target, way) {
                self.extend(ev, span, date, target);
            }
            return;
        }
        let (target, way) = match key.key {
            Key::Enter | Key::Space if !key.repeat => {
                ev.stop_propagation();
                self.pick(ev, date);
                return;
            }
            Key::Right => (date.add_days(across), across),
            Key::Left => (date.add_days(-across), -across),
            Key::Down => (date.add_days(7), 1),
            Key::Up => (date.add_days(-7), -1),
            // The week's ends, passing back into the week over a refused
            // one.
            Key::Home => (date.add_days(-(into_week as i32)), 1),
            Key::End => (date.add_days(6 - into_week as i32), -1),
            Key::PageDown if shift => (date.add_years(1), 1),
            Key::PageUp if shift => (date.add_years(-1), -1),
            Key::PageDown => (date.add_months(1), 1),
            Key::PageUp => (date.add_months(-1), -1),
            _ => return,
        };
        ev.stop_propagation();
        if let Some(target) = self.settle(target, way) {
            self.go(ev, target);
            self.preview(ev, target);
        }
    }
}

/// A line of `text` in a box `side` tall, centred in it.
fn line(
    text: &str,
    size: f32,
    ink: Rgba,
    weight: FontWeight,
    align: TextAlign,
    side: Option<f32>,
) -> TextRequest {
    TextRequest {
        spans: Vec::new(),
        text: text.to_owned(),
        font_size: FontSize::Fixed(size),
        color: ink,
        soft_wrap: false,
        locale: None,
        style: TextStyle {
            weight,
            align,
            line_height: side.map(LengthTerms::dp),
            ..TextStyle::default()
        },
    }
}

/// A round button of a glyph, named `label`, that runs `press`.
fn nav_button(
    cx: &mut BuildCx<'_>,
    label: &str,
    style: &CalendarStyle,
    glyph: fn(&mut BuildCx<'_>, Rgba) -> Handle,
    press: impl Fn(&mut EventCx<'_>) + 'static,
) -> Handle {
    let hovered = cx.state(StateValue::Bool(false));
    let resting = BoxStyle::NONE.with_radius(14.0);
    let button = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            align: Align::Center,
            justify: Justify::Center,
            size: Sizing::fixed(28.0, 28.0),
            style: resting,
            ..FlexStyle::default()
        },
        |cx| {
            glyph(cx, style.ink);
        },
    );
    cx.interaction_style(
        button,
        InteractionStyle {
            resting,
            hover: BoxStyle::solid(style.hover).with_radius(14.0),
            pressed: BoxStyle::solid(style.hover).with_radius(14.0),
            pressed_cell: None,
            hover_cell: Some(hovered),
        },
    );
    cx.focusable(button, true);
    cx.semantics(button, Semantics::role(Role::Button).with_label(label));
    let press = Rc::new(press);
    let p = Rc::clone(&press);
    cx.on_pointer(button, move |ev| {
        if ev.phase() == DispatchPhase::Capture {
            return;
        }
        let Some(pointer) = ev.pointer().copied() else {
            return;
        };
        match pointer.phase {
            PointerPhase::Enter => {
                ev.set(hovered, StateValue::Bool(true));
            }
            PointerPhase::Leave => {
                ev.set(hovered, StateValue::Bool(false));
            }
            PointerPhase::Down if pointer.buttons.contains(PointerButtons::PRIMARY) => p(ev),
            _ => {}
        }
    });
    cx.on_key(button, move |ev| {
        let pressed = ev.access() == Some(Access::Key)
            || ev.key().is_some_and(|k| {
                k.pressed && !k.repeat && matches!(k.key, Key::Enter | Key::Space)
            });
        if pressed {
            ev.stop_propagation();
            press(ev);
        }
    });
    button
}

/// A text leaf `width` by `height`, empty until its hook fills it.
fn text_leaf(cx: &mut BuildCx<'_>, size: Sizing) -> Handle {
    let leaf = cx.leaf(LeafStyle {
        size,
        style: BoxStyle::NONE,
    });
    cx.text_request(
        leaf,
        line(
            "",
            14.0,
            Rgba::TRANSPARENT,
            FontWeight(400),
            TextAlign::Center,
            None,
        ),
    )
}

impl Calendar {
    /// The same calendar keeping its date in `cell`, drawn in `style` and
    /// reporting to `on_change`: the one a picker's panel holds.
    pub(crate) fn inner(
        &self,
        cell: StateId,
        style: CalendarStyle,
        on_change: SharedChange,
    ) -> Calendar {
        Calendar {
            label: self.label.clone(),
            value: self.value,
            cell: Some(cell),
            min: self.min,
            max: self.max,
            unavailable: self.unavailable.clone(),
            first_weekday: self.first_weekday,
            week_numbers: self.week_numbers,
            today: self.today,
            names: self.names.clone(),
            style,
            on_change,
        }
    }

    /// Builds the calendar, returning what its handlers share.
    pub(crate) fn build_month(&self, cx: &mut BuildCx<'_>) -> Rc<Month> {
        self.build_with(cx, None)
    }

    /// Builds the calendar, picking a range when `span` says how.
    pub(crate) fn build_with(&self, cx: &mut BuildCx<'_>, span: Option<SpanSeed>) -> Rc<Month> {
        let value = self
            .cell
            .unwrap_or_else(|| cx.state(StateValue::Int(self.value.map_or(NO_DATE, Date::days))));
        let shown = self
            .value
            .unwrap_or_else(|| self.today.unwrap_or_else(Date::today));
        let month = cx.state(StateValue::Int(shown.month_index()));
        let style = self.style;
        let cell = style.cell;
        let side = Sizing::fixed(cell, cell);
        // The buttons turn the month through the shared calendar, built
        // after them.
        let shared: Rc<RefCell<Option<Rc<Month>>>> = Rc::new(RefCell::new(None));
        let mut parts = None;
        // Every box is as big as the cells it holds: a fill height would share
        // out a taller parent's room by weight, squeezing the weeks.
        let fit = Sizing {
            width: Length::Fit,
            height: Length::Fit,
        };
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                gap: LengthToken::SpacingSmall.dp(),
                align: Align::Stretch,
                size: fit,
                ..FlexStyle::default()
            },
            |cx| {
                let mut header = (None, None, None);
                cx.flex(
                    FlexStyle {
                        axis: Axis::Row,
                        align: Align::Center,
                        justify: Justify::Start,
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fit,
                        },
                        ..FlexStyle::default()
                    },
                    |cx| {
                        let turn = |by: i32| {
                            let shared = Rc::clone(&shared);
                            move |ev: &mut EventCx<'_>| {
                                if let Some(m) = shared.borrow().as_ref() {
                                    m.turn(ev, by);
                                }
                            }
                        };
                        header.0 = Some(nav_button(
                            cx,
                            &self.names.previous,
                            &style,
                            chevron_start,
                            turn(-1),
                        ));
                        header.1 = Some(text_leaf(
                            cx,
                            Sizing {
                                width: Length::Fill { weight: 1.0 },
                                height: Length::Fit,
                            },
                        ));
                        header.2 = Some(nav_button(
                            cx,
                            &self.names.next,
                            &style,
                            chevron_end,
                            turn(1),
                        ));
                    },
                );
                let mut heads = Vec::with_capacity(DAYS);
                let mut weeks = Vec::with_capacity(WEEKS);
                let mut numbers = Vec::new();
                let mut days = Vec::with_capacity(WEEKS);
                let row = FlexStyle {
                    axis: Axis::Row,
                    align: Align::Center,
                    size: fit,
                    ..FlexStyle::default()
                };
                let table = cx.flex(
                    FlexStyle {
                        axis: Axis::Column,
                        align: Align::Start,
                        size: fit,
                        ..FlexStyle::default()
                    },
                    |cx| {
                        let head_row = cx.flex(row, |cx| {
                            if self.week_numbers {
                                cx.leaf(LeafStyle {
                                    size: Sizing::fixed(cell, cell * 0.8),
                                    style: BoxStyle::NONE,
                                });
                            }
                            for _ in 0..DAYS {
                                heads.push(text_leaf(cx, Sizing::fixed(cell, cell * 0.8)));
                            }
                        });
                        cx.semantics(head_row, Semantics::role(Role::Row));
                        for _ in 0..WEEKS {
                            let mut week = Vec::with_capacity(DAYS);
                            let r = cx.flex(row, |cx| {
                                if self.week_numbers {
                                    numbers.push(text_leaf(cx, side).id());
                                }
                                for _ in 0..DAYS {
                                    let day = text_leaf(cx, side);
                                    cx.focusable(day, true);
                                    week.push(day);
                                }
                            });
                            cx.semantics(r, Semantics::role(Role::Row));
                            weeks.push(r);
                            days.push(week);
                        }
                    },
                );
                cx.roving(table);
                parts = Some((header, table, heads, weeks, numbers, days));
            },
        );
        let ((previous, title, next), table, heads, weeks, numbers, days) = parts.expect("built");
        cx.semantics(
            root,
            Semantics::role(Role::Group).with_label(self.label.clone()),
        );
        let ids = |v: &[Handle]| v.iter().map(|h| h.id()).collect::<Vec<_>>();
        let day_ids: Vec<[NodeId; DAYS]> = days
            .iter()
            .map(|w| ids(w).try_into().expect("seven days"))
            .collect();
        let m = Rc::new(Month {
            value,
            month,
            start: Cell::new(shown.grid_start(Weekday::Monday)),
            first: Cell::new(Weekday::Monday),
            fixed_first: self.first_weekday,
            min: self.min,
            max: self.max,
            unavailable: self.unavailable.clone(),
            today: self.today,
            title: title.expect("built").id(),
            table: table.id(),
            previous: previous.expect("built").id(),
            next: next.expect("built").id(),
            heads: ids(&heads).try_into().expect("seven heads"),
            weeks: ids(&weeks).try_into().expect("six weeks"),
            numbers: self
                .week_numbers
                .then(|| numbers.clone().try_into().expect("six numbers")),
            days: day_ids.try_into().expect("six weeks"),
            shown: RefCell::new([None; WEEKS * DAYS]),
            names: self.names.clone(),
            style,
            on_change: Rc::clone(&self.on_change),
            span: span.map(|seed| Span {
                end: seed.end,
                preview: cx.state(StateValue::Int(NO_DATE)),
                anchor: Cell::new(None),
                pressed: Cell::new(None),
                min_days: seed.min_days.max(1),
                max_days: seed.max_days.max(seed.min_days.max(1)),
                on_change: seed.on_change,
            }),
            done: RefCell::new(None),
        });
        *shared.borrow_mut() = Some(Rc::clone(&m));
        cx.structure(|s| {
            for &row in &m.weeks {
                s.store.set_days(
                    row,
                    Days::new(u8::from(m.numbers.is_some()), style.accent, style.hover),
                );
            }
            m.follow(s);
            m.show(s);
            let mut deps = vec![value, month];
            if let Some(span) = &m.span {
                deps.extend([span.end, span.preview]);
            }
            deps.extend(s.states.env_cell(EnvField::Locale));
            let hook = Rc::clone(&m);
            s.store
                .add_structure_hook(m.table, deps, move |s, changed| {
                    if changed.contains(&value) {
                        hook.follow(s);
                    }
                    hook.show(s);
                });
        });
        for (w, week) in days.iter().enumerate() {
            let row = m.weeks[w];
            for (d, &day) in week.iter().enumerate() {
                let k = w * DAYS + d;
                let p = Rc::clone(&m);
                cx.on_pointer(day, move |ev| {
                    if ev.phase() == DispatchPhase::Capture {
                        return;
                    }
                    let Some(pointer) = ev.pointer().copied() else {
                        return;
                    };
                    let date = p.start.get().add_days(k as i32);
                    match pointer.phase {
                        PointerPhase::Enter => {
                            ev.hover_day(row, Some(d as u8));
                            p.preview(ev, date);
                        }
                        PointerPhase::Leave => ev.hover_day(row, None),
                        PointerPhase::Down if pointer.buttons.contains(PointerButtons::PRIMARY) => {
                            p.pick(ev, date);
                        }
                        _ if pointer.released(PointerButtons::PRIMARY) => p.release(ev, date),
                        _ => {}
                    }
                });
                let p = Rc::clone(&m);
                cx.on_key(day, move |ev| p.key(ev, k));
            }
        }
        m
    }
}

impl Component for Calendar {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_month(cx);
    }
}

/// The builder methods a calendar's holders hand on to the calendar at
/// `$($f).+`.
macro_rules! calendar_options {
    ($($f:ident).+) => {
        /// Let no day before `date` be picked.
        pub fn min(mut self, date: $crate::calendar::Date) -> Self {
            self.$($f).+.min = Some(date);
            self
        }

        /// Let no day after `date` be picked.
        pub fn max(mut self, date: $crate::calendar::Date) -> Self {
            self.$($f).+.max = Some(date);
            self
        }

        /// Let no day be picked that `refuse` refuses.
        pub fn unavailable(
            mut self,
            refuse: impl Fn($crate::calendar::Date) -> bool + 'static,
        ) -> Self {
            self.$($f).+.unavailable = Some(std::rc::Rc::new(refuse));
            self
        }

        /// Start the calendar's weeks on `day` rather than the locale's first.
        pub fn first_weekday(mut self, day: $crate::calendar::Weekday) -> Self {
            self.$($f).+.first_weekday = Some(day);
            self
        }

        /// Lead the calendar's weeks with their ISO week numbers.
        pub fn week_numbers(mut self, on: bool) -> Self {
            self.$($f).+.week_numbers = on;
            self
        }

        /// Ring `date` as today rather than the system clock's.
        pub fn today(mut self, date: $crate::calendar::Date) -> Self {
            self.$($f).+.today = Some(date);
            self
        }

        /// Name the months and days, and write dates, as `names` do.
        pub fn names(mut self, names: $crate::calendar::DateNames) -> Self {
            self.$($f).+.names = names;
            self
        }
    };
}
pub(crate) use calendar_options;

/// A month of days to pick a range of them from. Construct one with
/// [`range_calendar`].
///
/// A press on a day starts a range; a press on another, or a release over
/// it after a drag from the first, ends it there, the days between on a
/// band. While the end is being picked the day under the pointer or the
/// focus previews the range, and the days that would make it shorter than
/// [`min_days`](Self::min_days) or longer than [`max_days`](Self::max_days)
/// show quieter: a press on one starts a new range there. Shift with the
/// arrows moves the end that is not the one the range started from. Each
/// range picked fires `on_change`.
pub struct RangeCalendar {
    pub(crate) calendar: Calendar,
    pub(crate) end_cell: Option<StateId>,
    pub(crate) end: Option<Date>,
    pub(crate) min_days: u32,
    pub(crate) max_days: Option<u32>,
    pub(crate) on_change: SharedRangeChange,
}

/// A range calendar named `label` with no range picked, showing this month.
pub fn range_calendar(label: impl Into<String>) -> RangeCalendar {
    RangeCalendar {
        calendar: calendar(label),
        end_cell: None,
        end: None,
        min_days: 1,
        max_days: None,
        on_change: Rc::new(RefCell::new(None)),
    }
}

impl RangeCalendar {
    /// Run `handler` with each range picked.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, DateRange) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Start with `range` picked, showing its start's month.
    pub fn value(mut self, range: DateRange) -> Self {
        self.calendar.value = Some(range.start);
        self.end = Some(range.end);
        self
    }

    /// The range it starts with.
    pub fn range(&self) -> Option<DateRange> {
        Some(DateRange::new(self.calendar.value?, self.end?))
    }

    /// Keep the range's first day in `start` and its last in `end`, which
    /// it shows and writes ([`Calendar::bind`]); `end` holds [`NO_DATE`]
    /// while the end is being picked.
    pub fn bind(mut self, start: StateId, end: StateId) -> Self {
        self.calendar.cell = Some(start);
        self.end_cell = Some(end);
        self
    }

    /// Let no range hold fewer than `days` days (at least one).
    pub fn min_days(mut self, days: u32) -> Self {
        self.min_days = days.max(1);
        self
    }

    /// Let no range hold more than `days` days.
    pub fn max_days(mut self, days: u32) -> Self {
        self.max_days = Some(days.max(1));
        self
    }

    calendar_options!(calendar);

    /// Replace the whole [`CalendarStyle`].
    pub fn style(mut self, style: CalendarStyle) -> Self {
        self.calendar.style = style;
        self
    }

    /// Builds the calendar, its end in `end` when the picker holding it
    /// keeps it, returning what its handlers share.
    pub(crate) fn build_range(&self, cx: &mut BuildCx<'_>, end: Option<StateId>) -> Rc<Month> {
        let end = end
            .or(self.end_cell)
            .unwrap_or_else(|| cx.state(StateValue::Int(self.end.map_or(NO_DATE, Date::days))));
        self.calendar.build_with(
            cx,
            Some(SpanSeed {
                end,
                min_days: self.min_days,
                max_days: self.max_days.unwrap_or(u32::MAX),
                on_change: Rc::clone(&self.on_change),
            }),
        )
    }
}

impl Component for RangeCalendar {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_range(cx, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BindingTable, EffectStore, NodeStore, SemanticProjector, StateStore, TextEdits,
        VirtualLists, run_structure_hooks,
    };

    fn date(y: i32, m: u32, d: u32) -> Date {
        Date::new(y, m, d).expect("a date")
    }

    /// The month a calendar bound to a cell holding `held` shows, then the one
    /// it shows once the cell is set to `then` from outside.
    fn months(held: Option<Date>, then: Date) -> (String, String) {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let cell = states.alloc(held.map_or(StateValue::Int(NO_DATE), Date::to_state));
        let m = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            calendar("Date")
                .bind(cell)
                .today(date(2026, 11, 3))
                .build_month(&mut cx)
        };
        let title = |store: &NodeStore| {
            store
                .semantics(m.table)
                .and_then(|s| s.label.clone())
                .unwrap_or_default()
        };
        let before = title(&store);
        states.set(cell, then.to_state());
        run_structure_hooks(
            &mut store,
            &mut states,
            &mut bindings,
            &mut EffectStore::default(),
            &mut lists,
            &[cell],
        );
        (before, title(&store))
    }

    /// A calendar in a box taller than its month keeps to its cells: the
    /// header as tall as its buttons, each week a cell tall, none overlapping.
    #[test]
    fn a_calendar_in_a_tall_box_keeps_to_its_cells() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let (host, m) = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            let mut m = None;
            let host = cx.flex(
                FlexStyle {
                    axis: Axis::Column,
                    size: Sizing::fixed(600.0, 900.0),
                    ..FlexStyle::default()
                },
                |cx| m = Some(calendar("Date").today(date(2026, 11, 3)).build_month(cx)),
            );
            (host.id(), m.expect("built"))
        };
        store.layout(
            host,
            crate::Rect {
                x: 0.0,
                y: 0.0,
                w: 600.0,
                h: 900.0,
            },
            &mut Vec::new(),
        );
        let cell = CalendarStyle::default().cell;
        let header = store.world(m.previous);
        assert_eq!(header.h, 28.0, "the header is as tall as its buttons");
        let mut below = store.world(m.heads[0]).y;
        for week in m.weeks {
            let r = store.world(week);
            assert_eq!(r.h, cell, "a week is a cell tall");
            assert!(r.y >= below, "a week starts below the one before: {r:?}");
            below = r.y + r.h;
        }
        let root = store.world(store.arena().children(host).next().expect("the calendar"));
        assert!(
            root.h < 400.0,
            "the calendar is as tall as its month: {root:?}"
        );
    }

    #[test]
    fn the_month_shown_follows_the_bound_date() {
        let (before, after) = months(Some(date(2026, 12, 24)), date(2027, 2, 14));
        assert_eq!(
            before, "December 2026",
            "it opens on the bound date's month"
        );
        assert_eq!(
            after, "February 2027",
            "a date set from outside turns the month"
        );
    }

    #[test]
    fn with_no_date_bound_it_shows_today_s_month() {
        let (before, after) = months(None, date(2026, 11, 20));
        assert_eq!(before, "November 2026");
        assert_eq!(after, "November 2026");
    }
}
