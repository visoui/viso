//! Delivery: what `viso package` makes of a build — the metadata it
//! carries, how it is signed, the files it ships as — decided before
//! anything is built, so `--dry-run` shows exactly what a package would be.
//!
//! - [`metadata`]: the app's id, names, version, icon, orientation and
//!   permissions from `Viso.toml`, checked for the platform.
//! - [`fragments`]: what the packages the app links declare for its
//!   platform — manifest entries, Info.plist keys, entitlements, service
//!   worker code — read and checked before anything is built.
//! - [`signing`]: the identity, keystore or certificate a package is signed
//!   with under `--signing auto|required|off`; a secret never leaves the
//!   keychain or the environment.
//! - [`package`]: the built executables wrapped as the platform ships
//!   them.
//! - [`symbols`]: the program's debug symbols, kept beside the package.

pub mod fragments;
pub mod icon;
pub mod metadata;
pub mod package;
pub mod signing;
pub mod symbols;
pub mod update;

use std::path::Path;

use viso_ende::JsonWriter;
use viso_package::android::Abi;
use viso_project::{HostOs, Icons, Spanned, Target};

pub use metadata::Metadata;
pub use signing::{Policy, Signer, Signing};

/// What a package is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
    Ios,
    Android,
    Web,
}

impl Platform {
    /// The platform `target` packages for on this machine, if any.
    pub fn of(target: Target) -> Option<Platform> {
        Some(match target {
            Target::Host => match HostOs::current()? {
                HostOs::MacOs => Platform::MacOs,
                HostOs::Windows => Platform::Windows,
                HostOs::Linux => Platform::Linux,
            },
            Target::Headless | Target::Device(_) => return None,
            Target::Ios => Platform::Ios,
            Target::Android => Platform::Android,
            Target::WebGpu | Target::WebDom | Target::WebHybrid => Platform::Web,
        })
    }

    /// Its name, as a sentence says it.
    pub fn name(self) -> &'static str {
        match self {
            Platform::MacOs => "macOS",
            Platform::Windows => "Windows",
            Platform::Linux => "Linux",
            Platform::Ios => "iOS",
            Platform::Android => "Android",
            Platform::Web => "the web",
        }
    }

    /// Whether its packages carry a bundle identifier.
    pub fn needs_id(self) -> bool {
        matches!(self, Platform::MacOs | Platform::Ios | Platform::Android)
    }

    /// Whether its packages carry an icon.
    pub fn shows_icon(self) -> bool {
        !matches!(self, Platform::Web)
    }

    /// The icon `icons` gives it: its own, else the one of every platform.
    pub fn icon(self, icons: &Icons) -> Option<&Spanned<String>> {
        let own = match self {
            Platform::MacOs => &icons.macos,
            Platform::Windows => &icons.windows,
            Platform::Linux => &icons.linux,
            Platform::Ios => &icons.ios,
            Platform::Android => &icons.android,
            // An installed web app's icon is every platform's.
            Platform::Web => &None,
        };
        own.as_ref().or(icons.source.as_ref())
    }
}

/// Where a package keeps the files its link hosts serve under
/// `/.well-known/`.
const WELL_KNOWN: &str = "well-known";

/// A package to make: what goes in, how it is signed, what comes out.
#[derive(Debug, Clone)]
pub struct Plan {
    pub target: Target,
    pub platform: Platform,
    pub metadata: Metadata,
    pub signing: Signing,
    /// The ABIs an Android package carries, the first built first.
    pub abis: Vec<Abi>,
    /// What it writes under `dist/<platform>/`: each artifact's kind and
    /// `/`-separated path.
    pub outputs: Vec<(&'static str, String)>,
    /// The key a desktop package's update entry is signed with, when the
    /// project has an update feed: see [`Plan::with_update`].
    pub update: Option<update::UpdateKey>,
    /// How it keeps the program's debug symbols: see
    /// [`Plan::with_symbols`].
    pub symbols: Option<symbols::Symbols>,
}

impl Plan {
    /// The package of `metadata` for `target`, signed as `signing` says.
    pub fn new(
        target: Target,
        platform: Platform,
        metadata: Metadata,
        signing: Signing,
        abis: Vec<Abi>,
    ) -> Plan {
        let stem = format!("{}-{}", metadata.file_name(), metadata.version);
        let arch = std::env::consts::ARCH;
        let outputs = match platform {
            Platform::MacOs => vec![
                ("app-bundle", format!("{}.app", metadata.bundle_name())),
                ("dmg", format!("{stem}-{arch}.dmg")),
            ],
            Platform::Windows => {
                let mut outputs = vec![("archive", format!("{stem}-{arch}.zip"))];
                // Its tiles are drawn from the icon.
                if metadata.icon.is_some() {
                    outputs.push(("msix", format!("{stem}-{arch}.msix")));
                }
                outputs
            }
            Platform::Linux => vec![("archive", format!("{stem}-{arch}.tar.gz"))],
            Platform::Ios => {
                let mut outputs = vec![("ipa", format!("{stem}.ipa"))];
                // A host vouches for the app by its team, which a profile
                // names when the project does not.
                let team = metadata.team_id.is_some()
                    || matches!(signing.signer, Signer::Provisioned { .. });
                if !metadata.links.hosts.is_empty() && team {
                    outputs.push((
                        "site-association",
                        format!("{WELL_KNOWN}/apple-app-site-association"),
                    ));
                }
                outputs
            }
            Platform::Android => {
                let mut outputs = vec![
                    ("apk", format!("{stem}.apk")),
                    ("aab", format!("{stem}.aab")),
                ];
                // A host vouches for the app by the certificate it is
                // signed with.
                let signed = matches!(
                    signing.signer,
                    Signer::Keystore { .. } | Signer::DebugKeystore
                );
                if !metadata.links.hosts.is_empty() && signed {
                    outputs.push(("asset-links", format!("{WELL_KNOWN}/assetlinks.json")));
                }
                outputs
            }
            Platform::Web => vec![
                ("site", "site".to_owned()),
                ("archive", format!("{stem}-{}.zip", target.as_str())),
            ],
        };
        Plan {
            target,
            platform,
            metadata,
            signing,
            abis,
            outputs,
            update: None,
            symbols: None,
        }
    }

