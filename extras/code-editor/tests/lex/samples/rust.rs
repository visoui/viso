//! Module docs.
use std::collections::HashMap;

/// A point.
#[derive(Debug, Clone)]
pub struct Point<'a, T: Copy> {
    pub x: f32,
    name: &'a str,
    data: Vec<T>,
}

impl<'a, T: Copy> Point<'a, T> {
    pub const ORIGIN: u32 = 0x1F_u32;

    fn len(&self) -> usize {
        let s = "tab\t and \u{1F600} quote \" done";
        let r = r#"raw "string""#;
        let b = b'x';
        let c = '\n';
        /* block /* nested */ still */
        println!("{} {}", s, self.x);
        'outer: loop {
            break 'outer;
        }
        self.data.len() + 1.5e3 as usize + 1_000
    }
}

fn main() {
    let m: HashMap<String, i32> = HashMap::new();
    let multi = "first line
second line";
    let raw = r##"
spans "#" lines
"##;
    std::process::exit(match m.get("k") { Some(v) => *v, None => 0 });
}
