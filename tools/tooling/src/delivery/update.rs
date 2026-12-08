//! Signed updates for the `viso-updater` plugin: the entry `viso package`
//! writes beside a desktop package, and the feed a release serves.
//!
//! A feed is JSON:
//!
//! ```json
//! {"format":"viso-update","version":"1.2.0","notes":"…",
//!  "packages":[{"target":"macos-aarch64","url":"notes-1.2.0-aarch64.dmg",
//!               "size":12345678,"sha256":"…","signature":"…"}]}
//! ```
//!
//! Each package's `signature` is Ed25519, in Base64, over
//! `viso-update 1\n<version>\n<target>\n<size>\n<sha256>\n`: what the
//! package is, not where it is, so a feed may move its files and a `url`
//! is resolved against the feed's own. The project's public key, in
//! `[package.update]`, is built into the app, which installs only what
//! verifies against it, and only a newer version than its own.

use std::fmt;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use viso_ende::{JsonValue, JsonWriter};
use viso_package::base64;

use super::Platform;

/// The name of the file holding a package's entry, and of a feed.
pub const FILE: &str = "update.json";
/// The variable holding the project's signing key, as `viso updater
/// keygen` printed it.
pub const SIGNING_KEY_ENV: &str = "VISO_UPDATE_SIGNING_KEY";
/// The feed's `format`.
pub const FORMAT: &str = "viso-update";

/// A project's update signing key: an Ed25519 key from a 32-byte seed.
#[derive(Clone)]
pub struct UpdateKey(SigningKey);

impl fmt::Debug for UpdateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UpdateKey({})", self.public())
    }
}

impl UpdateKey {
    /// A new key, from the system's randomness.
    pub fn generate() -> Result<UpdateKey, String> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("no randomness for a key: {e}"))?;
        Ok(UpdateKey(SigningKey::from_bytes(&seed)))
    }

    /// The key `text` holds: its seed in Base64.
    pub fn parse(text: &str) -> Option<UpdateKey> {
        let seed: [u8; 32] = base64::decode(text.trim())?.try_into().ok()?;
        Some(UpdateKey(SigningKey::from_bytes(&seed)))
    }

    /// The key in [`SIGNING_KEY_ENV`], if it is set: an error when it holds
    /// no key.
    pub fn from_env() -> Result<Option<UpdateKey>, String> {
        match std::env::var(SIGNING_KEY_ENV) {
            Err(_) => Ok(None),
            Ok(text) => UpdateKey::parse(&text).map(Some).ok_or_else(|| {
                format!("`{SIGNING_KEY_ENV}` holds no key from `viso updater keygen`")
            }),
        }
    }

    /// The seed, in Base64: the secret to keep.
    pub fn secret(&self) -> String {
        base64::encode(&self.0.to_bytes())
    }

    /// The public key, in Base64, for `[package.update] public_key`.
    pub fn public(&self) -> String {
        base64::encode(self.0.verifying_key().as_bytes())
    }

    fn sign(&self, message: &[u8]) -> String {
        base64::encode(&self.0.sign(message).to_bytes())
    }
}

/// What a package's signature covers.
fn message(version: &str, target: &str, size: u64, sha256: &str) -> Vec<u8> {
    format!("viso-update 1\n{version}\n{target}\n{size}\n{sha256}\n").into_bytes()
}

/// A package of a feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `<os>-<arch>`, such as `macos-aarch64`.
    pub target: String,
    /// Where it is, relative to the feed or absolute.
    pub url: String,
    pub size: u64,
    /// Its SHA-256, in lowercase hex.
    pub sha256: String,
    /// Ed25519 over what it is, in Base64.
    pub signature: String,
}

