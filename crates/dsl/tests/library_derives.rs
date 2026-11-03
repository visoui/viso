//! Derives a native library declares: a package's enum naming one is held to
//! the derive's rules, and is the type a parameter of the derive takes; a
//! package deriving none passes the derive's fallback.

use std::sync::Arc;

use viso_behavior::Value;
use viso_behavior::native::{
    NativeDerive, NativeLibrary, NativeType, NativeValue, Natives, STANDARD, SchemaTy,
};
use viso_dsl::frontend::{Origin, compile_file_in};

/// A product kind: the package's `@derive(Sku)` enum.
struct Sku(i64);

impl NativeValue for Sku {
    const TY: SchemaTy = SchemaTy::Derived("Sku");

    fn from_value(value: &Value) -> Option<Sku> {
        value.as_int().map(Sku)
    }

    fn into_value(self) -> Value {
        Value::Int(self.0)
    }
}

/// A shelf: the package's `@derive(Shelf)` enum, or `shop::Shelf`.
struct Shelf(i64);

impl NativeValue for Shelf {
    const TY: SchemaTy = SchemaTy::Derived("Shelf");

    fn from_value(value: &Value) -> Option<Shelf> {
        value.as_int().map(Shelf)
    }

    fn into_value(self) -> Value {
        Value::Int(self.0)
    }
}

static SHOP: NativeLibrary = NativeLibrary {
    path: "shop",
    version: 1,
    functions: &[
        viso_behavior::native!(fn "stock" |_cx, sku: Sku| -> i64 { Ok(sku.0) }),
        viso_behavior::native!(fn "place" |_cx, shelf: Shelf| -> i64 { Ok(shelf.0) }),
    ],
    types: &[NativeType::enumeration("Shelf", &["top", "bottom"])],
    traits: &[],
    derives: &[
        NativeDerive::unit("Sku").single().max_variants(3),
        NativeDerive::unit("Shelf").single().fallback("shop::Shelf"),
        NativeDerive::unit("Order").plain(3),
    ],
    widgets: &[],
    session: None,
};

fn natives() -> Arc<Natives> {
    let mut natives = Natives::new();
    natives.extend(STANDARD).expect("standard");
    natives.register(&SHOP).expect("shop");
    Arc::new(natives)
}

fn codes(source: &str) -> Vec<String> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    // A file of a package mounts a component.
    let source = format!("{source}export component Main {{ view {{ Column {{}} }} }}\n");
    compile_file_in(&source, &origin, natives())
        .errors()
        .map(|d| d.code.to_string())
        .collect()
}

#[test]
fn the_deriving_enum_is_the_parameter_type() {
    let fruit = "import shop::{stock}\n\
        @derive(Sku)\nenum Fruit { apple; pear; }\n\
        fn count() -> I64 { stock(Fruit::pear) }\n";
    assert_eq!(codes(fruit), Vec::<String>::new());
    let wrong = "import shop::{stock}\n\
        @derive(Sku)\nenum Fruit { apple; pear; }\n\
        enum Other { a; }\n\
        fn count() -> I64 { stock(Other::a) }\n";
    assert!(
        !codes(wrong).is_empty(),
        "another enum is not the derive's type"
    );
}

#[test]
fn a_package_deriving_none_passes_the_fallback() {
    let fallback = "import shop::{place, Shelf}\nfn at() -> I64 { place(Shelf::top) }\n";
    assert_eq!(codes(fallback), Vec::<String>::new());
    let own = "import shop::{place}\n\
        @derive(Shelf)\nenum Rack { low; high; }\n\
        fn at() -> I64 { place(Rack::high) }\n";
    assert_eq!(codes(own), Vec::<String>::new());
}

#[test]
fn a_single_derive_takes_one_enum() {
    let two = "@derive(Sku)\nenum Fruit { apple; }\n@derive(Sku)\nenum Veg { leek; }\n";
    assert_eq!(codes(two), ["E2202"]);
    let many = "@derive(Order)\nenum A { a; }\n@derive(Order)\nenum B { b; }\n";
    assert_eq!(codes(many), Vec::<String>::new());
}

#[test]
fn the_derive_caps_the_variants_and_their_payloads() {
    let crowded = "@derive(Sku)\nenum Fruit { a; b; c; d; }\n";
    assert_eq!(codes(crowded), ["E2201"]);
    let carrying = "@derive(Sku)\nenum Fruit { a; weighed(I64); }\n";
    assert_eq!(codes(carrying), ["E2201"]);
    let fits = "@derive(Order)\nenum Line { one(I64, I64); none; }\n";
    assert_eq!(codes(fits), Vec::<String>::new());
    let past = "@derive(Order)\nenum Line { one(I64, I64, I64); }\n";
    assert_eq!(codes(past), ["E2201"]);
    let text = "@derive(Order)\nenum Line { note(String); }\n";
    assert_eq!(codes(text), ["E2201"]);
}
