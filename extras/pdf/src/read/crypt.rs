//! The standard security handler: documents encrypted with RC4 or AES (128
//! and 256 bits, revisions 2 to 6), opened with the user password or the
//! owner password — an empty user password, most often, which only limits
//! what may be done with the document.

use sha2::{Digest, Sha256, Sha384, Sha512};

use super::document::ReadError;
use super::syntax::{Dict, Object, Ref};

/// The padding a password of fewer than 32 bytes is filled out with.
const PAD: [u8; 32] = [
    0x28, 0xbf, 0x4e, 0x5e, 0x4e, 0x75, 0x8a, 0x41, 0x64, 0x00, 0x4e, 0x56, 0xff, 0xfa, 0x01, 0x08,
    0x2e, 0x2e, 0x00, 0xb6, 0xd0, 0x68, 0x3e, 0x80, 0x2f, 0x0c, 0xa9, 0xfe, 0x64, 0x53, 0x69, 0x7a,
];

/// How strings or streams are encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    None,
    Rc4,
    Aes128,
    Aes256,
}

/// An opened document's key and methods.
pub struct Crypt {
    key: Vec<u8>,
    strings: Method,
    streams: Method,
}

impl Crypt {
    /// Open the encryption dictionary `dict` of a document whose first ID is
    /// `id` with `password`, as the user's or else the owner's.
    pub fn open(dict: &Dict, id: &[u8], password: &[u8]) -> Result<Crypt, ReadError> {
        if dict.name("Filter").is_some_and(|f| f != "Standard") {
            return Err(ReadError::Encryption);
        }
        let v = dict.int("V").unwrap_or(0);
        let r = dict.int("R").unwrap_or(2);
        let o = dict.get("O").and_then(Object::as_str).unwrap_or_default();
        let u = dict.get("U").and_then(Object::as_str).unwrap_or_default();
        let p = dict.int("P").unwrap_or(0) as i32;
        let metadata = dict
            .get("EncryptMetadata")
            .and_then(Object::as_bool)
            .unwrap_or(true);
        let method = |name: Option<&str>| -> Method {
            let Some(name) = name else { return Method::Rc4 };
            if name == "Identity" {
                return Method::None;
            }
            let filter = dict
                .get("CF")
                .and_then(Object::as_dict)
                .and_then(|cf| cf.get(name))
                .and_then(Object::as_dict)
                .and_then(|f| f.name("CFM"));
            match filter {
                Some("AESV2") => Method::Aes128,
                Some("AESV3") => Method::Aes256,
                Some("None") => Method::None,
                _ => Method::Rc4,
            }
        };
        let (strings, streams) = if v >= 4 {
            (method(dict.name("StrF")), method(dict.name("StmF")))
        } else {
            (Method::Rc4, Method::Rc4)
        };
        if r >= 5 {
            let oe = dict.get("OE").and_then(Object::as_str).unwrap_or_default();
            let ue = dict.get("UE").and_then(Object::as_str).unwrap_or_default();
            let key = key_r6(r, password, o, u, oe, ue).ok_or(ReadError::Password)?;
            return Ok(Crypt {
                key,
                strings,
                streams,
            });
        }
        let len = if v == 1 {
            5
        } else {
            (dict.int("Length").unwrap_or(40) / 8).clamp(5, 16) as usize
        };
        let user = |pw: &[u8]| {
            let key = key_r4(pw, o, p, id, r, len, metadata);
            check_user(&key, u, id, r).then_some(key)
        };
        let key = user(password)
            .or_else(|| user(&owner_to_user(password, o, r, len)))
            .ok_or(ReadError::Password)?;
        Ok(Crypt {
            key,
            strings,
            streams,
        })
    }

    /// `object` with its strings decrypted, as object `r` holds them.
    pub fn object(&self, object: Object, r: Ref) -> Object {
        if self.strings == Method::None {
            return object;
        }
        let key = self.object_key(r, self.strings);
        self.strings_in(object, &key)
    }

    fn strings_in(&self, object: Object, key: &[u8]) -> Object {
        match object {
            Object::Str(s) => Object::Str(decrypt(self.strings, key, &s)),
            Object::Array(a) => {
                Object::Array(a.into_iter().map(|o| self.strings_in(o, key)).collect())
            }
            Object::Dict(d) => Object::Dict(Dict(
                d.0.into_iter()
                    .map(|(k, v)| (k, self.strings_in(v, key)))
                    .collect(),
            )),
            other => other,
        }
    }

