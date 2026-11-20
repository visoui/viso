//! D-Bus messages: the fixed header, the header fields and the body.

use super::wire::{Malformed, Reader, Value, Writer, signature_of};

/// What a message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Call = 1,
    Return = 2,
    Error = 3,
    Signal = 4,
}

/// The sender does not want a reply.
pub const NO_REPLY_EXPECTED: u8 = 0x1;

/// A message, its header fields decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub kind: Kind,
    pub flags: u8,
    pub serial: u32,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub reply_serial: Option<u32>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub body: Vec<Value>,
}

impl Message {
    fn new(kind: Kind) -> Message {
        Message {
            kind,
            flags: 0,
            serial: 0,
            path: None,
            interface: None,
            member: None,
            error_name: None,
            reply_serial: None,
            destination: None,
            sender: None,
            body: Vec::new(),
        }
    }

    /// A method call.
    pub fn call(
        destination: Option<&str>,
        path: &str,
        interface: Option<&str>,
        member: &str,
        body: Vec<Value>,
    ) -> Message {
        Message {
            destination: destination.map(str::to_owned),
            path: Some(path.to_owned()),
            interface: interface.map(str::to_owned),
            member: Some(member.to_owned()),
            body,
            ..Message::new(Kind::Call)
        }
    }

    /// A signal from `path`.
    pub fn signal(path: &str, interface: &str, member: &str, body: Vec<Value>) -> Message {
        Message {
            path: Some(path.to_owned()),
            interface: Some(interface.to_owned()),
            member: Some(member.to_owned()),
            body,
            ..Message::new(Kind::Signal)
        }
    }

    /// The reply to `call`.
    pub fn reply_to(call: &Message, body: Vec<Value>) -> Message {
        Message {
            reply_serial: Some(call.serial),
            destination: call.sender.clone(),
            body,
            ..Message::new(Kind::Return)
        }
    }

    /// The error answering `call`.
    pub fn error_to(call: &Message, name: &str, text: &str) -> Message {
        Message {
            reply_serial: Some(call.serial),
            destination: call.sender.clone(),
            error_name: Some(name.to_owned()),
            body: vec![Value::str(text)],
            ..Message::new(Kind::Error)
        }
    }

    /// The message on the wire, as `serial`.
    pub fn encode(&self, serial: u32) -> Vec<u8> {
        let signature = signature_of(&self.body);
        let mut body = Writer::new();
        // The body is aligned as if it began at an 8-aligned offset, which
        // it does.
        for value in &self.body {
            body.value(value);
        }
        let mut fields = Vec::new();
        let mut field = |code: u8, value: Value| {
            fields.push(Value::Struct(vec![
                Value::Byte(code),
                Value::variant(value),
            ]));
        };
        if let Some(p) = &self.path {
            field(1, Value::Path(p.clone()));
        }
        if let Some(i) = &self.interface {
            field(2, Value::str(i.clone()));
        }
        if let Some(m) = &self.member {
            field(3, Value::str(m.clone()));
        }
        if let Some(e) = &self.error_name {
            field(4, Value::str(e.clone()));
        }
        if let Some(r) = self.reply_serial {
            field(5, Value::U32(r));
        }
        if let Some(d) = &self.destination {
            field(6, Value::str(d.clone()));
        }
        if let Some(s) = &self.sender {
            field(7, Value::str(s.clone()));
        }
        if !signature.is_empty() {
            field(8, Value::Sig(signature));
        }
        let mut w = Writer::new();
        w.buf
            .extend_from_slice(&[b'l', self.kind as u8, self.flags, 1]);
        w.buf
            .extend_from_slice(&(body.buf.len() as u32).to_le_bytes());
        w.buf.extend_from_slice(&serial.to_le_bytes());
        w.value(&Value::Array("(yv)".into(), fields));
        w.pad(8);
        w.buf.extend_from_slice(&body.buf);
        w.buf
    }

