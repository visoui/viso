//! The Maven libraries an app's packages declare for Android, resolved as
//! Gradle resolves them: every module the declared ones need, each at the
//! highest version anything in the graph asks for.
//!
//! A module's POM gives what it depends on: its `compile` and `runtime`
//! dependencies, not optional ones, less what a path to it excludes. A POM
//! inherits from its parent (properties, managed versions, dependencies),
//! takes managed versions from the BOMs it imports, and `${…}` reads its
//! properties. A POM Gradle published (it says so in a comment) also turns
//! its managed versions into constraints: they raise a module the graph
//! holds, as Gradle's module metadata would. The Kotlin standard library's
//! `-jdk7` and `-jdk8` parts follow the library's version, as the Kotlin
//! Gradle plugin aligns them: an older one holds classes the newer library
//! holds as well.
//!
//! Where the POMs come from is the caller's: a [`Repository`].

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::rc::Rc;

use crate::xml::{self, Element};

/// A module at a version: `group:artifact:version`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Coordinate {
    pub group: String,
    pub artifact: String,
    pub version: String,
}

impl Coordinate {
    /// `text` as `group:artifact:version`.
    pub fn parse(text: &str) -> Result<Coordinate, String> {
        let parts: Vec<&str> = text.trim().split(':').collect();
        let valid = |part: &str| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-+[](),".contains(c))
        };
        match parts[..] {
            [group, artifact, version] if [group, artifact, version].into_iter().all(valid) => {
                Ok(Coordinate {
                    group: group.to_owned(),
                    artifact: artifact.to_owned(),
                    version: version.to_owned(),
                })
            }
            _ => Err(format!(
                "`{}` is not a Maven coordinate `group:artifact:version`",
                text.trim()
            )),
        }
    }

    /// The path of its file with `extension` (and `classifier`) in a
    /// repository: `com/example/lib/1.0/lib-1.0.aar`.
    pub fn path(&self, classifier: Option<&str>, extension: &str) -> String {
        let classifier = classifier.map(|c| format!("-{c}")).unwrap_or_default();
        format!(
            "{}/{}/{}/{}-{}{classifier}.{extension}",
            self.group.replace('.', "/"),
            self.artifact,
            self.version,
            self.artifact,
            self.version
        )
    }

    /// The path of the module's version list in a repository.
    pub fn metadata_path(group: &str, artifact: &str) -> String {
        format!("{}/{artifact}/maven-metadata.xml", group.replace('.', "/"))
    }
}

impl fmt::Display for Coordinate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.group, self.artifact, self.version)
    }
}

/// Where POMs come from.
pub trait Repository {
    /// The POM of `coordinate`.
    fn pom(&mut self, coordinate: &Coordinate) -> Result<String, String>;
    /// The `maven-metadata.xml` of `group:artifact`, which lists its
    /// versions: for a version range.
    fn metadata(&mut self, group: &str, artifact: &str) -> Result<String, String>;
}

/// What a module's file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packaging {
    /// An Android library.
    Aar,
    /// A Java library.
    Jar,
    /// No file: a POM of dependencies alone, or a Kotlin multiplatform
    /// module whose JVM part is a module of its own.
    Pom,
}

impl Packaging {
    /// The extension of its file, if it has one.
    pub fn extension(self) -> Option<&'static str> {
        match self {
            Packaging::Aar => Some("aar"),
            Packaging::Jar => Some("jar"),
            Packaging::Pom => None,
        }
    }
}

/// The modules a declaration `text` names: a `group:artifact:version` a
/// line, `#` starting a comment.
pub fn declared(text: &str) -> Result<Vec<Coordinate>, String> {
    let mut modules = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let module =
            Coordinate::parse(line).map_err(|why| format!("line {}: {why}", number + 1))?;
        if !modules.contains(&module) {
            modules.push(module);
        }
    }
    Ok(modules)
}

/// The groups a repository's index lists: Google's `master-index.xml`, an
/// element for each.
pub fn index_groups(text: &str) -> Result<HashSet<String>, String> {
    let root = xml::parse(text).map_err(|e| format!("the index: {}", e.message))?;
    Ok(root.elements().map(|group| group.name.clone()).collect())
}