    /// A stream's stored bytes decrypted, as object `r` holds them; a
    /// stream naming its own crypt filter `Identity` is left as it is.
    pub fn stream(&self, bytes: &[u8], r: Ref, dict: &Dict) -> Vec<u8> {
        let identity = match dict.get("Filter") {
            Some(Object::Name(n)) => n.as_str() == "Crypt",
            Some(Object::Array(a)) => a.first().and_then(Object::as_name) == Some("Crypt"),
            _ => false,
        } && dict
            .get("DecodeParms")
            .and_then(Object::as_dict)
            .and_then(|p| p.name("Name"))
            .is_none_or(|n| n == "Identity");
        if self.streams == Method::None || identity {
            return bytes.to_vec();
        }
        let key = self.object_key(r, self.streams);
        decrypt(self.streams, &key, bytes)
    }

    fn object_key(&self, r: Ref, method: Method) -> Vec<u8> {
        if method == Method::Aes256 {
            return self.key.clone();
        }
        let mut m = Md5::new();
        m.update(&self.key);
        m.update(&r.num.to_le_bytes()[..3]);
        m.update(&r.generation.to_le_bytes());
        if method == Method::Aes128 {
            m.update(b"sAlT");
        }
        let digest = m.finish();
        digest[..(self.key.len() + 5).min(16)].to_vec()
    }
}

fn decrypt(method: Method, key: &[u8], data: &[u8]) -> Vec<u8> {
    match method {
        Method::None => data.to_vec(),
        Method::Rc4 => rc4(key, data),
        Method::Aes128 | Method::Aes256 => {
            if data.len() < 32 {
                return Vec::new();
            }
            let (iv, body) = data.split_at(16);
            let mut out = aes_cbc_decrypt(key, iv.try_into().unwrap(), body);
            if let Some(&pad) = out.last()
                && (1..=16).contains(&pad)
                && out.len() >= usize::from(pad)
            {
                out.truncate(out.len() - usize::from(pad));
            }
            out
        }
    }
}

fn padded(password: &[u8]) -> [u8; 32] {
    let mut out = PAD;
    let n = password.len().min(32);
    out[..n].copy_from_slice(&password[..n]);
    out[n..].copy_from_slice(&PAD[..32 - n]);
    out
}

/// The file key of revisions 2 to 4.
fn key_r4(
    password: &[u8],
    o: &[u8],
    p: i32,
    id: &[u8],
    r: i64,
    len: usize,
    metadata: bool,
) -> Vec<u8> {
    let mut m = Md5::new();
    m.update(&padded(password));
    m.update(&o[..o.len().min(32)]);
    m.update(&p.to_le_bytes());
    m.update(id);
    if r >= 4 && !metadata {
        m.update(&[0xff; 4]);
    }
    let mut digest = m.finish();
    if r >= 3 {
        for _ in 0..50 {
            let mut m = Md5::new();
            m.update(&digest[..len]);
            digest = m.finish();
        }
    }
    digest[..len].to_vec()
}

/// Whether `key` opens a document whose `U` entry is `u`.
fn check_user(key: &[u8], u: &[u8], id: &[u8], r: i64) -> bool {
    if r == 2 {
        return u.len() >= 32 && rc4(key, &PAD) == u[..32];
    }
    let mut m = Md5::new();
    m.update(&PAD);
    m.update(id);
    let mut out = rc4(key, &m.finish());
    for i in 1..=19u8 {
        let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
        out = rc4(&k, &out);
    }
    u.len() >= 16 && out[..16] == u[..16]
}

/// The user password the owner password `password` unlocks from `O`.
fn owner_to_user(password: &[u8], o: &[u8], r: i64, len: usize) -> Vec<u8> {
    let mut m = Md5::new();
    m.update(&padded(password));
    let mut digest = m.finish();
    if r >= 3 {
        for _ in 0..50 {
            let mut m = Md5::new();
            m.update(&digest);
            digest = m.finish();
        }
    }
    let key = &digest[..if r == 2 { 5 } else { len }];
    let mut user = o[..o.len().min(32)].to_vec();
    if r == 2 {
        user = rc4(key, &user);
    } else {
        for i in (0..=19u8).rev() {
            let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
            user = rc4(&k, &user);
        }
    }
    user
}

/// The file key of revisions 5 and 6, by the user password or the owner's.
fn key_r6(r: i64, password: &[u8], o: &[u8], u: &[u8], oe: &[u8], ue: &[u8]) -> Option<Vec<u8>> {
    if o.len() < 48 || u.len() < 48 {
        return None;
    }
    let password = &password[..password.len().min(127)];
    let hash = |salt: &[u8], extra: &[u8]| -> [u8; 32] {
        if r == 5 {
            let mut h = Sha256::new();
            h.update(password);
            h.update(salt);
            h.update(extra);
            h.finalize().into()
        } else {
            hash_r6(password, salt, extra)
        }
    };
    let zero = [0u8; 16];
    if hash(&u[32..40], &[]) == u[..32] {
        let k = hash(&u[40..48], &[]);
        return (ue.len() >= 32).then(|| aes_cbc_decrypt(&k, &zero, &ue[..32]));
    }
    if hash(&o[32..40], &u[..48]) == o[..32] {
        let k = hash(&o[40..48], &u[..48]);
        return (oe.len() >= 32).then(|| aes_cbc_decrypt(&k, &zero, &oe[..32]));
    }
    None
}

