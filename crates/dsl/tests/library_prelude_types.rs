//! A native package's function taking and returning a prelude record: a
//! `KeyChord` a view writes reaches the Rust function as a `KeyChord`, and
//! one the function makes is a `KeyChord` in `.vs`, through the package's
//! schema as through its library.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::native::{ChordKey, KeyChord, NativeLibrary, Natives, STANDARD, schema};
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};

static KIT: NativeLibrary = NativeLibrary {
    path: "kit",
    version: 1,
    functions: &[
        viso_behavior::native!(fn "describe" |_cx, chord: KeyChord| -> String {
            let key = match chord.key {
                ChordKey::Char(c) => c.to_string(),
                ChordKey::Function(n) => format!("F{n}"),
                other => format!("{other:?}"),
            };
            let flags = [("primary", chord.primary), ("shift", chord.shift), ("alt", chord.alt), ("control", chord.control)];
            let held: Vec<&str> = flags.iter().filter(|f| f.1).map(|f| f.0).collect();
            Ok(format!("{}{key}", held.iter().map(|h| format!("{h}+")).collect::<String>()))
        })
        .pure(),
        viso_behavior::native!(fn "function_key" |_cx, n: i64| -> KeyChord {
            Ok(KeyChord {
                key: ChordKey::Function(u8::try_from(n).unwrap_or(0)),
                primary: false,
                shift: false,
                alt: true,
                control: false,
            })
        })
        .pure(),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

fn natives(kit: &'static NativeLibrary) -> Arc<Natives> {
    let mut natives = Natives::new();
    natives.extend(STANDARD).expect("standard");
    natives.register(kit).expect("kit");
    Arc::new(natives)
}

const SOURCE: &str = "import kit::{describe, function_key}\n\
    export component Main {\n\
        computed written: String = describe(KeyChord { key: Key::char('k'), primary: true, shift: true })\n\
        computed made: Bool = function_key(5).alt && function_key(5).key == Key::function(5)\n\
        computed round: String = describe(function_key(12))\n\
        view { Text(written) }\n\
    }\n";

#[test]
fn a_key_chord_crosses_the_native_boundary_both_ways() {
    let text = schema::write(&[&KIT]).expect("schema");
    assert!(text.contains(r#"{"Prelude":"KeyChord"}"#), "{text}");
    let [stub] = schema::read(&text).expect("read")[..] else {
        panic!("one library");
    };
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let compiled = compile_file_in(SOURCE, &origin, natives(stub));
    let errors: Vec<_> = compiled
        .errors()
        .map(|d| format!("{} {}", d.code, d.message))
        .collect();
    assert_eq!(errors, Vec::<String>::new());
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));

    let component = module.component("Main").expect("component");
    let mut vm = Vm::new(Rc::clone(&module), Budget::default());
    vm.link(&natives(&KIT), &[]).expect("links");
    let mut instance = vm.instantiate(component, []).expect("instance");
    let mut read = |name: &str| {
        let member = module.layout(component).member(name).expect("member");
        vm.call(&mut instance, member, &[]).expect("runs").value
    };
    assert_eq!(read("written"), Value::str("primary+shift+k"));
    assert_eq!(read("made"), Value::bool(true));
    assert_eq!(read("round"), Value::str("alt+F12"));
}

#[test]
fn a_chord_of_the_wrong_shape_is_refused() {
    let compiled = compile_file_in(
        "import kit::describe\n\
         export component Main {\n\
             computed shown: String = describe(Point { x: 0dp, y: 0dp })\n\
             view { Text(shown) }\n\
         }\n",
        &Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        },
        natives(&KIT),
    );
    assert!(compiled.errors().next().is_some(), "a Point is no KeyChord");
}
