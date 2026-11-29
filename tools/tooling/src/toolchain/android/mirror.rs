//! Where the Android repository is read from: Google's, or Tencent Cloud's
//! mirror of it, which holds the same manifests and archives byte for byte.
//! A machine in mainland China (as ipinfo.io places it) reads the mirror
//! first; any other reads Google's first. Each falls back to the other when
//! the first cannot be reached. `VISO_ANDROID_MIRROR` (`google` or
//! `tencent`) picks the first without asking ipinfo.io. Every archive is
//! still checked against the size and SHA-1 its manifest pins, wherever it
//! came from.

use viso_ende::JsonValue;

use crate::toolchain::download::{self, Transfer};

/// Google's repository.
pub const GOOGLE: &str = "https://dl.google.com/android/repository/";
/// Tencent Cloud's mirror of it.
pub const TENCENT: &str = "https://mirrors.cloud.tencent.com/AndroidSDK/";
/// What tells the country this machine reaches the network from.
pub const IPINFO: &str = "https://ipinfo.io/json";

/// The repository roots to read, in order.
pub fn bases(transfer: &dyn Transfer) -> [&'static str; 2] {
    let tencent_first = match std::env::var("VISO_ANDROID_MIRROR").ok().as_deref() {
        Some("tencent") => true,
        Some("google") => false,
        _ => download::text(IPINFO, transfer)
            .ok()
            .is_some_and(|json| country(&json).as_deref() == Some("CN")),
    };
    if tencent_first {
        [TENCENT, GOOGLE]
    } else {
        [GOOGLE, TENCENT]
    }
}

/// The host of `base`, for a reader: `dl.google.com`.
pub fn host(base: &str) -> &str {
    let rest = base.strip_prefix("https://").unwrap_or(base);
    rest.split('/').next().unwrap_or(rest)
}

/// The `country` of an ipinfo.io answer.
fn country(json: &str) -> Option<String> {
    JsonValue::parse(json)
        .ok()?
        .get("country")?
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::toolchain::download::tests::Local;

    #[test]
    fn a_machine_in_china_reads_the_mirror_first_and_others_googles() {
        let dir = std::env::temp_dir().join(format!("viso-android-mirror-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let local = Local::new(dir.clone());
        // No answer: Google's first.
        assert_eq!(bases(&local), [GOOGLE, TENCENT]);
        fs::write(dir.join("json"), r#"{"ip":"1.2.3.4","country":"CN"}"#).unwrap();
        assert_eq!(bases(&local), [TENCENT, GOOGLE]);
        fs::write(dir.join("json"), r#"{"ip":"1.2.3.4","country":"NZ"}"#).unwrap();
        assert_eq!(bases(&local), [GOOGLE, TENCENT]);
        assert_eq!(host(TENCENT), "mirrors.cloud.tencent.com");
        let _ = fs::remove_dir_all(&dir);
    }
}