    /// How long the message starting `head` (its first 16 bytes) is in
    /// all.
    pub fn length(head: &[u8; 16]) -> Result<usize, Malformed> {
        let read = |at: usize| {
            let b = [head[at], head[at + 1], head[at + 2], head[at + 3]];
            match head[0] {
                b'l' => Ok(u32::from_le_bytes(b)),
                b'B' => Ok(u32::from_be_bytes(b)),
                _ => Err(Malformed("an unknown byte order")),
            }
        };
        let body = read(4)? as usize;
        let fields = read(12)? as usize;
        let len = (16 + fields).next_multiple_of(8) + body;
        if len > 1 << 27 {
            return Err(Malformed("a message over 128 MiB"));
        }
        Ok(len)
    }

    /// The message `bytes` hold, whole.
    pub fn decode(bytes: &[u8]) -> Result<Message, Malformed> {
        if bytes.len() < 16 {
            return Err(Malformed("a message shorter than its header"));
        }
        if bytes[0] != b'l' {
            // Buses speak the byte order of the client that connected; a
            // little-endian client is answered little-endian.
            return Err(Malformed("a big-endian message"));
        }
        let kind = match bytes[1] {
            1 => Kind::Call,
            2 => Kind::Return,
            3 => Kind::Error,
            4 => Kind::Signal,
            _ => return Err(Malformed("an unknown message type")),
        };
        let mut r = Reader::new(bytes, 4);
        let body_len = r.u32()? as usize;
        let serial = r.u32()?;
        let fields = r.value("a(yv)")?;
        r.align(8)?;
        let body_start = r.at;
        if body_start + body_len != bytes.len() {
            return Err(Malformed("a body of another length than declared"));
        }
        let mut message = Message {
            flags: bytes[2],
            serial,
            ..Message::new(kind)
        };
        let mut signature = String::new();
        for field in fields.items().unwrap_or_default() {
            let Some([Value::Byte(code), value]) = field.items() else {
                continue;
            };
            let value = value.unwrapped();
            match code {
                1 => message.path = value.as_str().map(str::to_owned),
                2 => message.interface = value.as_str().map(str::to_owned),
                3 => message.member = value.as_str().map(str::to_owned),
                4 => message.error_name = value.as_str().map(str::to_owned),
                5 => message.reply_serial = value.as_u32(),
                6 => message.destination = value.as_str().map(str::to_owned),
                7 => message.sender = value.as_str().map(str::to_owned),
                8 => signature = value.as_str().unwrap_or_default().to_owned(),
                _ => {}
            }
        }
        // Body offsets count from the body's start, which is 8-aligned.
        let body = &bytes[body_start..];
        message.body = Reader::new(body, 0).values(&signature)?;
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_round_trips() {
        let mut call = Message::call(
            Some("org.example"),
            "/a",
            Some("org.example.I"),
            "Do",
            vec![Value::str("x"), Value::U32(3)],
        );
        call.sender = Some(":1.4".into());
        let bytes = call.encode(9);
        let head: [u8; 16] = bytes[..16].try_into().unwrap();
        assert_eq!(Message::length(&head).unwrap(), bytes.len());
        let back = Message::decode(&bytes).unwrap();
        assert_eq!(
            back,
            Message {
                serial: 9,
                ..call.clone()
            }
        );
        let reply = Message::reply_to(&back, vec![]);
        let back = Message::decode(&reply.encode(10)).unwrap();
        assert_eq!((back.kind, back.reply_serial), (Kind::Return, Some(9)));
        assert_eq!(back.destination.as_deref(), Some(":1.4"));
    }

    #[test]
    fn a_message_declared_longer_than_it_is_is_refused() {
        let mut bytes = Message::signal("/", "a.b", "C", vec![Value::U32(1)]).encode(1);
        bytes.pop();
        assert!(Message::decode(&bytes).is_err());
    }
}
