//! `viso::url`: the parts of a URL, as a link the app is opened with names
//! what to show. `notes://item/42?tab=info#top` is the scheme `notes`, the
//! host `item`, the path `["42"]`, the query `tab=info` and the fragment
//! `top`; a URL without `//` (`notes:item/42`) has no host, its path
//! `["item", "42"]`. Each part is percent-decoded, a query's `+` a space;
//! a part the URL lacks is empty.

use alloc::string::String;
use alloc::vec::Vec;

use crate::native::NativeLibrary;

/// The URL parsers.
pub static URL: NativeLibrary = NativeLibrary {
    path: "viso::url",
    version: 1,
    functions: &[
        crate::native!(fn "scheme" |_cx, url: String| -> String {
            Ok(Parts::of(&url).scheme.to_ascii_lowercase())
        })
        .pure(),
        crate::native!(fn "host" |_cx, url: String| -> String {
            Ok(Parts::of(&url).host().to_ascii_lowercase())
        })
        .pure(),
        crate::native!(fn "path" |_cx, url: String| -> Vec<String> {
            Ok(Parts::of(&url).path())
        })
        .pure(),
        crate::native!(fn "query" |_cx, url: String, name: String| -> Option<String> {
            Ok(Parts::of(&url).query(&name))
        })
        .pure(),
        crate::native!(fn "fragment" |_cx, url: String| -> String {
            Ok(decode(Parts::of(&url).fragment, false))
        })
        .pure(),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

/// A URL split at its delimiters, nothing decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts<'a> {
    pub scheme: &'a str,
    /// What follows `//` up to the path: user, host and port.
    pub authority: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub fragment: &'a str,
}

impl<'a> Parts<'a> {
    /// The parts of `url`.
    pub fn of(url: &'a str) -> Parts<'a> {
        let url = url.trim();
        let (rest, fragment) = url.split_once('#').unwrap_or((url, ""));
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (scheme, rest) = match rest.split_once(':') {
            Some((scheme, rest)) if is_scheme(scheme) => (scheme, rest),
            _ => ("", rest),
        };
        let (authority, path) = match rest.strip_prefix("//") {
            Some(rest) => rest.split_at(rest.find('/').unwrap_or(rest.len())),
            None => ("", rest),
        };
        Parts {
            scheme,
            authority,
            path,
            query,
            fragment,
        }
    }

    /// The host: the authority without its user and port.
    pub fn host(&self) -> String {
        let host = self
            .authority
            .rsplit_once('@')
            .map_or(self.authority, |(_, h)| h);
        let host = if host.starts_with('[') {
            // An IPv6 literal, its port after the `]`.
            host.find(']').map_or(host, |end| &host[..=end])
        } else {
            match host.rsplit_once(':') {
                Some((name, port))
                    if !name.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    name
                }
                _ => host,
            }
        };
        decode(host, false)
    }

    /// The path's segments, empty ones left out.
    pub fn path(&self) -> Vec<String> {
        self.path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(|segment| decode(segment, false))
            .collect()
    }

    /// The value of the query's first `name`; `None` when the query has none.
    pub fn query(&self, name: &str) -> Option<String> {
        self.query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
            .find(|(key, _)| decode(key, true) == name)
            .map(|(_, value)| decode(value, true))
    }
}

/// Whether `text` is a scheme: a letter, then letters, digits, `+`, `-` and
/// `.`.
fn is_scheme(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// `text` with each `%XX` decoded, and in a query each `+` as a space; bytes
/// that are no UTF-8 become U+FFFD.
pub fn decode(text: &str, query: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(hi), Some(lo)) => {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
            b'+' if query => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;
    use alloc::vec;

    use super::*;

    #[test]
    fn a_url_splits_into_its_parts() {
        let url =
            Parts::of("Notes://Item.Example:8080/42/%E4%BD%A0%20x//?tab=in+fo&empty&a=%3D#top%21");
        assert_eq!(url.scheme, "Notes");
        assert_eq!(url.host(), "Item.Example");
        assert_eq!(url.path(), vec!["42".to_owned(), "你 x".to_owned()]);
        assert_eq!(url.query("tab").as_deref(), Some("in fo"));
        assert_eq!(url.query("empty").as_deref(), Some(""));
        assert_eq!(url.query("a").as_deref(), Some("="));
        assert_eq!(url.query("none"), None);
        assert_eq!(decode(url.fragment, false), "top!");
    }

    #[test]
    fn a_url_without_an_authority_has_its_path_after_the_scheme() {
        let url = Parts::of("notes:item/42");
        assert_eq!((url.scheme, url.host().as_str()), ("notes", ""));
        assert_eq!(url.path(), vec!["item".to_owned(), "42".to_owned()]);
        let bare = Parts::of("/a/b?x=1");
        assert_eq!(bare.scheme, "");
        assert_eq!(bare.path(), vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(bare.query("x").as_deref(), Some("1"));
        let user = Parts::of("https://me:pw@[::1]:443/x");
        assert_eq!(user.host(), "[::1]");
        assert_eq!(Parts::of("https://[::1]/").host(), "[::1]");
        assert_eq!(Parts::of("x://h:port/").host(), "h:port");
    }

    #[test]
    fn a_broken_escape_is_kept() {
        assert_eq!(decode("100%", false), "100%");
        assert_eq!(decode("%zz%4", false), "%zz%4");
        assert_eq!(decode("%ff", false), "\u{fffd}");
    }
}