/// Revision 6's hardened hash.
fn hash_r6(password: &[u8], salt: &[u8], extra: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(password);
    h.update(salt);
    h.update(extra);
    let mut k: Vec<u8> = h.finalize().to_vec();
    let mut round = 0u32;
    loop {
        let mut k1 = Vec::with_capacity(64 * (password.len() + k.len() + extra.len()));
        for _ in 0..64 {
            k1.extend_from_slice(password);
            k1.extend_from_slice(&k);
            k1.extend_from_slice(extra);
        }
        let e = aes128_cbc_encrypt(
            k[..16].try_into().unwrap(),
            k[16..32].try_into().unwrap(),
            &k1,
        );
        let sum: u32 = e[..16].iter().map(|&b| u32::from(b)).sum();
        k = match sum % 3 {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        round += 1;
        if round >= 64 && u32::from(*e.last().unwrap()) <= round - 32 {
            break;
        }
    }
    k[..32].try_into().unwrap()
}

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len().max(1)]);
        s.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0u8, 0u8);
    data.iter()
        .map(|&b| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[usize::from(i)]);
            s.swap(usize::from(i), usize::from(j));
            b ^ s[usize::from(s[usize::from(i)].wrapping_add(s[usize::from(j)]))]
        })
        .collect()
}

/// MD5, as the key derivations of revisions 2 to 4 hash.
struct Md5 {
    state: [u32; 4],
    buf: Vec<u8>,
    len: u64,
}

impl Md5 {
    fn new() -> Self {
        Md5 {
            state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            buf: Vec::with_capacity(64),
            len: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.len += data.len() as u64;
        self.buf.extend_from_slice(data);
        let whole = self.buf.len() / 64 * 64;
        for block in self.buf[..whole].as_chunks::<64>().0 {
            md5_block(&mut self.state, block);
        }
        self.buf.drain(..whole);
    }

    fn finish(mut self) -> [u8; 16] {
        let bits = self.len.wrapping_mul(8);
        self.buf.push(0x80);
        while self.buf.len() % 64 != 56 {
            self.buf.push(0);
        }
        self.buf.extend_from_slice(&bits.to_le_bytes());
        let buf = std::mem::take(&mut self.buf);
        for block in buf.as_chunks::<64>().0 {
            md5_block(&mut self.state, block);
        }
        let mut out = [0u8; 16];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

fn md5_block(state: &mut [u32; 4], block: &[u8]) {
    const S: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
    static K: std::sync::OnceLock<[u32; 64]> = std::sync::OnceLock::new();
    let k = K.get_or_init(|| {
        std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32)
    });
    let m: [u32; 16] =
        std::array::from_fn(|i| u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap()));
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let rotated = a
            .wrapping_add(f)
            .wrapping_add(k[i])
            .wrapping_add(m[g])
            .rotate_left(S[i / 16 * 4 + i % 4]);
        a = d;
        d = c;
        c = b;
        b = b.wrapping_add(rotated);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}

/// AES's S-box and its inverse, built from the field: the multiplicative
/// inverse, then the affine map.
fn sboxes() -> &'static ([u8; 256], [u8; 256]) {
    static BOXES: std::sync::OnceLock<([u8; 256], [u8; 256])> = std::sync::OnceLock::new();
    BOXES.get_or_init(|| {
        let mut sbox = [0u8; 256];
        let mut inv = [0u8; 256];
        for (x, slot) in sbox.iter_mut().enumerate() {
            let i = if x == 0 {
                0
            } else {
                (1..256).find(|&y| gmul(x as u8, y as u8) == 1).unwrap() as u8
            };
            let s = i
                ^ i.rotate_left(1)
                ^ i.rotate_left(2)
                ^ i.rotate_left(3)
                ^ i.rotate_left(4)
                ^ 0x63;
            *slot = s;
            inv[usize::from(s)] = x as u8;
        }
        (sbox, inv)
    })
}

fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

