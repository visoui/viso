//! A `const` calling a native package's function: the compiler sees the
//! package only as its schema, whose functions do not run, so the constant
//! is checked at compile time and evaluated once the module links to the
//! package's Rust library.

use std::rc::Rc;
use std::sync::Arc;

use viso_behavior::native::{NativeLibrary, Natives, STANDARD, schema};
use viso_behavior::{Budget, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_in};

static KIT: NativeLibrary = NativeLibrary {
    path: "kit",
    version: 1,
    functions: &[viso_behavior::native!(fn "double" |_cx, n: i64| -> i64 { Ok(n * 2) }).constant()],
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

const SOURCE: &str = "import kit::double\n\
    const TWICE: I64 = double(21)\n\
    export component Main {\n\
        computed shown: I64 = TWICE\n\
        view { Text(\"{shown}\") }\n\
    }\n";

#[test]
fn a_const_calling_a_package_native_is_evaluated_once_linked() {
    // What a build that depends on the package compiles against.
    let text = schema::write(&[&KIT]).expect("schema");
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
    let errors: Vec<_> = compiled.errors().map(|d| d.code.to_string()).collect();
    assert_eq!(errors, Vec::<String>::new());
    let module = Rc::new(compiled.behavior.bytecode().expect("bytecode"));

    // Linked to the Rust library, the constant runs.
    let component = module.component("Main").expect("component");
    let mut vm = Vm::new(Rc::clone(&module), Budget::default());
    vm.link(&natives(&KIT), &[]).expect("links");
    let mut instance = vm.instantiate(component, []).expect("instance");
    let shown = module.layout(component).member("shown").expect("member");
    let value = vm.call(&mut instance, shown, &[]).expect("runs").value;
    assert_eq!(value, Value::Int(42));
}
