//! D-Bus values and their marshalling: the wire format of the D-Bus
//! specification, little-endian, every value aligned to its type's
//! boundary from the start of the message.

use std::fmt;

/// A D-Bus value, as typed as its signature.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    /// An object path.
    Path(String),
    /// A signature.
    Sig(String),
    Variant(Box<Value>),
    /// An array of values of the element signature.
    Array(String, Vec<Value>),
    /// A dictionary: key and value signatures, then the entries.
    Dict(String, String, Vec<(Value, Value)>),
    Struct(Vec<Value>),
    /// A file descriptor's index among the message's.
    Fd(u32),
}

impl Value {
    pub fn str(s: impl Into<String>) -> Value {
        Value::Str(s.into())
    }

    pub fn path(s: impl Into<String>) -> Value {
        Value::Path(s.into())
    }

    pub fn variant(v: Value) -> Value {
        Value::Variant(Box::new(v))
    }

    /// An `a{sv}` from its entries.
    pub fn dict_sv(entries: impl IntoIterator<Item = (String, Value)>) -> Value {
        Value::Dict(
            "s".into(),
            "v".into(),
            entries
                .into_iter()
                .map(|(k, v)| (Value::Str(k), Value::variant(v)))
                .collect(),
        )
    }

    /// An array of strings.
    pub fn strs<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Value {
        Value::Array(
            "s".into(),
            items.into_iter().map(|s| Value::Str(s.into())).collect(),
        )
    }

    /// The value's signature.
    pub fn signature(&self) -> String {
        let mut s = String::new();
        self.write_signature(&mut s);
        s
    }

    fn write_signature(&self, out: &mut String) {
        match self {
            Value::Byte(_) => out.push('y'),
            Value::Bool(_) => out.push('b'),
            Value::I16(_) => out.push('n'),
            Value::U16(_) => out.push('q'),
            Value::I32(_) => out.push('i'),
            Value::U32(_) => out.push('u'),
            Value::I64(_) => out.push('x'),
            Value::U64(_) => out.push('t'),
            Value::F64(_) => out.push('d'),
            Value::Str(_) => out.push('s'),
            Value::Path(_) => out.push('o'),
            Value::Sig(_) => out.push('g'),
            Value::Variant(_) => out.push('v'),
            Value::Fd(_) => out.push('h'),
            Value::Array(element, _) => {
                out.push('a');
                out.push_str(element);
            }
            Value::Dict(key, value, _) => {
                out.push_str("a{");
                out.push_str(key);
                out.push_str(value);
                out.push('}');
            }
            Value::Struct(fields) => {
                out.push('(');
                for field in fields {
                    field.write_signature(out);
                }
                out.push(')');
            }
        }
    }

    /// The value inside any variants around it.
    pub fn unwrapped(&self) -> &Value {
        let mut v = self;
        while let Value::Variant(inner) = v {
            v = inner;
        }
        v
    }

    pub fn as_str(&self) -> Option<&str> {
        match self.unwrapped() {
            Value::Str(s) | Value::Path(s) | Value::Sig(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self.unwrapped() {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Any integer that fits.
    pub fn as_i64(&self) -> Option<i64> {
        Some(match self.unwrapped() {
            Value::Byte(n) => i64::from(*n),
            Value::I16(n) => i64::from(*n),
            Value::U16(n) => i64::from(*n),
            Value::I32(n) => i64::from(*n),
            Value::U32(n) => i64::from(*n),
            Value::I64(n) => *n,
            Value::U64(n) => i64::try_from(*n).ok()?,
            _ => return None,
        })
    }

    pub fn as_u32(&self) -> Option<u32> {
        self.as_i64().and_then(|n| u32::try_from(n).ok())
    }

    pub fn as_i32(&self) -> Option<i32> {
        self.as_i64().and_then(|n| i32::try_from(n).ok())
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self.unwrapped() {
            Value::F64(f) => Some(*f),
            _ => None,
        }
    }

    /// The fields of a struct, or the items of an array.
    pub fn items(&self) -> Option<&[Value]> {
        match self.unwrapped() {
            Value::Struct(v) | Value::Array(_, v) => Some(v),
            _ => None,
        }
    }

    /// The entries of a dictionary.
    pub fn entries(&self) -> Option<&[(Value, Value)]> {
        match self.unwrapped() {
            Value::Dict(_, _, e) => Some(e),
            _ => None,
        }
    }
}

/// A body or value that does not follow its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed D-Bus data: {}", self.0)
    }
}

/// The alignment of the type a signature starts with.
fn alignment(code: u8) -> usize {
    match code {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h' => 4,
        _ => 8, // x t d ( {
    }
}

/// Writes values at offsets counted from the message's start.
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer { buf: Vec::new() }
    }

    pub fn pad(&mut self, to: usize) {
        while !self.buf.len().is_multiple_of(to) {
            self.buf.push(0);
        }
    }

    fn u32(&mut self, n: u32) {
        self.pad(4);
        self.buf.extend_from_slice(&n.to_le_bytes());
    }