impl Entry {
    /// Whether the entry is `version`'s, signed by the key `public`.
    pub fn verifies(&self, version: &str, public: &str) -> bool {
        let Some(public) = base64::decode(public).and_then(|k| <[u8; 32]>::try_from(k).ok()) else {
            return false;
        };
        let Some(signature) =
            base64::decode(&self.signature).and_then(|s| <[u8; 64]>::try_from(s).ok())
        else {
            return false;
        };
        let Ok(key) = VerifyingKey::from_bytes(&public) else {
            return false;
        };
        key.verify(
            &message(version, &self.target, self.size, &self.sha256),
            &Signature::from_bytes(&signature),
        )
        .is_ok()
    }
}

/// A feed: one version, its notes and its packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    pub version: String,
    pub notes: String,
    pub entries: Vec<Entry>,
}

impl Feed {
    /// The feed as JSON.
    pub fn json(&self) -> String {
        let mut w = JsonWriter::new();
        w.begin_object();
        w.name("format");
        w.string(FORMAT);
        w.name("version");
        w.string(&self.version);
        w.name("notes");
        w.string(&self.notes);
        w.name("packages");
        w.begin_array();
        for entry in &self.entries {
            w.begin_object();
            w.name("target");
            w.string(&entry.target);
            w.name("url");
            w.string(&entry.url);
            w.name("size");
            w.uint(entry.size);
            w.name("sha256");
            w.string(&entry.sha256);
            w.name("signature");
            w.string(&entry.signature);
            w.end_object();
        }
        w.end_array();
        w.end_object();
        let mut text = w.into_string();
        text.push('\n');
        text
    }