/// The modules of a group Google's repository holds, each with its
/// versions: the group's `group-index.xml`, an element for each module.
pub fn group_index(text: &str) -> Result<HashMap<String, HashSet<String>>, String> {
    let root = xml::parse(text).map_err(|e| format!("the group's index: {}", e.message))?;
    Ok(root
        .elements()
        .map(|module| {
            let versions = module
                .attr("versions")
                .unwrap_or_default()
                .split(',')
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .collect();
            (module.name.clone(), versions)
        })
        .collect())
}

/// A module the app takes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub coordinate: Coordinate,
    pub classifier: Option<String>,
    pub packaging: Packaging,
}

/// The order of two Maven versions: numbers by value, `1.0` as `1.0.0`, a
/// pre-release (`alpha`, `beta`, `milestone`, `rc`, `snapshot`) before its
/// release, `sp` after it, another qualifier after that, by its text.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    #[derive(Debug, PartialEq, Eq)]
    enum Token {
        Number(u64),
        Qualifier(String),
    }
    fn tokens(version: &str) -> Vec<Token> {
        let mut out = Vec::new();
        let mut current = String::new();
        let mut digits = None;
        let push = |current: &mut String, out: &mut Vec<Token>| {
            if current.is_empty() {
                return;
            }
            out.push(match current.parse() {
                Ok(n) => Token::Number(n),
                Err(_) => Token::Qualifier(current.to_ascii_lowercase()),
            });
            current.clear();
        };
        for c in version.chars() {
            if c == '.' || c == '-' || c == '_' {
                push(&mut current, &mut out);
                digits = None;
                continue;
            }
            let digit = c.is_ascii_digit();
            if digits.is_some_and(|d| d != digit) {
                push(&mut current, &mut out);
            }
            digits = Some(digit);
            current.push(c);
        }
        push(&mut current, &mut out);
        // `1.0.0` and `1` are one version.
        while matches!(out.last(), Some(Token::Number(0))) {
            out.pop();
        }
        out
    }
    fn rank(qualifier: &str) -> (u8, &str) {
        match qualifier {
            "alpha" | "a" => (0, ""),
            "beta" | "b" => (1, ""),
            "milestone" | "m" => (2, ""),
            "rc" | "cr" => (3, ""),
            "snapshot" => (4, ""),
            "" | "ga" | "final" | "release" => (5, ""),
            "sp" => (6, ""),
            other => (7, other),
        }
    }
    let (a, b) = (tokens(a), tokens(b));
    for i in 0..a.len().max(b.len()) {
        let order = match (a.get(i), b.get(i)) {
            (Some(Token::Number(x)), Some(Token::Number(y))) => x.cmp(y),
            (Some(Token::Qualifier(x)), Some(Token::Qualifier(y))) => rank(x).cmp(&rank(y)),
            (Some(Token::Number(_)), Some(Token::Qualifier(_))) => Ordering::Greater,
            (Some(Token::Qualifier(_)), Some(Token::Number(_))) => Ordering::Less,
            (Some(Token::Number(x)), None) => x.cmp(&0),
            (None, Some(Token::Number(y))) => 0.cmp(y),
            (Some(Token::Qualifier(x)), None) => rank(x).cmp(&rank("")),
            (None, Some(Token::Qualifier(y))) => rank("").cmp(&rank(y)),
            (None, None) => Ordering::Equal,
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

/// A dependency as a POM writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Dependency {
    group: String,
    artifact: String,
    version: Option<String>,
    scope: String,
    optional: bool,
    kind: String,
    classifier: Option<String>,
    exclusions: Exclusions,
}

/// A POM as written, before its parent and properties are applied.
#[derive(Debug, Clone, Default)]
struct Written {
    group: Option<String>,
    artifact: String,
    version: Option<String>,
    packaging: Option<String>,
    parent: Option<Coordinate>,
    properties: Vec<(String, String)>,
    management: Vec<Dependency>,
    dependencies: Vec<Dependency>,
    gradle: bool,
}

fn child_text(element: &Element, name: &str) -> Option<String> {
    element
        .elements()
        .find(|e| e.name == name)
        .map(|e| e.text().trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn dependencies(element: Option<&Element>) -> Vec<Dependency> {
    let Some(element) = element else {
        return Vec::new();
    };
    element
        .elements()
        .filter(|e| e.name == "dependency")
        .map(|d| Dependency {
            group: child_text(d, "groupId").unwrap_or_default(),
            artifact: child_text(d, "artifactId").unwrap_or_default(),
            version: child_text(d, "version"),
            scope: child_text(d, "scope").unwrap_or_default(),
            optional: child_text(d, "optional").as_deref() == Some("true"),
            kind: child_text(d, "type").unwrap_or_else(|| "jar".to_owned()),
            classifier: child_text(d, "classifier"),
            exclusions: d
                .elements()
                .find(|e| e.name == "exclusions")
                .map(|list| {
                    list.elements()
                        .filter(|e| e.name == "exclusion")
                        .map(|e| {
                            (
                                child_text(e, "groupId").unwrap_or_else(|| "*".to_owned()),
                                child_text(e, "artifactId").unwrap_or_else(|| "*".to_owned()),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

/// The POM `text` as written.
fn read(text: &str) -> Result<Written, String> {
    let root = xml::parse(text).map_err(|e| format!("it does not read as XML: {}", e.message))?;
    if root.name != "project" {
        return Err(format!("its root is `<{}>`, not `<project>`", root.name));
    }
    let find = |name: &str| root.elements().find(|e| e.name == name);
    let parent = find("parent").and_then(|p| {
        Some(Coordinate {
            group: child_text(p, "groupId")?,
            artifact: child_text(p, "artifactId")?,
            version: child_text(p, "version")?,
        })
    });
    let properties = find("properties")
        .map(|p| {
            p.elements()
                .map(|e| (e.name.clone(), e.text().trim().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    let management = dependencies(
        find("dependencyManagement").and_then(|m| m.elements().find(|e| e.name == "dependencies")),
    );
    Ok(Written {
        group: child_text(&root, "groupId"),
        artifact: child_text(&root, "artifactId").ok_or("it names no `<artifactId>`")?,
        version: child_text(&root, "version"),
        packaging: child_text(&root, "packaging"),
        parent,
        properties,
        management,
        dependencies: dependencies(find("dependencies")),
        gradle: text.contains("published-with-gradle-metadata"),
    })
}

/// A POM with its parents and imports applied.
#[derive(Debug)]
struct Effective {
    packaging: String,
    /// Each managed `group:artifact` and its version.
    management: Vec<Dependency>,
    dependencies: Vec<Dependency>,
    /// What it constrains in the graph: a POM Gradle published.
    constraints: Vec<(String, String, String)>,
}

/// `text` with each `${name}` replaced by its property, as many times
/// over as a property names another.
fn interpolate(text: &str, properties: &HashMap<String, String>) -> String {
    let mut text = text.to_owned();
    for _ in 0..8 {
        let Some(start) = text.find("${") else {
            break;
        };
        let Some(len) = text[start..].find('}') else {
            break;
        };
        let name = &text[start + 2..start + len];
        let Some(value) = properties.get(name) else {
            break;
        };
        text.replace_range(start..start + len + 1, &value.clone());
    }
    text
}

/// What resolves POMs, each once.
struct Poms<'a> {
    repository: &'a mut dyn Repository,
    effective: HashMap<Coordinate, Rc<Effective>>,
    /// Each POM's properties, for its children.
    properties: HashMap<Coordinate, HashMap<String, String>>,
}

impl Poms<'_> {
    fn effective(&mut self, coordinate: &Coordinate) -> Result<Rc<Effective>, String> {
        self.effective_at(coordinate, 0)
    }

    fn effective_at(
        &mut self,
        coordinate: &Coordinate,
        depth: usize,
    ) -> Result<Rc<Effective>, String> {
        if let Some(effective) = self.effective.get(coordinate) {
            return Ok(effective.clone());
        }
        if depth > 16 {
            return Err(format!("`{coordinate}`'s parents do not end"));
        }
        let text = self.repository.pom(coordinate)?;
        let written = read(&text).map_err(|why| format!("the POM of `{coordinate}`: {why}"))?;
        let parent = match &written.parent {
            Some(parent) => Some(self.effective_at(parent, depth + 1)?),
            None => None,
        };
        let mut properties: HashMap<String, String> = HashMap::new();
        if let Some(parent_coordinate) = &written.parent {
            // A parent's properties, as `effective` kept them.
            if let Some(kept) = self.properties.get(parent_coordinate) {
                properties.extend(kept.clone());
            }
            properties.insert(
                "project.parent.version".into(),
                parent_coordinate.version.clone(),
            );
            properties.insert("parent.version".into(), parent_coordinate.version.clone());
            properties.insert(
                "project.parent.groupId".into(),
                parent_coordinate.group.clone(),
            );
        }
        properties.extend(written.properties.iter().cloned());
        let group = written
            .group
            .clone()
            .or_else(|| written.parent.as_ref().map(|p| p.group.clone()))
            .unwrap_or_else(|| coordinate.group.clone());
        let version = written
            .version
            .clone()
            .or_else(|| written.parent.as_ref().map(|p| p.version.clone()))
            .unwrap_or_else(|| coordinate.version.clone());
        for (prefix, value) in [
            ("groupId", &group),
            ("artifactId", &written.artifact),
            ("version", &version),
        ] {
            for key in [
                format!("project.{prefix}"),
                format!("pom.{prefix}"),
                prefix.to_owned(),
            ] {
                properties.insert(key, value.clone());
            }
        }
        let resolve = |d: &Dependency| Dependency {
            group: interpolate(&d.group, &properties),
            artifact: interpolate(&d.artifact, &properties),
            version: d.version.as_ref().map(|v| interpolate(v, &properties)),
            scope: interpolate(&d.scope, &properties),
            optional: d.optional,
            kind: interpolate(&d.kind, &properties),
            classifier: d.classifier.as_ref().map(|c| interpolate(c, &properties)),
            exclusions: d.exclusions.clone(),
        };
        // Its own managed versions first, then its imports', then its
        // parent's.
        let mut management = Vec::new();
        let mut imported = Vec::new();
        for entry in written.management.iter().map(resolve) {
            if entry.scope == "import" && entry.kind == "pom" {
                let Some(version) = &entry.version else {
                    continue;
                };
                let bom = Coordinate {
                    group: entry.group.clone(),
                    artifact: entry.artifact.clone(),
                    version: version.clone(),
                };
                imported.extend(
                    self.effective_at(&bom, depth + 1)?
                        .management
                        .iter()
                        .cloned(),
                );
            } else {
                management.push(entry);
            }
        }
        let constraints = if written.gradle {
            management
                .iter()
                .chain(&imported)
                .filter_map(|d| Some((d.group.clone(), d.artifact.clone(), d.version.clone()?)))
                .collect()
        } else {
            Vec::new()
        };
        management.extend(imported);
        if let Some(parent) = &parent {
            management.extend(parent.management.iter().cloned());
        }
        let managed = |d: &Dependency| {
            management
                .iter()
                .find(|m| m.group == d.group && m.artifact == d.artifact)
                .and_then(|m| m.version.clone())
        };
        let mut dependencies: Vec<Dependency> = Vec::new();
        let own: Vec<Dependency> = written.dependencies.iter().map(resolve).collect();
        let inherited = parent.iter().flat_map(|p| p.dependencies.iter().cloned());
        for dependency in inherited.chain(own) {
            let mut dependency = dependency;
            if dependency.version.is_none() {
                dependency.version = managed(&dependency);
            }
            dependencies
                .retain(|d| !(d.group == dependency.group && d.artifact == dependency.artifact));
            dependencies.push(dependency);
        }
        let effective = Rc::new(Effective {
            packaging: written
                .packaging
                .clone()
                .unwrap_or_else(|| "jar".to_owned()),
            management,
            dependencies,
            constraints,
        });
        self.properties.insert(coordinate.clone(), properties);
        self.effective.insert(coordinate.clone(), effective.clone());
        Ok(effective)
    }
}

/// A module: `group` and `artifact`.
type Module = (String, String);

/// The modules a path to a module excludes, each `(group, artifact)`, `*`
/// for any.
type Exclusions = Vec<(String, String)>;

/// The highest version a range `[low,high)` (or `[exact]`) allows of those
/// `metadata` lists; a plain version is itself.
fn pick(module: &Module, version: &str, repository: &mut dyn Repository) -> Result<String, String> {
    let ranged = version.starts_with('[') || version.starts_with('(');
    if !ranged {
        return Ok(version.to_owned());
    }
    let inner = &version[1..version.len().saturating_sub(1)];
    if !inner.contains(',') && version.starts_with('[') && version.ends_with(']') {
        return Ok(inner.trim().to_owned());
    }
    let (low, high) = inner.split_once(',').unwrap_or((inner, ""));
    let (low, high) = (low.trim(), high.trim());
    let (low_in, high_in) = (version.starts_with('['), version.ends_with(']'));
    let text = repository.metadata(&module.0, &module.1)?;
    let root = xml::parse(&text)
        .map_err(|e| format!("the versions of `{}:{}`: {}", module.0, module.1, e.message))?;
    let listed: Vec<String> = root
        .elements()
        .filter(|e| e.name == "versioning")
        .flat_map(|v| {
            v.elements()
                .filter(|e| e.name == "versions")
                .collect::<Vec<_>>()
        })
        .flat_map(|v| {
            v.elements()
                .map(|e| e.text().trim().to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    let allowed = |v: &str| {
        let above = low.is_empty()
            || match compare_versions(v, low) {
                Ordering::Greater => true,
                Ordering::Equal => low_in,
                Ordering::Less => false,
            };
        let below = high.is_empty()
            || match compare_versions(v, high) {
                Ordering::Less => true,
                Ordering::Equal => high_in,
                Ordering::Greater => false,
            };
        above && below
    };
    listed
        .into_iter()
        .filter(|v| allowed(v))
        .max_by(|a, b| compare_versions(a, b))
        .ok_or_else(|| {
            format!(
                "no version of `{}:{}` is in `{version}`",
                module.0, module.1
            )
        })
}

/// Whether `exclusions` leave out `module`.
fn excluded(exclusions: &[(String, String)], module: &Module) -> bool {
    exclusions.iter().any(|(group, artifact)| {
        (group == "*" || *group == module.0) && (artifact == "*" || *artifact == module.1)
    })
}

/// The Kotlin standard library's parts that follow its version.
const KOTLIN_PARTS: [&str; 2] = ["kotlin-stdlib-jdk7", "kotlin-stdlib-jdk8"];

/// Every module `roots` need, in the order a walk from them first reaches
/// each, each at the highest version anything asks for; the POMs from
/// `repository`.
pub fn resolve(
    roots: &[Coordinate],
    repository: &mut dyn Repository,
) -> Result<Vec<Resolved>, String> {
    let mut poms = Poms {
        repository,
        effective: HashMap::new(),
        properties: HashMap::new(),
    };
    let mut selected: BTreeMap<Module, String> = BTreeMap::new();
    for _ in 0..64 {
        let mut asked: BTreeMap<Module, Vec<String>> = BTreeMap::new();
        let mut constrained: BTreeMap<Module, Vec<String>> = BTreeMap::new();
        let mut order: Vec<Module> = Vec::new();
        // What each module is reached as: a classifier, an Android type.
        let mut reached: HashMap<Module, (Option<String>, String)> = HashMap::new();
        let mut seen: HashSet<(Module, Exclusions)> = HashSet::new();
        let mut queue: VecDeque<(Module, String, Exclusions)> = roots
            .iter()
            .map(|r| {
                (
                    (r.group.clone(), r.artifact.clone()),
                    r.version.clone(),
                    Vec::new(),
                )
            })
            .collect();
        while let Some((module, version, exclusions)) = queue.pop_front() {
            let version = pick(&module, &version, poms.repository)?;
            asked
                .entry(module.clone())
                .or_default()
                .push(version.clone());
            if !order.contains(&module) {
                order.push(module.clone());
            }
            let mut key_exclusions = exclusions.clone();
            key_exclusions.sort();
            if !seen.insert((module.clone(), key_exclusions)) {
                continue;
            }
            // The highest yet known, so that a version the graph passes
            // over is seldom read.
            let mut known: Vec<&String> = vec![&version];
            known.extend(selected.get(&module));
            known.extend(constrained.get(&module).into_iter().flatten());
            let stdlib = (
                "org.jetbrains.kotlin".to_owned(),
                "kotlin-stdlib".to_owned(),
            );
            if module.0 == stdlib.0 && KOTLIN_PARTS.contains(&module.1.as_str()) {
                known.extend(asked.get(&stdlib).into_iter().flatten());
            }
            let at = known
                .into_iter()
                .max_by(|a, b| compare_versions(a, b))
                .cloned()
                .unwrap_or_default();
            let coordinate = Coordinate {
                group: module.0.clone(),
                artifact: module.1.clone(),
                version: at,
            };
            let effective = poms.effective(&coordinate)?;
            for (group, artifact, version) in &effective.constraints {
                constrained
                    .entry((group.clone(), artifact.clone()))
                    .or_default()
                    .push(version.clone());
            }
            for dependency in &effective.dependencies {
                let runtime = matches!(dependency.scope.as_str(), "" | "compile" | "runtime");
                let child = (dependency.group.clone(), dependency.artifact.clone());
                if !runtime || dependency.optional || excluded(&exclusions, &child) {
                    continue;
                }
                let version = dependency.version.clone().ok_or_else(|| {
                    format!(
                        "`{coordinate}` depends on `{}:{}` at no version",
                        child.0, child.1
                    )
                })?;
                let entry = reached
                    .entry(child.clone())
                    .or_insert((None, String::new()));
                if entry.0.is_none() {
                    entry.0 = dependency.classifier.clone();
                }
                if dependency.kind == "aar" {
                    entry.1 = "aar".to_owned();
                }
                let mut exclusions = exclusions.clone();
                exclusions.extend(dependency.exclusions.iter().cloned());
                queue.push_back((child, version, exclusions));
            }
        }
        let mut next: BTreeMap<Module, String> = asked
            .iter()
            .map(|(module, versions)| {
                let constraints = constrained.get(module).into_iter().flatten();
                let highest = versions
                    .iter()
                    .chain(constraints)
                    .max_by(|a, b| compare_versions(a, b))
                    .cloned()
                    .unwrap_or_default();
                (module.clone(), highest)
            })
            .collect();
        let stdlib = (
            "org.jetbrains.kotlin".to_owned(),
            "kotlin-stdlib".to_owned(),
        );
        if let Some(library) = next.get(&stdlib).cloned() {
            for part in KOTLIN_PARTS {
                let module = (stdlib.0.clone(), part.to_owned());
                if let Some(version) = next.get_mut(&module)
                    && compare_versions(version, &library) == Ordering::Less
                {
                    *version = library.clone();
                }
            }
        }
        if next == selected {
            let mut resolved = Vec::with_capacity(order.len());
            for module in order {
                let version = selected[&module].clone();
                let coordinate = Coordinate {
                    group: module.0.clone(),
                    artifact: module.1.clone(),
                    version,
                };
                let effective = poms.effective(&coordinate)?;
                let (classifier, kind) = reached.remove(&module).unwrap_or_default();
                let packaging = packaging(&coordinate, &effective, &kind);
                resolved.push(Resolved {
                    coordinate,
                    classifier,
                    packaging,
                });
            }
            return Ok(resolved);
        }
        selected = next;
    }
    Err("the versions the dependencies ask for do not settle".to_owned())
}

/// What `coordinate`'s file is, its POM `effective` and a dependency on it
/// of `kind`.
fn packaging(coordinate: &Coordinate, effective: &Effective, kind: &str) -> Packaging {
    // A Kotlin multiplatform module's own file holds its common metadata;
    // its JVM or Android part, a module of its own, holds the classes.
    let platform_part = effective.dependencies.iter().any(|d| {
        d.group == coordinate.group
            && d.version.as_deref() == Some(coordinate.version.as_str())
            && [
                format!("{}-jvm", coordinate.artifact),
                format!("{}-android", coordinate.artifact),
            ]
            .contains(&d.artifact)
    });
    if platform_part {
        return Packaging::Pom;
    }
    match effective.packaging.as_str() {
        "aar" => Packaging::Aar,
        "pom" => Packaging::Pom,
        _ if kind == "aar" => Packaging::Aar,
        _ => Packaging::Jar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// POMs and version lists from memory.
    #[derive(Default)]
    struct Memory {
        poms: HashMap<String, String>,
        metadata: HashMap<String, String>,
        asked: usize,
    }

    impl Memory {
        fn pom(mut self, coordinate: &str, body: &str) -> Self {
            let c = Coordinate::parse(coordinate).unwrap();
            self.poms.insert(
                coordinate.to_owned(),
                format!(
                    "<?xml version=\"1.0\"?>\n<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n\
                     <groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version>{body}</project>",
                    c.group, c.artifact, c.version
                ),
            );
            self
        }
    }

    impl Repository for Memory {
        fn pom(&mut self, coordinate: &Coordinate) -> Result<String, String> {
            self.asked += 1;
            self.poms
                .get(&coordinate.to_string())
                .cloned()
                .ok_or_else(|| format!("no POM of `{coordinate}`"))
        }

        fn metadata(&mut self, group: &str, artifact: &str) -> Result<String, String> {
            self.metadata
                .get(&format!("{group}:{artifact}"))
                .cloned()
                .ok_or_else(|| format!("no versions of `{group}:{artifact}`"))
        }
    }

    fn dep(coordinate: &str, extra: &str) -> String {
        let c = Coordinate::parse(coordinate).unwrap();
        format!(
            "<dependency><groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version>{extra}</dependency>",
            c.group, c.artifact, c.version
        )
    }

    fn names(resolved: &[Resolved]) -> Vec<String> {
        resolved.iter().map(|r| r.coordinate.to_string()).collect()
    }

    #[test]
    fn versions_order_as_maven_orders_them() {
        let less = [
            ("1.0-alpha", "1.0-beta"),
            ("1.0-rc1", "1.0"),
            ("1.0", "1.0.1"),
            ("1.9", "1.10"),
            ("1.0", "1.0-sp1"),
            ("2.6.2", "2.10.0"),
            ("1.0-SNAPSHOT", "1.0"),
        ];
        for (a, b) in less {
            assert_eq!(compare_versions(a, b), Ordering::Less, "{a} < {b}");
            assert_eq!(compare_versions(b, a), Ordering::Greater, "{b} > {a}");
        }
        assert_eq!(compare_versions("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0-GA", "1"), Ordering::Equal);
    }

    #[test]
    fn a_coordinate_names_its_files() {
        let c = Coordinate::parse("com.android.billingclient:billing:9.1.0").unwrap();
        assert_eq!(
            c.path(None, "aar"),
            "com/android/billingclient/billing/9.1.0/billing-9.1.0.aar"
        );
        assert!(Coordinate::parse("billing:9.1.0").is_err());
        assert!(Coordinate::parse("a:b c:1").is_err());
    }

    #[test]
    fn the_highest_version_asked_for_wins_and_drops_what_only_the_lower_needed() {
        let mut repository = Memory::default()
            .pom(
                "app:a:1",
                &format!(
                    "<packaging>aar</packaging><dependencies>{}{}</dependencies>",
                    dep("lib:core:1.0", "<type>aar</type>"),
                    dep("lib:extra:1.0", "")
                ),
            )
            .pom(
                "lib:extra:1.0",
                &format!("<dependencies>{}</dependencies>", dep("lib:core:2.0", "")),
            )
            .pom(
                "lib:core:1.0",
                &format!("<dependencies>{}</dependencies>", dep("old:only:1", "")),
            )
            .pom(
                "lib:core:2.0",
                &format!(
                    "<packaging>aar</packaging><dependencies>{}{}{}</dependencies>",
                    dep("new:only:1", ""),
                    dep("test:only:1", "<scope>test</scope>"),
                    dep("opt:only:1", "<optional>true</optional>")
                ),
            )
            .pom("old:only:1", "")
            .pom("new:only:1", "");
        let resolved = resolve(&[Coordinate::parse("app:a:1").unwrap()], &mut repository).unwrap();
        assert_eq!(
            names(&resolved),
            ["app:a:1", "lib:core:2.0", "lib:extra:1.0", "new:only:1"]
        );
        assert_eq!(resolved[0].packaging, Packaging::Aar);
        assert_eq!(resolved[1].packaging, Packaging::Aar);
        assert_eq!(resolved[2].packaging, Packaging::Jar);
    }

    #[test]
    fn a_parent_s_properties_and_managed_versions_reach_its_child() {
        let mut repository = Memory::default()
            .pom(
                "org:parent:3",
                &format!(
                    "<packaging>pom</packaging><properties><lib.version>4.2</lib.version></properties>\
                     <dependencyManagement><dependencies>{}</dependencies></dependencyManagement>",
                    dep("org:managed:7", "")
                ),
            )
            .pom(
                "org:child:3",
                "<parent><groupId>org</groupId><artifactId>parent</artifactId><version>3</version></parent>\
                 <dependencies>\
                 <dependency><groupId>org</groupId><artifactId>lib</artifactId><version>${lib.version}</version></dependency>\
                 <dependency><groupId>org</groupId><artifactId>managed</artifactId></dependency>\
                 <dependency><groupId>${project.groupId}</groupId><artifactId>sibling</artifactId><version>${project.version}</version></dependency>\
                 </dependencies>",
            )
            .pom("org:lib:4.2", "")
            .pom("org:managed:7", "")
            .pom("org:sibling:3", "");
        let resolved = resolve(
            &[Coordinate::parse("org:child:3").unwrap()],
            &mut repository,
        )
        .unwrap();
        assert_eq!(
            names(&resolved),
            [
                "org:child:3",
                "org:lib:4.2",
                "org:managed:7",
                "org:sibling:3"
            ]
        );
    }

    #[test]
    fn exclusions_ranges_and_constraints_shape_the_graph() {
        let gradle = "<!-- do_not_remove: published-with-gradle-metadata -->";
        let mut repository = Memory::default()
            .pom(
                "app:a:1",
                &format!(
                    "<dependencies>{}{}</dependencies>",
                    dep(
                        "lib:b:1",
                        "<exclusions><exclusion><groupId>noise</groupId><artifactId>*</artifactId></exclusion></exclusions>"
                    ),
                    dep("lib:ranged:[1.0,2.0)", "")
                ),
            )
            .pom(
                "lib:b:1",
                &format!(
                    "{gradle}<dependencyManagement><dependencies>{}{}</dependencies></dependencyManagement>\
                     <dependencies>{}{}</dependencies>",
                    dep("lib:c:5", ""),
                    dep("lib:absent:9", ""),
                    dep("noise:x:1", ""),
                    dep("lib:c:1", "")
                ),
            )
            .pom("lib:c:5", "")
            .pom("lib:ranged:1.5", "");
        repository.metadata.insert(
            "lib:ranged".into(),
            "<metadata><versioning><versions><version>0.9</version><version>1.5</version>\
             <version>2.0</version></versions></versioning></metadata>"
                .into(),
        );
        let resolved = resolve(&[Coordinate::parse("app:a:1").unwrap()], &mut repository).unwrap();
        // A constraint raises what the graph holds and adds nothing to it.
        assert_eq!(
            names(&resolved),
            ["app:a:1", "lib:b:1", "lib:ranged:1.5", "lib:c:5"]
        );
    }

    #[test]
    fn the_kotlin_library_s_parts_follow_its_version_and_a_multiplatform_root_has_no_file() {
        let kotlin = |part: &str, version: &str| format!("org.jetbrains.kotlin:{part}:{version}");
        let mut repository = Memory::default()
            .pom(
                "app:a:1",
                &format!(
                    "<dependencies>{}{}{}</dependencies>",
                    dep(&kotlin("kotlin-stdlib", "1.8.22"), ""),
                    dep(&kotlin("kotlin-stdlib-jdk8", "1.6.21"), ""),
                    dep("androidx.collection:collection:1.4.2", "")
                ),
            )
            .pom(&kotlin("kotlin-stdlib", "1.8.22"), "")
            .pom(&kotlin("kotlin-stdlib-jdk8", "1.8.22"), "")
            .pom(
                "androidx.collection:collection:1.4.2",
                &format!(
                    "<dependencies>{}</dependencies>",
                    dep("androidx.collection:collection-jvm:1.4.2", "")
                ),
            )
            .pom("androidx.collection:collection-jvm:1.4.2", "");
        let resolved = resolve(&[Coordinate::parse("app:a:1").unwrap()], &mut repository).unwrap();
        assert_eq!(
            names(&resolved),
            [
                "app:a:1",
                "org.jetbrains.kotlin:kotlin-stdlib:1.8.22",
                "org.jetbrains.kotlin:kotlin-stdlib-jdk8:1.8.22",
                "androidx.collection:collection:1.4.2",
                "androidx.collection:collection-jvm:1.4.2",
            ]
        );
        assert_eq!(resolved[3].packaging, Packaging::Pom);
        assert_eq!(resolved[4].packaging, Packaging::Jar);
    }

    #[test]
    fn a_bom_s_versions_fill_in_what_its_importer_leaves_out() {
        let mut repository = Memory::default()
            .pom(
                "app:a:1",
                "<dependencyManagement><dependencies>\
                 <dependency><groupId>org</groupId><artifactId>bom</artifactId><version>2</version><type>pom</type><scope>import</scope></dependency>\
                 </dependencies></dependencyManagement>\
                 <dependencies><dependency><groupId>org</groupId><artifactId>lib</artifactId></dependency></dependencies>",
            )
            .pom(
                "org:bom:2",
                &format!(
                    "<packaging>pom</packaging><dependencyManagement><dependencies>{}</dependencies></dependencyManagement>",
                    dep("org:lib:2.5", "")
                ),
            )
            .pom("org:lib:2.5", "");
        let resolved = resolve(&[Coordinate::parse("app:a:1").unwrap()], &mut repository).unwrap();
        assert_eq!(names(&resolved), ["app:a:1", "org:lib:2.5"]);
        let missing = resolve(
            &[Coordinate::parse("none:here:1").unwrap()],
            &mut Memory::default(),
        );
        assert_eq!(missing, Err("no POM of `none:here:1`".to_owned()));
    }
}
