//! Sessions a native library declares: a package's systems run under the
//! session driving the library whose hook traits they implement, whichever
//! other sessions are registered, and a view reads a session by its binding.

use std::sync::Arc;

use viso_behavior::native::{
    HookDomain, NativeHook, NativeLibrary, NativeSession, NativeTrait, Natives, Param, STANDARD,
    SchemaTy,
};
use viso_dsl::frontend::{Compiled, Origin, compile_file_in};

static DIALS: NativeLibrary = NativeLibrary {
    path: "dials",
    version: 1,
    functions: &[viso_behavior::native!(action "reset" |_cx| -> () { Ok(()) })],
    types: &[],
    traits: &[NativeTrait {
        name: "Turn",
        hooks: &[NativeHook {
            name: "turn",
            params: &[],
            domain: HookDomain::Simulation,
            starts: false,
        }],
    }],
    derives: &[],
    widgets: &[],
    session: Some(NativeSession {
        binding: "dial",
        reads: &[Param {
            name: "turns",
            ty: SchemaTy::I64,
        }],
        actions: &["reset"],
        drives: &["dials"],
    }),
};

fn compile(source: &str) -> Compiled {
    let mut natives = Natives::new();
    natives.extend(STANDARD).expect("standard");
    natives.extend(viso_game::NATIVES).expect("game");
    natives.register(&DIALS).expect("dials");
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    compile_file_in(source, &origin, Arc::new(natives))
}

fn codes(compiled: &Compiled) -> Vec<String> {
    compiled.errors().map(|d| d.code.to_string()).collect()
}

#[test]
fn systems_run_under_the_session_driving_their_traits() {
    let dial = compile(
        "import dials::Turn\n\
         system Knob implements Turn {\n\
             state clicks = 0\n\
             @query fn count() -> I64 { clicks }\n\
             action turn() { clicks += 1 }\n\
         }\n\
         export component Main {\n\
             view { Text(\"{dial.turns()} {dial.count()}\") }\n\
         }\n",
    );
    assert_eq!(codes(&dial), Vec::<String>::new());
    assert_eq!(dial.behavior.session.as_deref(), Some("dials"));

    let game = compile(
        "import viso::game::{FixedUpdate, FixedFrame}\n\
         system Runner implements FixedUpdate {\n\
             action fixed_update(frame: FixedFrame) {}\n\
         }\n\
         export component Main { view { Text(\"{game.tick()}\") } }\n",
    );
    assert_eq!(codes(&game), Vec::<String>::new());
    assert_eq!(
        game.behavior.session.as_deref(),
        Some("viso::game::session")
    );
}

#[test]
fn a_package_without_systems_runs_no_session() {
    let none = compile("export component Main { view { Column {} } }\n");
    assert_eq!(codes(&none), Vec::<String>::new());
    assert_eq!(none.behavior.session, None);
    let reads = compile("export component Main { view { Text(\"{dial.turns()}\") } }\n");
    assert_eq!(
        codes(&reads),
        ["E2001"],
        "no system for the session to drive"
    );
}