    /// The feed `text` holds.
    pub fn parse(text: &str) -> Result<Feed, String> {
        let json = JsonValue::parse(text).map_err(|e| e.to_string())?;
        let field = |v: &JsonValue, key: &str| -> Result<String, String> {
            v.get(key)
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("`{key}` is missing"))
        };
        if field(&json, "format")? != FORMAT {
            return Err(format!("not a `{FORMAT}` feed"));
        }
        let entries = json
            .get("packages")
            .and_then(JsonValue::as_array)
            .ok_or("`packages` is missing")?
            .iter()
            .map(|p| {
                let size = p
                    .get("size")
                    .and_then(JsonValue::as_f64)
                    .filter(|s| *s >= 0.0 && s.fract() == 0.0)
                    .ok_or("`size` is missing")?;
                Ok(Entry {
                    target: field(p, "target")?,
                    url: field(p, "url")?,
                    size: size as u64,
                    sha256: field(p, "sha256")?,
                    signature: field(p, "signature")?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Feed {
            version: field(&json, "version")?,
            notes: json
                .get("notes")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_owned(),
            entries,
        })
    }
}

/// The target this machine's desktop packages are for: `<os>-<arch>`.
pub fn target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The artifact an installed copy on `platform` updates from: the disk
/// image on macOS, the archive on Windows and Linux, whose files replace
/// the program's where it was unpacked. An MSIX is updated by Windows, not
/// the app. `None` for a platform whose store updates it.
fn updated_from(platform: Platform, artifacts: &[(&'static str, PathBuf)]) -> Option<PathBuf> {
    let kind = match platform {
        Platform::MacOs => "dmg",
        Platform::Windows | Platform::Linux => "archive",
        _ => return None,
    };
    artifacts
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, p)| p.clone())
}

/// Whether a package for `platform` carries an update entry.
pub fn updates(platform: Platform) -> bool {
    matches!(
        platform,
        Platform::MacOs | Platform::Windows | Platform::Linux
    )
}

/// The signed entry of the package among `artifacts` an installed copy of
/// `version` on `platform` updates from.
pub fn entry_for(
    version: &str,
    platform: Platform,
    artifacts: &[(&'static str, PathBuf)],
    key: &UpdateKey,
) -> Result<Entry, String> {
    let file = updated_from(platform, artifacts).ok_or("no package to update from")?;
    signed(version, &target(), &file, key)
}

/// The entry of `file` for `target`, signed with `key`.
pub fn signed(version: &str, target: &str, file: &Path, key: &UpdateKey) -> Result<Entry, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let size = bytes.len() as u64;
    Ok(Entry {
        target: target.to_owned(),
        url: file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        size,
        signature: key.sign(&message(version, target, size, &sha256)),
        sha256,
    })
}

/// The feed of `version` from `parts`, each a package's own: their
/// packages together, one per target, each verified against `public`, the
/// later of two for one target kept. Each `url` is prefixed with `base`
/// when there is one.
pub fn merge(
    parts: &[Feed],
    notes: &str,
    public: &str,
    base: Option<&str>,
) -> Result<Feed, String> {
    let version = parts
        .first()
        .ok_or("no update entries to merge")?
        .version
        .clone();
    let mut entries: Vec<Entry> = Vec::new();
    for part in parts {
        if part.version != version {
            return Err(format!(
                "entries of `{version}` and `{}`: one version a feed",
                part.version
            ));
        }
        for entry in &part.entries {
            if !entry.verifies(&version, public) {
                return Err(format!(
                    "the `{}` entry is not signed with the project's update key",
                    entry.target
                ));
            }
            let mut entry = entry.clone();
            if let Some(base) = base {
                entry.url = format!("{}/{}", base.trim_end_matches('/'), entry.url);
            }
            entries.retain(|e| e.target != entry.target);
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| a.target.cmp(&b.target));
    Ok(Feed {
        version,
        notes: notes.to_owned(),
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> UpdateKey {
        UpdateKey::parse(&base64::encode(&[7u8; 32])).unwrap()
    }

    #[test]
    fn a_signed_entry_verifies_against_its_key_alone() {
        let dir = std::env::temp_dir().join(format!("viso-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("notes-1.2.0-aarch64.dmg");
        std::fs::write(&file, b"the package").unwrap();
        let key = key();
        let entry = signed("1.2.0", "macos-aarch64", &file, &key).unwrap();
        assert_eq!(entry.url, "notes-1.2.0-aarch64.dmg");
        assert_eq!(entry.size, 11);
        assert!(entry.verifies("1.2.0", &key.public()));
        // Another version, another key, another size: refused.
        assert!(!entry.verifies("1.2.1", &key.public()));
        let other = UpdateKey::generate().unwrap();
        assert!(!entry.verifies("1.2.0", &other.public()));
        let mut grown = entry.clone();
        grown.size += 1;
        assert!(!grown.verifies("1.2.0", &key.public()));
        assert_eq!(
            UpdateKey::parse(&key.secret()).unwrap().public(),
            key.public()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_feed_merges_its_packages_and_reads_back() {
        let key = key();
        let dir = std::env::temp_dir().join(format!("viso-feed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mac = dir.join("a.dmg");
        let win = dir.join("a.msix");
        std::fs::write(&mac, b"mac").unwrap();
        std::fs::write(&win, b"win").unwrap();
        let part = |target: &str, file: &Path| Feed {
            version: "2.0.0".into(),
            notes: String::new(),
            entries: vec![signed("2.0.0", target, file, &key).unwrap()],
        };
        let parts = [part("windows-x86_64", &win), part("macos-aarch64", &mac)];
        let feed = merge(
            &parts,
            "Faster sync",
            &key.public(),
            Some("https://example.com/dl/"),
        )
        .unwrap();
        assert_eq!(feed.entries[0].target, "macos-aarch64");
        assert_eq!(feed.entries[1].url, "https://example.com/dl/a.msix");
        assert_eq!(Feed::parse(&feed.json()).unwrap(), feed);
        let other = UpdateKey::generate().unwrap();
        assert!(merge(&parts, "", &other.public(), None).is_err());
        let mixed = [
            part("macos-aarch64", &mac),
            Feed {
                version: "2.0.1".into(),
                ..part("linux-x86_64", &mac)
            },
        ];
        assert!(merge(&mixed, "", &key.public(), None).is_err());
        assert!(Feed::parse("{\"format\":\"other\"}").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