/// The round keys of an AES-128 or AES-256 key, as 16-byte rounds.
fn expand(key: &[u8]) -> Vec<[u8; 16]> {
    let (sbox, _) = sboxes();
    let nk = key.len() / 4;
    let rounds = nk + 6;
    let mut w: Vec<[u8; 4]> = key.as_chunks::<4>().0.to_vec();
    let mut rcon = 1u8;
    for i in nk..4 * (rounds + 1) {
        let mut t = w[i - 1];
        if i % nk == 0 {
            t = [
                sbox[usize::from(t[1])],
                sbox[usize::from(t[2])],
                sbox[usize::from(t[3])],
                sbox[usize::from(t[0])],
            ];
            t[0] ^= rcon;
            rcon = gmul(rcon, 2);
        } else if nk > 6 && i % nk == 4 {
            t = t.map(|b| sbox[usize::from(b)]);
        }
        let prev = w[i - nk];
        w.push(std::array::from_fn(|j| prev[j] ^ t[j]));
    }
    w.as_chunks::<4>()
        .0
        .iter()
        .map(|c| std::array::from_fn(|i| c[i / 4][i % 4]))
        .collect()
}

fn encrypt_block(keys: &[[u8; 16]], block: &mut [u8; 16]) {
    let (sbox, _) = sboxes();
    let last = keys.len() - 1;
    xor(block, &keys[0]);
    for (round, key) in keys.iter().enumerate().skip(1) {
        for b in block.iter_mut() {
            *b = sbox[usize::from(*b)];
        }
        shift_rows(block);
        if round != last {
            mix_columns(block, [2, 3, 1, 1]);
        }
        xor(block, key);
    }
}

fn decrypt_block(keys: &[[u8; 16]], block: &mut [u8; 16]) {
    let (_, inv) = sboxes();
    let last = keys.len() - 1;
    xor(block, &keys[last]);
    for round in (0..last).rev() {
        unshift_rows(block);
        for b in block.iter_mut() {
            *b = inv[usize::from(*b)];
        }
        xor(block, &keys[round]);
        if round != 0 {
            mix_columns(block, [14, 11, 13, 9]);
        }
    }
}

fn xor(block: &mut [u8; 16], key: &[u8; 16]) {
    for (b, k) in block.iter_mut().zip(key) {
        *b ^= k;
    }
}

fn shift_rows(s: &mut [u8; 16]) {
    let t = *s;
    for c in 0..4 {
        for r in 0..4 {
            s[c * 4 + r] = t[((c + r) % 4) * 4 + r];
        }
    }
}

fn unshift_rows(s: &mut [u8; 16]) {
    let t = *s;
    for c in 0..4 {
        for r in 0..4 {
            s[((c + r) % 4) * 4 + r] = t[c * 4 + r];
        }
    }
}

fn mix_columns(s: &mut [u8; 16], m: [u8; 4]) {
    for c in 0..4 {
        let col: [u8; 4] = s[c * 4..c * 4 + 4].try_into().unwrap();
        for r in 0..4 {
            s[c * 4 + r] = (0..4).fold(0, |acc, i| acc ^ gmul(col[i], m[(i + 4 - r) % 4]));
        }
    }
}

fn aes_cbc_decrypt(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    if key.len() != 16 && key.len() != 32 {
        return Vec::new();
    }
    let keys = expand(key);
    let mut prev = *iv;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let mut block = *chunk;
        decrypt_block(&keys, &mut block);
        xor(&mut block, &prev);
        out.extend_from_slice(&block);
        prev = *chunk;
    }
    out
}

fn aes128_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let keys = expand(key);
    let mut prev = *iv;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let mut block = *chunk;
        xor(&mut block, &prev);
        encrypt_block(&keys, &mut block);
        out.extend_from_slice(&block);
        prev = block;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn md5_matches_its_vectors() {
        let md5 = |s: &[u8]| {
            let mut m = Md5::new();
            m.update(s);
            m.finish().to_vec()
        };
        assert_eq!(md5(b""), hex("d41d8cd98f00b204e9800998ecf8427e"));
        assert_eq!(md5(b"abc"), hex("900150983cd24fb0d6963f7d28e17f72"));
        let long =
            b"12345678901234567890123456789012345678901234567890123456789012345678901234567890";
        assert_eq!(md5(long), hex("57edf4a22be3c955ac49da2e2107b67a"));
    }

    #[test]
    fn aes_matches_fips_197() {
        let plain: [u8; 16] = hex("00112233445566778899aabbccddeeff").try_into().unwrap();
        for (key, cipher) in [
            (
                "000102030405060708090a0b0c0d0e0f",
                "69c4e0d86a7b0430d8cdb78070b4c55a",
            ),
            (
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
                "8ea2b7ca516745bfeafc49904b496089",
            ),
        ] {
            let keys = expand(&hex(key));
            let mut block = plain;
            encrypt_block(&keys, &mut block);
            assert_eq!(block.to_vec(), hex(cipher));
            decrypt_block(&keys, &mut block);
            assert_eq!(block, plain);
        }
    }

    #[test]
    fn rc4_matches_its_vector() {
        assert_eq!(rc4(b"Key", b"Plaintext"), hex("bbf316e8d940af0ad3"));
    }
}