    fn string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    fn signature(&mut self, s: &str) {
        self.buf.push(s.len() as u8);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    pub fn value(&mut self, value: &Value) {
        match value {
            Value::Byte(n) => self.buf.push(*n),
            Value::Bool(b) => self.u32(u32::from(*b)),
            Value::I16(n) => {
                self.pad(2);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            Value::U16(n) => {
                self.pad(2);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            Value::I32(n) => {
                self.pad(4);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            Value::U32(n) | Value::Fd(n) => self.u32(*n),
            Value::I64(n) => {
                self.pad(8);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            Value::U64(n) => {
                self.pad(8);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            Value::F64(n) => {
                self.pad(8);
                self.buf.extend_from_slice(&n.to_le_bytes());
            }
            Value::Str(s) | Value::Path(s) => self.string(s),
            Value::Sig(s) => self.signature(s),
            Value::Variant(inner) => {
                self.signature(&inner.signature());
                self.value(inner);
            }
            Value::Array(element, items) => {
                let align = alignment(element.as_bytes().first().copied().unwrap_or(b'y'));
                self.array(align, |w| items.iter().for_each(|item| w.value(item)));
            }
            Value::Dict(_, _, entries) => self.array(8, |w| {
                for (k, v) in entries {
                    w.pad(8);
                    w.value(k);
                    w.value(v);
                }
            }),
            Value::Struct(fields) => {
                self.pad(8);
                fields.iter().for_each(|field| self.value(field));
            }
        }
    }

    /// An array: its length, padding to the element's alignment (not
    /// counted), then the elements.
    fn array(&mut self, align: usize, items: impl FnOnce(&mut Writer)) {
        self.u32(0);
        let at = self.buf.len() - 4;
        self.pad(align);
        let start = self.buf.len();
        items(self);
        let len = (self.buf.len() - start) as u32;
        self.buf[at..at + 4].copy_from_slice(&len.to_le_bytes());
    }
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads values from a message, offsets counted from its start.
pub struct Reader<'a> {
    pub buf: &'a [u8],
    pub at: usize,
    /// Arrays and variants nested: bounded, as the specification bounds them.
    depth: u32,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8], at: usize) -> Reader<'a> {
        Reader { buf, at, depth: 0 }
    }

    pub fn align(&mut self, to: usize) -> Result<(), Malformed> {
        let next = self.at.next_multiple_of(to);
        if next > self.buf.len() {
            return Err(Malformed("padding past the end"));
        }
        self.at = next;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let end = self.at.checked_add(n).ok_or(Malformed("length overflow"))?;
        let bytes = self
            .buf
            .get(self.at..end)
            .ok_or(Malformed("value past the end"))?;
        self.at = end;
        Ok(bytes)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        self.align(N)?;
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }

    pub fn u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_le_bytes(self.fixed::<4>()?))
    }

    fn string(&mut self) -> Result<String, Malformed> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        if self.take(1)? != [0] {
            return Err(Malformed("a string without its NUL"));
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| Malformed("a string not UTF-8"))
    }

    fn signature(&mut self) -> Result<String, Malformed> {
        let len = usize::from(self.take(1)?[0]);
        let bytes = self.take(len)?;
        if self.take(1)? != [0] {
            return Err(Malformed("a signature without its NUL"));
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| Malformed("a signature not ASCII"))
    }

    /// Every value of `signature`, in order.
    pub fn values(&mut self, signature: &str) -> Result<Vec<Value>, Malformed> {
        let mut out = Vec::new();
        let mut rest = signature;
        while !rest.is_empty() {
            let (one, after) = split_one(rest)?;
            out.push(self.value(one)?);
            rest = after;
        }
        Ok(out)
    }

    /// The value of the single complete type `sig`.
    pub fn value(&mut self, sig: &str) -> Result<Value, Malformed> {
        let code = *sig
            .as_bytes()
            .first()
            .ok_or(Malformed("an empty signature"))?;
        Ok(match code {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => match self.u32()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                _ => return Err(Malformed("a boolean neither 0 nor 1")),
            },
            b'n' => Value::I16(i16::from_le_bytes(self.fixed()?)),
            b'q' => Value::U16(u16::from_le_bytes(self.fixed()?)),
            b'i' => Value::I32(i32::from_le_bytes(self.fixed()?)),
            b'u' => Value::U32(self.u32()?),
            b'h' => Value::Fd(self.u32()?),
            b'x' => Value::I64(i64::from_le_bytes(self.fixed()?)),
            b't' => Value::U64(u64::from_le_bytes(self.fixed()?)),
            b'd' => Value::F64(f64::from_le_bytes(self.fixed()?)),
            b's' => Value::Str(self.string()?),
            b'o' => Value::Path(self.string()?),
            b'g' => Value::Sig(self.signature()?),
            b'v' => {
                self.nest()?;
                let inner = self.signature()?;
                let (one, rest) = split_one(&inner)?;
                if !rest.is_empty() {
                    return Err(Malformed("a variant of more than one type"));
                }
                let value = self.value(one)?;
                self.depth -= 1;
                Value::Variant(Box::new(value))
            }
            b'(' => {
                self.align(8)?;
                let inner = &sig[1..sig.len() - 1];
                Value::Struct(self.values(inner)?)
            }
            b'a' => {
                self.nest()?;
                let len = self.u32()? as usize;
                let element = &sig[1..];
                let first = *element
                    .as_bytes()
                    .first()
                    .ok_or(Malformed("an array of nothing"))?;
                self.align(alignment(first))?;
                let end = self
                    .at
                    .checked_add(len)
                    .ok_or(Malformed("length overflow"))?;
                if end > self.buf.len() || len > 1 << 26 {
                    return Err(Malformed("an array past the end"));
                }
                let value = if first == b'{' {
                    let inner = &element[1..element.len() - 1];
                    let (key, value) = split_one(inner)?;
                    let mut entries = Vec::new();
                    while self.at < end {
                        self.align(8)?;
                        let k = self.value(key)?;
                        let v = self.value(value)?;
                        entries.push((k, v));
                    }
                    Value::Dict(key.to_owned(), value.to_owned(), entries)
                } else {
                    let mut items = Vec::new();
                    while self.at < end {
                        items.push(self.value(element)?);
                    }
                    Value::Array(element.to_owned(), items)
                };
                if self.at != end {
                    return Err(Malformed("an array's elements overran it"));
                }
                self.depth -= 1;
                value
            }
            _ => return Err(Malformed("an unknown type code")),
        })
    }

    fn nest(&mut self) -> Result<(), Malformed> {
        self.depth += 1;
        if self.depth > 64 {
            return Err(Malformed("nested too deep"));
        }
        Ok(())
    }
}

