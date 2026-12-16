//! Controls bound to the app's states: a write from elsewhere shows in the
//! control without telling its `on_change`, and a user's change writes the
//! state and tells `on_change` once.

use std::cell::RefCell;
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::platform::AccessAction;
use viso::prelude::*;
use viso::ui::{Axis, Component, FlexStyle, LeafStyle, State};
use viso::widgets::{button, checkbox, label, radio_group, select, tabs, text_input, toggle};

thread_local! {
    static HEARD: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

fn hear(what: &'static str) {
    HEARD.with(|h| h.borrow_mut().push(what));
}

fn heard() -> Vec<&'static str> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

struct Bound;

impl Application for Bound {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        Bound
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let wifi = cx.state_of(false);
        let mute = cx.state_of(false);
        let size = cx.state_of(0);
        let fruit = cx.state_of(-1);
        let page = cx.state_of(0);
        let name: State<String> = cx.state_of(String::new());
        let summary = cx.computed(move |cx| {
            format!(
                "wifi={} mute={} size={} fruit={} page={} name={}",
                wifi.get(cx).unwrap_or_default(),
                mute.get(cx).unwrap_or_default(),
                size.get(cx).unwrap_or_default(),
                fruit.get(cx).unwrap_or_default(),
                page.get(cx).unwrap_or_default(),
                name.get(cx).unwrap_or_default(),
            )
        });
        let leaf = |cx: &mut BuildCx<'_>| {
            cx.leaf(LeafStyle::default());
        };
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                label("").text_from(summary).build(cx);
                toggle("Wifi")
                    .bind(wifi)
                    .on_change(|_, _| hear("wifi"))
                    .build(cx);
                checkbox("Mute")
                    .bind(mute)
                    .on_change(|_, _| hear("mute"))
                    .build(cx);
                radio_group(["Small", "Medium", "Large"])
                    .bind(size)
                    .on_change(|_, _| hear("size"))
                    .build(cx);
                select(["Apple", "Banana", "Cherry"])
                    .label("Fruit")
                    .bind(fruit)
                    .on_change(|_, _| hear("fruit"))
                    .build(cx);
                tabs()
                    .tab("One", leaf)
                    .tab("Two", leaf)
                    .bind(page)
                    .on_change(|_, _| hear("page"))
                    .build(cx);
                text_input("Name")
                    .bind(name)
                    .on_change(|_, _| hear("name"))
                    .build(cx);
                button("Reset")
                    .on_click(move |ev| {
                        wifi.set(ev, true);
                        mute.set(ev, true);
                        size.set(ev, 2);
                        fruit.set(ev, 1);
                        page.set(ev, 1);
                        name.set(ev, String::from("Ada"));
                    })
                    .build(cx);
            },
        );
    }
}

fn app() -> DrivenApp<Bound> {
    heard();
    drive_accessible::<Bound>(Duration::from_millis(16))
}

fn toggled(app: &DrivenApp<Bound>, label: &str) -> Option<bool> {
    app.labelled(label).and_then(|n| n.state.toggled)
}

fn selected(app: &DrivenApp<Bound>, label: &str) -> Option<bool> {
    app.labelled(label).and_then(|n| n.state.selected)
}

/// The tab panels shown.
fn panels(app: &DrivenApp<Bound>) -> Vec<String> {
    app.published_on_screen()
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.role == viso::platform::SemanticsRole::TabPanel)
        .filter_map(|n| n.label)
        .collect()
}

#[test]
fn a_write_from_elsewhere_shows_in_each_control_and_tells_no_one() {
    let mut app = app();
    assert!(app.says("wifi=false mute=false size=0 fruit=-1 page=0 name="));
    assert!(app.click("Reset"));
    assert!(app.says("wifi=true mute=true size=2 fruit=1 page=1 name=Ada"));
    assert_eq!(toggled(&app, "Wifi"), Some(true));
    assert_eq!(toggled(&app, "Mute"), Some(true));
    assert_eq!(toggled(&app, "Large"), Some(true));
    assert_eq!(toggled(&app, "Small"), Some(false));
    assert!(app.says("Banana"), "the select shows the option");
    assert_eq!(selected(&app, "Two"), Some(true));
    assert_eq!(selected(&app, "One"), Some(false));
    assert_eq!(panels(&app), ["Two"], "the tab's panel shows");
    assert!(app.act("Name", AccessAction::Focus));
    assert_eq!(app.focused_text(), Some("Ada"));
    assert!(
        heard().is_empty(),
        "no on_change heard a write from elsewhere"
    );
}

#[test]
fn a_users_change_writes_the_state_and_tells_on_change_once() {
    let mut app = app();
    assert!(app.click("Wifi"));
    assert!(app.click("Mute"));
    assert!(app.click("Medium"));
    assert!(app.click("One"), "the tab already selected");
    assert!(app.click("Two"));
    assert!(app.act("Name", AccessAction::Focus));
    app.type_text("Bo");
    assert!(app.click("Fruit"));
    assert!(app.click("Cherry"));
    assert!(
        app.says("wifi=true mute=true size=1 fruit=2 page=1 name=Bo"),
        "{:?}",
        app.published()
            .unwrap()
            .iter()
            .filter_map(|n| n.label.clone())
            .collect::<Vec<_>>()
    );
    let mut told = heard();
    told.sort_unstable();
    assert_eq!(told, ["fruit", "mute", "name", "page", "size", "wifi"]);
    assert_eq!(selected(&app, "Two"), Some(true));
    assert_eq!(toggled(&app, "Medium"), Some(true));
}