    /// This, keeping the program's debug symbols beside the package as
    /// `symbols` says.
    pub fn with_symbols(mut self, symbols: symbols::Symbols) -> Plan {
        self.outputs.push(("symbols", symbols::DIR.to_owned()));
        self.symbols = Some(symbols);
        self
    }

    /// This, writing the package's signed update entry beside it with
    /// `key`, on a desktop platform. Elsewhere a store updates the app.
    pub fn with_update(mut self, key: update::UpdateKey) -> Plan {
        if update::updates(self.platform) {
            self.outputs.push(("update", update::FILE.to_owned()));
            self.update = Some(key);
        }
        self
    }

    /// The path of its output of `kind`, when it makes one.
    pub fn output(&self, kind: &str) -> Option<&str> {
        self.outputs
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, name)| name.as_str())
    }

    /// The steps that make it, as a reader follows them.
    pub fn steps(&self) -> Vec<String> {
        let mut steps = Vec::new();
        let compile = match self.platform {
            Platform::Android => format!(
                "compile for {}",
                self.abis
                    .iter()
                    .map(|abi| abi.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Platform::Ios => format!("compile for {}", viso_package::apple::DEVICE_TRIPLE),
            Platform::Windows if self.metadata.icon.is_some() => {
                "compile, linking in the icon and the version".to_owned()
            }
            Platform::Windows => "compile, linking in the version".to_owned(),
            _ => "compile".to_owned(),
        };
        if self.platform == Platform::Windows && self.metadata.icon.is_some() {
            steps.push("render the icon at 16 to 256 pixels".to_owned());
        }
        steps.push(compile);
        if let Some(symbols) = &self.symbols {
            steps.push(symbols.splitter.step());
        }
        let icon = self.metadata.icon.is_some();
        let signed = self.signing.signer != Signer::None;
        let sign = self.signing.signer.describe();
        let output = |kind: &str| {
            self.outputs
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, name)| name.clone())
                .unwrap_or_default()
        };
        match self.platform {
            Platform::MacOs => {
                if icon {
                    steps.push("render the icon at 16 to 1024 pixels".to_owned());
                }
                steps.push(format!("bundle {}", output("app-bundle")));
                let notarized = matches!(
                    self.signing.signer,
                    Signer::Apple {
                        notary: Some(_),
                        ..
                    }
                );
                if signed {
                    steps.push(format!("sign it {sign}"));
                }
                if notarized {
                    steps.push("notarize it and staple the ticket".to_owned());
                }
                steps.push(format!("make the disk image {}", output("dmg")));
                if matches!(self.signing.signer, Signer::Apple { .. }) {
                    steps.push(format!("sign the disk image {sign}"));
                }
                if notarized {
                    steps.push("notarize the disk image and staple the ticket".to_owned());
                }
            }
            Platform::Windows => {
                if signed {
                    steps.push(format!("sign the executable {sign}"));
                }
                steps.push(format!("archive {}", output("archive")));
                if icon {
                    steps.push(format!("pack the app package {}", output("msix")));
                    if signed {
                        steps.push(format!("sign the app package {sign}"));
                    }
                }
            }
            Platform::Linux => {
                if icon {
                    steps.push("render the icon at 512 pixels".to_owned());
                }
                steps.push("write the desktop entry".to_owned());
                steps.push(format!("archive {}", output("archive")));
            }
            Platform::Ios => {
                steps.push("bundle the app for devices".to_owned());
                if icon {
                    steps.push("compile the icon into the asset catalog".to_owned());
                }
                if signed {
                    steps.push(format!("sign it {sign}"));
                }
                steps.push(format!("archive {}", output("ipa")));
                if self.output("site-association").is_some() {
                    steps.push(format!(
                        "write {} for the hosts' `/.well-known/`",
                        output("site-association")
                    ));
                }
            }
            Platform::Android => {
                if icon {
                    steps.push("render the launcher icon at each density".to_owned());
                }
                steps.push(format!("pack and align {}", output("apk")));
                steps.push(format!("lay out the app bundle {}", output("aab")));
                if signed {
                    steps.push(format!("sign both {sign}"));
                }
                if self.output("asset-links").is_some() {
                    steps.push(format!(
                        "write {} for the hosts' `/.well-known/`",
                        output("asset-links")
                    ));
                }
            }
            Platform::Web => {
                steps.push("bundle the module, its glue and page into site/".to_owned());
                steps.push(format!("archive {}", output("archive")));
            }
        }
        if self.update.is_some() {
            steps.push(format!("sign the update entry {}", output("update")));
        }
        steps
    }

    /// The `--dry-run` result: the target, the metadata, the signing, the
    /// steps and where each output goes, relative to the project root.
    /// `name` is the target as `dist/` names it: the platform for this
    /// machine.
    pub fn write(&self, w: &mut JsonWriter, name: &str, profile: &str, dist: &str, root: &Path) {
        w.begin_object();
        w.name("target");
        w.string(name);
        w.name("profile");
        w.string(profile);
        w.name("metadata");
        self.metadata.write(w);
        w.name("signing");
        self.signing.write(w, root);
        w.name("steps");
        w.begin_array();
        for step in self.steps() {
            w.string(&step);
        }
        w.end_array();
        w.name("output");
        w.string(dist);
        w.name("artifacts");
        w.begin_array();
        for (kind, name) in &self.outputs {
            w.begin_object();
            w.name("kind");
            w.string(kind);
            w.name("path");
            w.string(&format!("{dist}/{name}"));
            w.end_object();
        }
        w.end_array();
        w.end_object();
    }

    /// The `--dry-run` result as text.
    pub fn text(&self, name: &str, profile: &str, dist: &str, root: &Path) -> String {
        let m = &self.metadata;
        let mut rows: Vec<(&str, String)> = Vec::new();
        if let Some(id) = &m.id {
            rows.push(("id", id.clone()));
        }
        rows.push(("name", m.display_name.clone()));
        rows.push(("version", format!("{} ({})", m.version, m.build)));
        if let Some(icon) = &m.icon {
            let path = icon.path.strip_prefix(root).unwrap_or(&icon.path);
            rows.push(("icon", path.display().to_string()));
        }
        if matches!(self.platform, Platform::Ios | Platform::Android) {
            rows.push(("orientation", m.orientation.as_str().to_owned()));
        }
        if !m.permissions.is_empty() {
            let names: Vec<&str> = m.permissions.iter().map(|(p, _)| p.as_str()).collect();
            rows.push(("permissions", names.join(", ")));
        }
        // Verified web links exist on the phones alone.
        let hosts = matches!(self.platform, Platform::Ios | Platform::Android);
        let links: Vec<String> = m
            .links
            .schemes
            .iter()
            .map(|s| format!("{s}://"))
            .chain(
                m.links
                    .hosts
                    .iter()
                    .filter(|_| hosts)
                    .map(|h| format!("https://{h}")),
            )
            .collect();
        if !links.is_empty() {
            rows.push(("links", links.join(", ")));
        }
        let documents: Vec<String> = m
            .links
            .documents
            .iter()
            .flat_map(|doc| &doc.extensions)
            .map(|ext| format!(".{ext}"))
            .collect();
        if !documents.is_empty() {
            rows.push(("documents", documents.join(", ")));
        }
        rows.push(("signing", self.signing.signer.summary()));
        let mut text = format!("Package {name} ({profile})\n");
        for (key, value) in rows {
            text.push_str(&format!("  {key:<12} {value}\n"));
        }
        for (i, step) in self.steps().iter().enumerate() {
            let key = if i == 0 { "steps" } else { "" };
            text.push_str(&format!("  {key:<12} {}. {step}\n", i + 1));
        }
        for (i, (_, name)) in self.outputs.iter().enumerate() {
            let key = if i == 0 { "output" } else { "" };
            text.push_str(&format!("  {key:<12} {dist}/{name}\n"));
        }
        text
    }
}
