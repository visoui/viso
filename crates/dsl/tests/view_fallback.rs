//! A node value or an effect's dependencies whose entry calls a closure
//! value: its reads are not known, so it follows every cell of the view, and
//! counts as a dynamic fallback rather than doing so in silence; one whose
//! reads are known counts none.

mod support;

use support::Rt;

const SOURCE: &str = r#"
fn apply(f: Fn(I64) -> String, n: I64) -> String { f(n) }

export component Shown {
    state count = 0;
    view {
        Column {
            width: 100dp;
            height: 100dp;
            Text {
                width: 100dp;
                height: 20dp;
                semantics.label: LABEL;
                on click { count += 1; }
            }
        }
    }
}
"#;

fn label(rt: &Rt) -> Option<String> {
    let text = rt.children(rt.root.expect("mounted"))[0];
    rt.store.semantics(text).and_then(|s| s.label.clone())
}

#[test]
fn a_value_calling_a_closure_value_counts_as_a_dynamic_fallback() {
    let mut rt = Rt::mount(&SOURCE.replace("LABEL", r#"apply(|n| "n{n}", count)"#));
    assert_eq!(rt.bindings.counters().dynamic_fallback_nodes(), 1);
    assert_eq!(label(&rt).as_deref(), Some("n0"));
    rt.click(0);
    assert_eq!(label(&rt).as_deref(), Some("n1"), "it follows every cell");

    let known = Rt::mount(&SOURCE.replace("LABEL", r#""n{count}""#));
    assert_eq!(known.bindings.counters().dynamic_fallback_nodes(), 0);
}

const EFFECT: &str = r#"
fn apply(f: Fn(I64) -> I64, n: I64) -> I64 { f(n) }

export component Followed {
    state count = 0;
    state runs = 0;
    effect follow when (DEPS) { transaction { runs += 1; } }
    view {
        Column {
            width: 100dp;
            height: 100dp;
            Text("{runs}") { width: 100dp; height: 20dp; on click { count += 1; } }
        }
    }
}
"#;

#[test]
fn an_effect_whose_dependencies_call_a_closure_value_counts_as_a_dynamic_fallback() {
    let mut rt = Rt::mount(&EFFECT.replace("DEPS", "apply(|n| n * 2, count)"));
    assert_eq!(rt.bindings.counters().dynamic_fallback_nodes(), 1);
    let runs = rt.int("runs").expect("runs");
    rt.click(0);
    assert_eq!(rt.int("runs"), Some(runs + 1), "it follows every cell");

    let known = Rt::mount(&EFFECT.replace("DEPS", "count * 2"));
    assert_eq!(known.bindings.counters().dynamic_fallback_nodes(), 0);
}