/// The first complete type of `sig` and what follows it.
pub fn split_one(sig: &str) -> Result<(&str, &str), Malformed> {
    let bytes = sig.as_bytes();
    let mut i = 0;
    // Arrays prefix their element.
    while bytes.get(i) == Some(&b'a') {
        i += 1;
    }
    let end = match bytes.get(i) {
        None => return Err(Malformed("a signature that ends inside a type")),
        Some(b'(') | Some(b'{') => {
            let mut depth = 0usize;
            let mut j = i;
            loop {
                match bytes.get(j) {
                    Some(b'(') | Some(b'{') => depth += 1,
                    Some(b')') | Some(b'}') => {
                        depth -= 1;
                        if depth == 0 {
                            break j + 1;
                        }
                    }
                    Some(_) => {}
                    None => return Err(Malformed("an unclosed struct")),
                }
                j += 1;
            }
        }
        Some(_) => i + 1,
    };
    Ok((&sig[..end], &sig[end..]))
}

/// The signature of `values`, one after another.
pub fn signature_of(values: &[Value]) -> String {
    values.iter().map(Value::signature).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(values: Vec<Value>) {
        let sig = signature_of(&values);
        let mut w = Writer::new();
        for v in &values {
            w.value(v);
        }
        let back = Reader::new(&w.buf, 0).values(&sig).unwrap();
        assert_eq!(back, values, "{sig}");
    }

    #[test]
    fn values_round_trip_through_the_wire() {
        round_trip(vec![
            Value::Byte(7),
            Value::Bool(true),
            Value::I16(-3),
            Value::U64(1 << 40),
            Value::str("héllo"),
            Value::path("/a/b"),
            Value::Sig("a{sv}".into()),
            Value::F64(0.25),
        ]);
        round_trip(vec![
            Value::U32(1),
            Value::Struct(vec![
                Value::I32(0),
                Value::dict_sv([("label".into(), Value::str("x"))]),
                Value::Array("v".into(), vec![Value::variant(Value::I32(2))]),
            ]),
        ]);
        round_trip(vec![Value::Array(
            "(iiay)".into(),
            vec![Value::Struct(vec![
                Value::I32(2),
                Value::I32(1),
                Value::Array("y".into(), vec![Value::Byte(1), Value::Byte(2)]),
            ])],
        )]);
        round_trip(vec![Value::Array("s".into(), Vec::new()), Value::Byte(1)]);
        round_trip(vec![Value::Dict("s".into(), "v".into(), Vec::new())]);
    }

    #[test]
    fn the_layout_matches_the_specification() {
        // `(yu)`: the byte, three bytes of padding, the integer.
        let mut w = Writer::new();
        w.value(&Value::Struct(vec![Value::Byte(1), Value::U32(2)]));
        assert_eq!(w.buf, [1, 0, 0, 0, 2, 0, 0, 0]);
        // `at` empty: the length, then padding to 8 that it does not count.
        let mut w = Writer::new();
        w.value(&Value::Array("t".into(), Vec::new()));
        assert_eq!(w.buf, [0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn bad_data_is_refused_not_trusted() {
        assert!(Reader::new(&[5, 0, 0, 0, b'a'], 0).value("s").is_err());
        assert!(Reader::new(&[2, 0, 0, 0], 0).value("b").is_err());
        assert!(Reader::new(&[255, 255, 255, 255], 0).value("ay").is_err());
        assert!(split_one("(ii").is_err());
        assert_eq!(split_one("a{sv}u").unwrap(), ("a{sv}", "u"));
        assert_eq!(split_one("(ia{sv}av)").unwrap(), ("(ia{sv}av)", ""));
    }
}
