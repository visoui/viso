//! Commands — what an application can do, by name, and the shortcuts that
//! do it: a [`Commands`] registry, the keys that run them ([`command_keys`]),
//! a [`command_palette`] that finds them by typing, and rebinding with
//! conflicts found.
//!
//! A [`Command`] has an id (`"edit.copy"`), a title, a category, the
//! shortcuts it comes with, whether it is enabled, and what it runs. The
//! registry keeps each command's default shortcuts and the ones the user
//! gave it in their place ([`Commands::rebind`], [`Commands::reset`]); only
//! the user's are saved ([`Commands::save`] / [`Commands::load`], one line a
//! command, `Mod` for the platform's accelerator so a file moves between
//! systems).
//!
//! A shortcut held by two commands, or one the system keeps for itself
//! ([`Commands::reserve`]; [`platform_reserved`] lists the usual ones), is a
//! [`Conflict`]: [`Commands::conflicts`] lists them all and a rebind returns
//! those it is party to. A key held by two runs the one the user bound over
//! one bound by default, else the first registered that is enabled.
//!
//! [`command_keys`] puts the registry on the window: a key no focused node
//! takes runs the command bound to it ([`viso_ui::ShortcutScope::Window`]).
//! The palette lists the enabled commands, the ones run lately first, and
//! narrows them as the user types by a fuzzy match on the category and
//! title — letters in order, runs of them and word starts scoring higher —
//! its matched letters lit; Up and Down move the highlight, Enter or a click
//! runs it, Escape or a press outside closes the palette and the focus goes
//! back. The palette is a dialog layer over the window wherever it is built.
//!
//! ```
//! use viso_widgets::{Commands, Shortcut, command};
//! use viso_ui::Key;
//!
//! let commands = Commands::new();
//! commands.add(command("file.save", "Save").category("File").shortcut(Shortcut::primary(Key::S)));
//! commands.add(command("file.save_all", "Save All").category("File"));
//! let conflicts = commands.rebind("file.save_all", [Shortcut::primary(Key::S)]);
//! assert_eq!(conflicts.len(), 1);
//! assert_eq!(commands.command_for(Shortcut::primary(Key::S)).as_deref(), Some("file.save_all"));
//! assert_eq!(commands.search("sv")[0].id.as_ref(), "file.save");
//! ```

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use viso_ui::part_writes::PartWrites;
use viso_ui::search_field::SearchParts;
use viso_ui::text_style::{SpanStyle, TextSpan};
use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, Controls, DispatchPhase, EventCx,
    FlexStyle, Inset, InteractionStyle, Justify, Key, KeyEvent, LeafStyle, Length, Modifiers,
    NodeId, PointerButtons, PointerPhase, Rgba, Role, Semantics, Shadow, ShortcutScope, Sizing,
    StateId, StateValue, StructureCx, TextRequest, primary_is_logo,
};

use crate::controls::{SearchFieldHandle, search_field};
use crate::{Shortcut, label};

type Run = Rc<RefCell<dyn FnMut(&mut EventCx<'_>)>>;

/// Something an application can do. Construct one with [`command`].
#[derive(Clone)]
pub struct Command {
    id: Arc<str>,
    title: String,
    category: Option<String>,
    keys: Vec<Shortcut>,
    enabled: bool,
    run: Option<Run>,
}

/// A command `id`, shown as `title`.
pub fn command(id: impl Into<Arc<str>>, title: impl Into<String>) -> Command {
    Command {
        id: id.into(),
        title: title.into(),
        category: None,
        keys: Vec::new(),
        enabled: true,
        run: None,
    }
}

impl Command {
    /// File it under `category`, which the palette shows before its title.
    pub fn category(mut self, category: impl Into<String>) -> Self {
        self.category = Some(category.into());
        self
    }

    /// Bind `shortcut` to it by default, after any it has.
    pub fn shortcut(mut self, shortcut: Shortcut) -> Self {
        self.keys.push(shortcut);
        self
    }

    /// Enable or disable it (default enabled).
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Run `f` when the command runs.
    pub fn on_run(mut self, f: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.run = Some(Rc::new(RefCell::new(f)));
        self
    }

    pub fn id(&self) -> &Arc<str> {
        &self.id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether `query` (lowercase, no spaces) could match what the palette
    /// shows of it: its characters come in order there, read without
    /// building the text.
    fn may_match(&self, query: &[char]) -> bool {
        let mut want = query.iter().peekable();
        let category = self.category.as_deref().unwrap_or("");
        let sep = if self.category.is_some() { ": " } else { "" };
        for c in [category, sep, self.title.as_str()]
            .into_iter()
            .flat_map(str::chars)
        {
            let Some(&&next) = want.peek() else {
                return true;
            };
            if c.to_lowercase().next().unwrap_or(c) == next {
                want.next();
            }
        }
        want.peek().is_none()
    }

    /// What the palette shows: its category, a colon, and its title.
    fn shown(&self) -> String {
        match &self.category {
            Some(c) => format!("{c}: {}", self.title),
            None => self.title.clone(),
        }
    }
}

/// A shortcut held by more than one command, or by a command and the
/// system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub shortcut: Shortcut,
    /// The commands that hold it, in the order they were registered.
    pub commands: Vec<Arc<str>>,
    /// Why the system keeps it, when it does.
    pub reserved: Option<String>,
}

/// A command the palette's query matched.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandMatch {
    pub id: Arc<str>,
    /// What it shows: its category and title.
    pub text: String,
    /// Higher is closer.
    pub score: i32,
    /// The byte offsets of the matched characters in `text`.
    pub hits: Vec<usize>,
}

/// A line of [`Commands::load`] that does not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    /// Its number, from one.
    pub line: usize,
    pub text: String,
}

/// The shortcuts the system keeps for itself on this platform: app and
/// window switching, the system search, locking the screen.
pub fn platform_reserved() -> Vec<(Shortcut, &'static str)> {
    let logo = |key| {
        Shortcut::new(
            key,
            Modifiers {
                logo: true,
                ..Modifiers::default()
            },
        )
    };
    let alt = |key| {
        Shortcut::new(
            key,
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
        )
    };
    if primary_is_logo() {
        vec![
            (logo(Key::Tab), "switches apps"),
            (logo(Key::Space), "opens the system search"),
            (logo(Key::H), "hides the app"),
        ]
    } else {
        vec![
            (alt(Key::Tab), "switches windows"),
            (alt(Key::F4), "closes the window"),
            (logo(Key::L), "locks the screen"),
        ]
    }
}

#[derive(Default)]
struct Registry {
    commands: Vec<Command>,
    /// The shortcuts the user gave a command in place of its defaults.
    user: HashMap<Arc<str>, Vec<Shortcut>>,
    reserved: Vec<(Shortcut, String)>,
    /// Who holds each shortcut, user-bound first, then by registration.
    index: HashMap<Chord, Vec<usize>>,
    /// Command indices, the latest run first.
    recent: Vec<usize>,
}

/// A shortcut as the index keys it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Chord(Key, u8);

impl From<Shortcut> for Chord {
    fn from(s: Shortcut) -> Chord {
        let m = s.modifiers;
        Chord(
            s.key,
            u8::from(m.shift)
                | u8::from(m.control) << 1
                | u8::from(m.alt) << 2
                | u8::from(m.logo) << 3,
        )
    }
}

impl Registry {
    fn at(&self, id: &str) -> Option<usize> {
        self.commands.iter().position(|c| &*c.id == id)
    }

    fn keys(&self, i: usize) -> &[Shortcut] {
        let c = &self.commands[i];
        self.user.get(&c.id).unwrap_or(&c.keys)
    }

    fn reindex(&mut self) {
        self.index.clear();
        for user_first in [true, false] {
            for i in 0..self.commands.len() {
                if self.user.contains_key(&self.commands[i].id) != user_first {
                    continue;
                }
                for &k in self
                    .user
                    .get(&self.commands[i].id)
                    .unwrap_or(&self.commands[i].keys)
                {
                    let holders = self.index.entry(Chord::from(k)).or_default();
                    if !holders.contains(&i) {
                        holders.push(i);
                    }
                }
            }
        }
    }

    fn conflict(&self, shortcut: Shortcut) -> Option<Conflict> {
        let mut holders: Vec<usize> = self
            .index
            .get(&Chord::from(shortcut))
            .cloned()
            .unwrap_or_default();
        holders.sort_unstable();
        let reserved = self
            .reserved
            .iter()
            .find(|(s, _)| Chord::from(*s) == Chord::from(shortcut))
            .map(|(_, why)| why.clone());
        let clash = holders.len() > 1 || (reserved.is_some() && !holders.is_empty());
        clash.then(|| Conflict {
            shortcut,
            commands: holders
                .iter()
                .map(|&i| Arc::clone(&self.commands[i].id))
                .collect(),
            reserved,
        })
    }
}

/// The application's commands and their shortcuts: cheap to clone, every
/// clone the same registry.
#[derive(Clone, Default)]
pub struct Commands(Rc<RefCell<Registry>>);

impl Commands {
    /// An empty registry, the system's own shortcuts
    /// ([`platform_reserved`]) reserved.
    pub fn new() -> Commands {
        let commands = Commands::default();
        for (s, why) in platform_reserved() {
            commands.reserve(s, why);
        }
        commands
    }

    /// Register `command`, in place of one with its id.
    pub fn add(&self, command: Command) {
        let mut r = self.0.borrow_mut();
        match r.at(&command.id) {
            Some(i) => r.commands[i] = command,
            None => r.commands.push(command),
        }
        r.reindex();
    }

    /// Make the registry hold just `commands`, indexing once: those not
    /// among them leave, forgetting what the user bound to them; those
    /// already registered are replaced in place and keep their place among
    /// those run lately; the rest join at the end, in the order given.
    pub fn set(&self, commands: impl IntoIterator<Item = Command>) {
        let mut r = self.0.borrow_mut();
        let mut given: Vec<Option<Command>> = commands.into_iter().map(Some).collect();
        let slot: HashMap<Arc<str>, usize> = given
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.as_ref().map(|c| (Arc::clone(&c.id), i)))
            .collect();
        let old = std::mem::take(&mut r.commands);
        let mut moved = vec![None; old.len()];
        for (i, c) in old.into_iter().enumerate() {
            match slot.get(&c.id).and_then(|&g| given[g].take()) {
                Some(c) => {
                    moved[i] = Some(r.commands.len());
                    r.commands.push(c);
                }
                None => {
                    r.user.remove(&c.id);
                }
            }
        }
        for (i, c) in given.into_iter().enumerate() {
            if let Some(c) = c
                && slot.get(&c.id) == Some(&i)
            {
                r.commands.push(c);
            }
        }
        r.recent = r.recent.iter().filter_map(|&j| moved[j]).collect();
        r.reindex();
    }

    /// Unregister command `id`, forgetting what the user bound to it.
    pub fn remove(&self, id: &str) {
        let mut r = self.0.borrow_mut();
        let Some(i) = r.at(id) else {
            return;
        };
        r.commands.remove(i);
        r.user.remove(id);
        r.recent.retain(|&j| j != i);
        r.recent
            .iter_mut()
            .filter(|j| **j > i)
            .for_each(|j| *j -= 1);
        r.reindex();
    }

    /// Note that the system keeps `shortcut` for itself, for `why`: a
    /// command bound to it conflicts.
    pub fn reserve(&self, shortcut: Shortcut, why: impl Into<String>) {
        self.0.borrow_mut().reserved.push((shortcut, why.into()));
    }

    /// The command ids, in the order they were registered.
    pub fn ids(&self) -> Vec<Arc<str>> {
        let r = self.0.borrow();
        r.commands.iter().map(|c| Arc::clone(&c.id)).collect()
    }

    /// Command `id`, if registered.
    pub fn get(&self, id: &str) -> Option<Command> {
        let r = self.0.borrow();
        r.at(id).map(|i| r.commands[i].clone())
    }

    /// Enable or disable command `id`.
    pub fn set_enabled(&self, id: &str, enabled: bool) {
        let mut r = self.0.borrow_mut();
        if let Some(i) = r.at(id) {
            r.commands[i].enabled = enabled;
        }
    }

    /// Whether command `id` is registered and enabled.
    pub fn is_enabled(&self, id: &str) -> bool {
        let r = self.0.borrow();
        r.at(id).is_some_and(|i| r.commands[i].enabled)
    }

    /// Run command `id` if it is enabled; whether it ran. It counts as run
    /// lately once it returns.
    pub fn run(&self, ev: &mut EventCx<'_>, id: &str) -> bool {
        let run = {
            let r = self.0.borrow();
            let Some(i) = r.at(id).filter(|&i| r.commands[i].enabled) else {
                return false;
            };
            r.commands[i].run.clone()
        };
        // The registry is free while the command runs, so it may change it.
        if let Some(run) = run {
            (run.borrow_mut())(ev);
        }
        let mut r = self.0.borrow_mut();
        if let Some(i) = r.at(id) {
            r.recent.retain(|&j| j != i);
            r.recent.insert(0, i);
        }
        true
    }

    /// The shortcuts that run command `id` now: the user's, else its
    /// defaults.
    pub fn shortcuts(&self, id: &str) -> Vec<Shortcut> {
        let r = self.0.borrow();
        r.at(id).map(|i| r.keys(i).to_vec()).unwrap_or_default()
    }

    /// The shortcuts command `id` comes with.
    pub fn defaults(&self, id: &str) -> Vec<Shortcut> {
        let r = self.0.borrow();
        r.at(id)
            .map(|i| r.commands[i].keys.clone())
            .unwrap_or_default()
    }

    /// Whether the user bound command `id`'s shortcuts.
    pub fn is_rebound(&self, id: &str) -> bool {
        self.0.borrow().user.contains_key(id)
    }

    /// Bind `shortcuts` to command `id` in place of what it had (none
    /// unbinds it), and return the conflicts it is now party to.
    pub fn rebind(&self, id: &str, shortcuts: impl IntoIterator<Item = Shortcut>) -> Vec<Conflict> {
        let mut r = self.0.borrow_mut();
        let Some(i) = r.at(id) else {
            return Vec::new();
        };
        let mut keys: Vec<Shortcut> = Vec::new();
        for s in shortcuts {
            if !keys.contains(&s) {
                keys.push(s);
            }
        }
        let id = Arc::clone(&r.commands[i].id);
        r.user.insert(id, keys.clone());
        r.reindex();
        keys.into_iter().filter_map(|s| r.conflict(s)).collect()
    }

    /// Give command `id` back its default shortcuts.
    pub fn reset(&self, id: &str) {
        let mut r = self.0.borrow_mut();
        if r.user.remove(id).is_some() {
            r.reindex();
        }
    }

    /// Give every command back its default shortcuts.
    pub fn reset_all(&self) {
        let mut r = self.0.borrow_mut();
        r.user.clear();
        r.reindex();
    }

    /// Every shortcut held by more than one command or by the system, in the
    /// order their first holders were registered.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let r = self.0.borrow();
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for i in 0..r.commands.len() {
            for &s in r.keys(i) {
                let chord = Chord::from(s);
                if seen.contains(&chord) {
                    continue;
                }
                seen.push(chord);
                if let Some(c) = r.conflict(s) {
                    out.push(c);
                }
            }
        }
        out
    }

    /// The command `shortcut` runs: of those holding it and enabled, the one
    /// the user bound, else the first registered.
    pub fn command_for(&self, shortcut: Shortcut) -> Option<Arc<str>> {
        let r = self.0.borrow();
        let holders = r.index.get(&Chord::from(shortcut))?;
        holders
            .iter()
            .find(|&&i| r.commands[i].enabled)
            .map(|&i| Arc::clone(&r.commands[i].id))
    }

    /// The enabled commands whose category and title match `query`, the
    /// closest first; with an empty query all of them, the ones run lately
    /// first.
    pub fn search(&self, query: &str) -> Vec<CommandMatch> {
        let r = self.0.borrow();
        let query: Vec<char> = query
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        let mut scratch = Scratch::default();
        let mut out: Vec<(usize, CommandMatch)> = Vec::new();
        // How lately each command ran, the latest first.
        let mut lately = vec![usize::MAX; r.commands.len()];
        for (rank, &i) in r.recent.iter().enumerate() {
            if let Some(slot) = lately.get_mut(i) {
                *slot = (*slot).min(rank);
            }
        }
        for (i, c) in r.commands.iter().enumerate() {
            if !c.enabled || !c.may_match(&query) {
                continue;
            }
            let text = c.shown();
            let found = if query.is_empty() {
                Some((0, Vec::new()))
            } else {
                fuzzy(&query, &text, &mut scratch)
            };
            if let Some((score, hits)) = found {
                let recent = lately[i];
                out.push((
                    recent,
                    CommandMatch {
                        id: Arc::clone(&c.id),
                        text,
                        score,
                        hits,
                    },
                ));
            }
        }
        // Stable: ties keep the order they were registered in.
        if query.is_empty() {
            out.sort_by_key(|(recent, _)| *recent);
        } else {
            out.sort_by(|a, b| b.1.score.cmp(&a.1.score).then(a.0.cmp(&b.0)));
        }
        out.into_iter().map(|(_, m)| m).collect()
    }

    /// The shortcuts the user bound, one line a command: `id = Mod+Shift+K,
    /// F5`, or `id =` for one they unbound.
    pub fn save(&self) -> String {
        let r = self.0.borrow();
        let mut out = String::new();
        for c in &r.commands {
            let Some(keys) = r.user.get(&c.id) else {
                continue;
            };
            out.push_str(&c.id);
            out.push_str(" =");
            for (n, k) in keys.iter().enumerate() {
                out.push_str(if n == 0 { " " } else { ", " });
                out.push_str(&portable(*k));
            }
            out.push('\n');
        }
        out
    }

    /// Bind what [`save`](Self::save) wrote, in place of what the user
    /// bound before. Blank lines and `#` comments are skipped, as are
    /// commands not registered; the lines that do not read are returned and
    /// the rest still bind.
    pub fn load(&self, text: &str) -> Vec<LoadError> {
        let mut errors = Vec::new();
        let mut user = HashMap::new();
        {
            let r = self.0.borrow();
            for (n, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let bad = || LoadError {
                    line: n + 1,
                    text: line.to_owned(),
                };
                let Some((id, keys)) = line.split_once('=') else {
                    errors.push(bad());
                    continue;
                };
                let Some(i) = r.at(id.trim()) else {
                    continue;
                };
                let keys: Option<Vec<Shortcut>> = keys
                    .split(',')
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(parse_shortcut)
                    .collect();
                match keys {
                    Some(keys) => {
                        user.insert(Arc::clone(&r.commands[i].id), keys);
                    }
                    None => errors.push(bad()),
                }
            }
        }
        let mut r = self.0.borrow_mut();
        r.user = user;
        r.reindex();
        errors
    }
}

/// The shortcut a key press asks for, to bind: `None` for a release or a
/// lone modifier.
pub fn shortcut_of(ev: &KeyEvent) -> Option<Shortcut> {
    if !ev.pressed {
        return None;
    }
    let key = ev.shortcut_key();
    let modifier = matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::LogoLeft
            | Key::LogoRight
            | Key::CapsLock
            | Key::Fn
    );
    (!modifier).then_some(Shortcut::new(key, ev.modifiers))
}

/// The keys a shortcut file names, by the names it spells them with.
const NAMED: &[Key] = &[
    Key::Escape,
    Key::Enter,
    Key::Space,
    Key::Tab,
    Key::Backspace,
    Key::Left,
    Key::Right,
    Key::Up,
    Key::Down,
    Key::Delete,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::Insert,
    Key::Backquote,
    Key::Minus,
    Key::Equal,
    Key::BracketLeft,
    Key::BracketRight,
    Key::Backslash,
    Key::Semicolon,
    Key::Quote,
    Key::Comma,
    Key::Period,
    Key::Slash,
];

const LETTERS: [Key; 26] = [
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
];

const DIGITS: [Key; 10] = [
    Key::Digit0,
    Key::Digit1,
    Key::Digit2,
    Key::Digit3,
    Key::Digit4,
    Key::Digit5,
    Key::Digit6,
    Key::Digit7,
    Key::Digit8,
    Key::Digit9,
];

const FUNCTIONS: [Key; 24] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
    Key::F13,
    Key::F14,
    Key::F15,
    Key::F16,
    Key::F17,
    Key::F18,
    Key::F19,
    Key::F20,
    Key::F21,
    Key::F22,
    Key::F23,
    Key::F24,
];

/// How a shortcut file spells `key`.
fn key_word(key: Key) -> String {
    format!("{key:?}").trim_start_matches("Digit").to_owned()
}

/// `shortcut` as a file spells it, `Mod` for the platform's accelerator.
fn portable(s: Shortcut) -> String {
    let m = s.modifiers;
    let apple = primary_is_logo();
    let (primary, other) = if apple {
        (m.logo, ("Ctrl", m.control))
    } else {
        (m.control, ("Logo", m.logo))
    };
    let mut out = String::new();
    for (held, word) in [
        (primary, "Mod"),
        (other.1, other.0),
        (m.alt, "Alt"),
        (m.shift, "Shift"),
    ] {
        if held {
            out.push_str(word);
            out.push('+');
        }
    }
    out.push_str(&key_word(s.key));
    out
}

/// The shortcut `text` spells, as [`portable`] writes it; `Cmd`, `Command`,
/// `Win`, `Super`, `Control`, `Option` read too.
fn parse_shortcut(text: &str) -> Option<Shortcut> {
    let mut m = Modifiers::default();
    let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let key = parts.pop()?;
    let apple = primary_is_logo();
    for p in parts {
        match p.to_ascii_lowercase().as_str() {
            "mod" | "primary" if apple => m.logo = true,
            "mod" | "primary" => m.control = true,
            "ctrl" | "control" => m.control = true,
            "alt" | "option" | "opt" => m.alt = true,
            "shift" => m.shift = true,
            "logo" | "cmd" | "command" | "win" | "super" | "meta" => m.logo = true,
            _ => return None,
        }
    }
    let key = (NAMED
        .iter()
        .chain(&LETTERS)
        .chain(&DIGITS)
        .chain(&FUNCTIONS))
    .copied()
    .find(|&k| key_word(k).eq_ignore_ascii_case(key))?;
    Some(Shortcut::new(key, m))
}

/// The fuzzy matcher's rows, kept between candidates.
#[derive(Default)]
struct Scratch {
    best: Vec<i32>,
    from: Vec<u16>,
    chars: Vec<(usize, char)>,
}

const NONE: i32 = i32::MIN / 2;

/// How well `query` (lowercase, no spaces) matches `text`, its characters
/// in order: each match scores, more at a word's start and more again
/// following the last, and each character skipped between costs a little.
/// With the offsets of the matched characters, the best way through.
fn fuzzy(query: &[char], text: &str, s: &mut Scratch) -> Option<(i32, Vec<usize>)> {
    s.chars.clear();
    s.chars.extend(
        text.char_indices()
            .map(|(at, c)| (at, c.to_lowercase().next().unwrap_or(c))),
    );
    let (m, n) = (query.len(), s.chars.len());
    if m == 0 || m > n || n > u16::MAX as usize {
        return None;
    }
    let starts = |j: usize, chars: &[(usize, char)]| -> bool {
        if j == 0 {
            return true;
        }
        let prev = chars[j - 1].1;
        let here = text[chars[j].0..].chars().next().unwrap_or(' ');
        !prev.is_alphanumeric()
            || (here.is_uppercase()
                && text[chars[j - 1].0..]
                    .chars()
                    .next()
                    .is_some_and(char::is_lowercase))
    };
    const GAP: i32 = 1;
    s.best.clear();
    s.best.resize(m * n, NONE);
    s.from.clear();
    s.from.resize(m * n, u16::MAX);
    for (i, &want) in query.iter().enumerate() {
        let mut run = (NONE, u16::MAX);
        for j in 0..n {
            // `run` holds the best of query[..i] ending at some k <= j - 2,
            // lifted by k·GAP, so a gap to j costs (j - k - 1)·GAP.
            if i > 0 && j >= 2 {
                let k = j - 2;
                let prev = s.best[(i - 1) * n + k];
                if prev > NONE && prev + (k as i32) * GAP > run.0 {
                    run = (prev + (k as i32) * GAP, k as u16);
                }
            }
            if s.chars[j].1 != want {
                continue;
            }
            let mut gain = 1;
            if starts(j, &s.chars) {
                gain += 8;
            }
            let score = if i == 0 {
                // A late first match costs its lead, a little.
                Some((gain - (j as i32).min(10), u16::MAX))
            } else {
                let mut best: Option<(i32, u16)> = None;
                // Right after the last match.
                let prev = s.best[(i - 1) * n + j.saturating_sub(1)];
                if j > 0 && prev > NONE {
                    best = Some((prev + gain + 6, (j - 1) as u16));
                }
                if run.0 > NONE {
                    let through = run.0 - (j as i32 - 1) * GAP + gain;
                    if best.is_none_or(|b| through > b.0) {
                        best = Some((through, run.1));
                    }
                }
                best
            };
            if let Some((score, from)) = score {
                s.best[i * n + j] = score;
                s.from[i * n + j] = from;
            }
        }
    }
    let last = (m - 1) * n;
    let (end, score) = (0..n)
        .map(|j| (j, s.best[last + j]))
        .filter(|&(_, b)| b > NONE)
        .max_by_key(|&(j, b)| (b, std::cmp::Reverse(j)))?;
    let mut hits = vec![0; m];
    let mut j = end;
    for i in (0..m).rev() {
        hits[i] = s.chars[j].0;
        let from = s.from[i * n + j];
        if i > 0 {
            j = from as usize;
        }
    }
    // A short text matched as closely scores a little higher.
    Some((score * 4 - (n as i32 - m as i32).min(40) / 4, hits))
}

/// Puts a registry's shortcuts on the window. Construct one with
/// [`command_keys`].
pub struct CommandKeys {
    commands: Commands,
}

/// A node that runs the command bound to a key no focused node takes,
/// anywhere in its window.
pub fn command_keys(commands: &Commands) -> CommandKeys {
    CommandKeys {
        commands: commands.clone(),
    }
}

impl Component for CommandKeys {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let node = cx.leaf(LeafStyle {
            size: Sizing::fixed(0.0, 0.0),
            style: BoxStyle::NONE,
        });
        if cx.is_reactive() {
            cx.structure(|s| s.store.set_shortcut(node.id(), Some(ShortcutScope::Window)));
        }
        let commands = self.commands.clone();
        cx.on_key(node, move |ev| {
            let Some(k) = ev.key().copied() else {
                return;
            };
            if !k.pressed {
                return;
            }
            let Some(id) = commands.command_for(Shortcut::new(k.shortcut_key(), k.modifiers))
            else {
                return;
            };
            ev.stop_propagation();
            commands.run(ev, &id);
        });
    }
}

/// How a command palette looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandPaletteStyle {
    pub width: f32,
    /// How far below the window's top it sits.
    pub top: f32,
    /// How many commands it lists at most.
    pub rows: usize,
    pub row_height: f32,
    pub font_size: f32,
    pub panel: BoxStyle,
    pub padding: Inset,
    /// The highlighted row's look.
    pub highlight: BoxStyle,
    pub text: Rgba,
    /// A shortcut's text.
    pub quiet: Rgba,
    /// The letters the query matched.
    pub hit: Rgba,
    pub shadow: Option<Shadow>,
    /// What dims the window behind it, if anything (nothing by default: it
    /// floats over the content, as an editor's palette does).
    pub scrim: Option<Rgba>,
}

impl Default for CommandPaletteStyle {
    fn default() -> Self {
        CommandPaletteStyle {
            width: 480.0,
            top: 48.0,
            rows: 8,
            row_height: 30.0,
            font_size: 14.0,
            panel: BoxStyle {
                radius: 10.0,
                ..BoxStyle::solid(ColorToken::Surface.rgba())
            },
            padding: Inset::all(8.0),
            highlight: BoxStyle {
                radius: 6.0,
                ..BoxStyle::solid(ColorToken::Primary.alpha(0.14))
            },
            text: ColorToken::OnSurface.rgba(),
            quiet: ColorToken::Muted.rgba(),
            hit: ColorToken::Primary.rgba(),
            shadow: Some(Shadow::FLOATING),
            scrim: None,
        }
    }
}

viso_ui::control_handle! {
    /// Opens and closes a built command palette: `Copy`, an id alone. Once
    /// the palette is gone, every call is a no-op.
    pub struct CommandPaletteHandle;
}

impl CommandPaletteHandle {
    /// Open the palette with an empty query, every command listed.
    pub fn open(self, ev: &mut EventCx<'_>) {
        if let Some(p) = ev.control::<PaletteState>(self.0) {
            p.show(ev, true);
        }
    }

    /// Close the palette, running nothing.
    pub fn close(self, ev: &mut EventCx<'_>) {
        if let Some(p) = ev.control::<PaletteState>(self.0) {
            p.show(ev, false);
        }
    }

    /// Open or close the palette from a structure pass, as a view showing
    /// a value does: [`open`](Self::open) and [`close`](Self::close) at once.
    pub fn show(self, cx: &mut StructureCx<'_>, open: bool) {
        if let Some(p) = cx.states.control::<PaletteState>(self.0) {
            p.show(cx, open);
        }
    }

    /// Whether the palette shows.
    pub fn is_open(self, cx: &impl Controls) -> bool {
        cx.control::<PaletteState>(self.0)
            .is_some_and(|p| p.open.get())
    }

    /// The commands it lists now, in order.
    pub fn listed(self, cx: &impl Controls) -> Vec<Arc<str>> {
        cx.control::<PaletteState>(self.0)
            .map(|p| {
                p.matches
                    .borrow()
                    .iter()
                    .map(|m| Arc::clone(&m.id))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The row highlighted now.
    pub fn highlighted(self, cx: &impl Controls) -> Option<usize> {
        cx.control::<PaletteState>(self.0)?.lit.get()
    }
}

/// A searchable list of a registry's commands. Construct one with
/// [`command_palette`].
pub struct CommandPalette {
    commands: Commands,
    style: CommandPaletteStyle,
    placeholder: String,
    label: String,
    handle: Option<CommandPaletteHandle>,
    on_close: Option<Run>,
}

/// A palette of `commands`' enabled commands.
pub fn command_palette(commands: &Commands) -> CommandPalette {
    CommandPalette {
        commands: commands.clone(),
        style: CommandPaletteStyle::default(),
        placeholder: "Type a command".into(),
        label: "Commands".into(),
        handle: None,
        on_close: None,
    }
}

impl CommandPalette {
    pub fn style(mut self, style: CommandPaletteStyle) -> Self {
        self.style = style;
        self
    }

    /// What the empty field shows.
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = text.into();
        self
    }

    /// The name assistive technology reads for its field and list.
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the palette is
    /// built, so closures declared earlier can open it.
    pub fn handle(mut self, handle: CommandPaletteHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Run `f` when the palette closes itself — on Escape, a press outside
    /// its panel, or a command picked, before the command runs — not when
    /// its handle closes it.
    pub fn on_close(mut self, f: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.on_close = Some(Rc::new(RefCell::new(f)));
        self
    }

    /// Build it into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> CommandPaletteHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// One built row: its box, its two labels and its highlight cell.
struct PaletteRow {
    node: NodeId,
    title: NodeId,
    keys: NodeId,
    lit: StateId,
}

/// What the palette's content builds and its build reads back.
#[derive(Default)]
struct Built {
    list: Option<NodeId>,
    rows: Vec<PaletteRow>,
}

/// What a built palette's handlers and handle share.
struct PaletteState {
    commands: Commands,
    /// The layer over the window it shows in.
    layer: NodeId,
    field: Option<SearchParts>,
    list: NodeId,
    rows: Vec<PaletteRow>,
    title_look: TextRequest,
    keys_look: TextRequest,
    hit: Rgba,
    on_close: Option<Run>,
    open: Cell<bool>,
    lit: Cell<Option<usize>>,
    matches: RefCell<Vec<CommandMatch>>,
}

impl PaletteState {
    /// Show it with an empty query, every command listed, the focus in its
    /// field; or put it away, the focus going back.
    fn show(&self, w: &mut dyn PartWrites, open: bool) {
        if self.open.replace(open) == open {
            return;
        }
        w.show_dialog(self.layer, open);
        if open {
            if let Some(field) = &self.field {
                field.set_text(w, "");
            }
            self.refill(w, "");
        }
    }

    /// Close it as the user asked, telling `on_close`.
    fn close_itself(&self, ev: &mut EventCx<'_>) {
        if !self.open.get() {
            return;
        }
        self.show(ev, false);
        if let Some(f) = &self.on_close {
            (f.borrow_mut())(ev);
        }
    }

    /// List the commands `query` matches.
    fn refill(&self, w: &mut dyn PartWrites, query: &str) {
        let found = self.commands.search(query);
        for (r, row) in self.rows.iter().enumerate() {
            let Some(m) = found.get(r) else {
                w.set_hidden(row.node, true);
                continue;
            };
            w.set_hidden(row.node, false);
            let mut title = self.title_look.clone();
            title.text = m.text.clone();
            title.spans = m
                .hits
                .iter()
                .map(|&at| {
                    let len = m.text[at..].chars().next().map_or(1, char::len_utf8);
                    TextSpan {
                        range: at..at + len,
                        style: SpanStyle {
                            color: Some(self.hit),
                            ..SpanStyle::default()
                        },
                    }
                })
                .collect();
            w.set_text(row.title, title);
            let mut keys = self.keys_look.clone();
            let bound = self.commands.shortcuts(&m.id);
            keys.text = bound.first().map(|s| s.text()).unwrap_or_default();
            let shortcut = keys.text.clone();
            w.set_text(row.keys, keys);
            let mut semantics = Semantics::role(Role::ListOption).with_label(m.text.clone());
            if !shortcut.is_empty() {
                semantics.hint = Some(shortcut);
            }
            w.set_semantics(row.node, semantics);
        }
        let shown = found.len().min(self.rows.len());
        *self.matches.borrow_mut() = found;
        self.light(w, (shown > 0).then_some(0));
    }

    fn light(&self, w: &mut dyn PartWrites, row: Option<usize>) {
        let was = self.lit.replace(row);
        if let Some(at) = was.filter(|_| was != row) {
            w.set(self.rows[at].lit, StateValue::Bool(false));
        }
        if let Some(r) = row {
            w.set(self.rows[r].lit, StateValue::Bool(true));
            w.set_active_descendant(self.list, Some(self.rows[r].node));
        } else {
            w.set_active_descendant(self.list, None);
        }
    }

    fn pick(&self, ev: &mut EventCx<'_>, row: usize) {
        let Some(id) = self.matches.borrow().get(row).map(|m| Arc::clone(&m.id)) else {
            return;
        };
        self.close_itself(ev);
        self.commands.run(ev, &id);
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        // The panel hears a key before the field inside it.
        if !self.open.get() {
            return;
        }
        let Some(k) = ev.key().copied() else {
            return;
        };
        if !k.pressed {
            return;
        }
        let shown = self.matches.borrow().len().min(self.rows.len());
        let lit = self.lit.get();
        match k.key {
            Key::Down | Key::Up if shown > 0 => {
                let step = if k.key == Key::Down { 1 } else { shown - 1 };
                let to = lit.map_or(0, |l| (l + step) % shown);
                self.light(ev, Some(to));
            }
            Key::Enter => {
                if let Some(l) = lit {
                    self.pick(ev, l);
                }
            }
            Key::Escape if !k.repeat => self.close_itself(ev),
            _ => return,
        }
        ev.stop_propagation();
    }
}

impl Component for CommandPalette {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let st = self.style;
        let field: SearchFieldHandle = cx.handle();
        let parts: Rc<RefCell<Built>> = Rc::default();
        let shared: Shared = Rc::default();
        let (placeholder, name) = (self.placeholder.as_str(), self.label.as_str());
        // A layer over the window, the panel centred across it near its top.
        let layer = cx.flex(
            FlexStyle {
                axis: Axis::Row,
                justify: Justify::Center,
                align: Align::Start,
                padding: Inset {
                    top: st.top,
                    ..Inset::default()
                },
                size: Sizing::fill(),
                style: st.scrim.map_or(BoxStyle::NONE, BoxStyle::solid),
                ..FlexStyle::default()
            },
            |cx| panel(cx, st, (placeholder, name), field, &shared, &parts),
        );
        cx.dialog(layer);
        // A press outside the panel closes it, and the rest of the press
        // stays with the layer, reaching nothing it uncovers.
        let outside = Rc::clone(&shared);
        cx.on_pointer(layer, move |ev| {
            if ev.phase() != DispatchPhase::Target {
                return;
            }
            let Some(p) = ev.pointer().copied() else {
                return;
            };
            ev.stop_propagation();
            if p.phase == PointerPhase::Down {
                if let Some(node) = ev.node() {
                    ev.capture_pointer(node);
                }
                if let Some(state) = outside.get() {
                    state.close_itself(ev);
                }
            }
        });
        let Built {
            list: Some(list),
            rows,
        } = parts.take()
        else {
            return;
        };
        let state = Rc::new(PaletteState {
            commands: self.commands.clone(),
            layer: layer.id(),
            field: field.parts(cx),
            list,
            rows,
            title_look: title_label(&st).request(),
            keys_look: keys_label(&st).request(),
            hit: st.hit,
            on_close: self.on_close.clone(),
            open: Cell::new(false),
            lit: Cell::new(None),
            matches: RefCell::default(),
        });
        if cx.is_reactive()
            && let Some(handle) = self.handle
        {
            cx.bind_control(handle.0, list, Rc::clone(&state));
        }
        let _ = shared.set(state);
    }
}

fn title_label(st: &CommandPaletteStyle) -> crate::Label {
    label("")
        .font_size(st.font_size)
        .color(st.text)
        .size(Sizing {
            width: Length::Fill { weight: 1.0 },
            height: Length::Fit,
        })
}

fn keys_label(st: &CommandPaletteStyle) -> crate::Label {
    label("").font_size(st.font_size * 0.9).color(st.quiet)
}

type Shared = Rc<std::cell::OnceCell<Rc<PaletteState>>>;

/// The palette's panel: its field over its rows, noted in `built`.
fn panel(
    cx: &mut BuildCx<'_>,
    st: CommandPaletteStyle,
    (placeholder, name): (&str, &str),
    field: SearchFieldHandle,
    s: &Shared,
    built: &Rc<RefCell<Built>>,
) {
    let panel = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            gap: 6.0,
            padding: st.padding,
            align: Align::Stretch,
            size: Sizing {
                width: Length::Fixed(st.width),
                height: Length::Fit,
            },
            style: st.panel,
            ..FlexStyle::default()
        },
        |cx| {
            let changed = Rc::clone(s);
            search_field()
                .placeholder(placeholder)
                .label(name)
                .max_suggestions(0)
                .size(Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                })
                .handle(field)
                .on_change(move |ev, query| {
                    if let Some(p) = changed.get() {
                        p.refill(ev, query);
                    }
                })
                .build(cx);
            let list = cx.flex(
                FlexStyle {
                    axis: Axis::Column,
                    align: Align::Stretch,
                    size: Sizing {
                        width: Length::fill(),
                        height: Length::Fit,
                    },
                    ..FlexStyle::default()
                },
                |cx| {
                    let rows = (0..st.rows).map(|r| row(cx, st, r, s)).collect();
                    built.borrow_mut().rows = rows;
                },
            );
            let mut semantics = Semantics::role(Role::ListBox);
            semantics.label = Some(name.to_owned());
            cx.semantics(list, semantics);
            built.borrow_mut().list = Some(list.id());
        },
    );
    if let Some(shadow) = st.shadow {
        cx.shadow(panel, shadow);
    }
    let mut semantics = Semantics::role(Role::Dialog);
    semantics.label = Some(name.to_owned());
    cx.semantics(panel, semantics);
    let s = Rc::clone(s);
    cx.on_key(panel, move |ev| {
        if let Some(p) = s.get() {
            p.key(ev);
        }
    });
}

/// Row `r` of the list, hidden until a command fills it.
fn row(cx: &mut BuildCx<'_>, st: CommandPaletteStyle, r: usize, s: &Shared) -> PaletteRow {
    let lit = cx.state(StateValue::Bool(false));
    let mut ids = (None, None);
    let node = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            gap: 12.0,
            padding: Inset {
                left: 10.0,
                right: 10.0,
                top: 0.0,
                bottom: 0.0,
            },
            align: Align::Center,
            justify: Justify::Start,
            size: Sizing {
                width: Length::fill(),
                height: Length::Fixed(st.row_height),
            },
            style: BoxStyle::NONE,
        },
        |cx| {
            ids.0 = Some(title_label(&st).build_node(cx).id());
            ids.1 = Some(keys_label(&st).build_node(cx).id());
        },
    );
    cx.interaction_style(
        node,
        InteractionStyle {
            resting: BoxStyle::NONE,
            hover: st.highlight,
            pressed: st.highlight,
            pressed_cell: None,
            hover_cell: Some(lit),
        },
    );
    cx.semantics(node, Semantics::role(Role::ListOption));
    cx.set_hidden(node, true);
    let s = Rc::clone(s);
    cx.on_pointer(node, move |ev| {
        let (Some(p), Some(state)) = (ev.pointer().copied(), s.get()) else {
            return;
        };
        match p.phase {
            PointerPhase::Move => state.light(ev, Some(r)),
            PointerPhase::Up if p.released(PointerButtons::PRIMARY) => {
                ev.stop_propagation();
                state.pick(ev, r);
            }
            _ => {}
        }
    });
    PaletteRow {
        node: node.id(),
        title: ids.0.expect("built"),
        keys: ids.1.expect("built"),
        lit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(key: Key) -> Shortcut {
        Shortcut::primary(key)
    }

    fn registry() -> Commands {
        let c = Commands::new();
        c.add(
            command("file.open", "Open File")
                .category("File")
                .shortcut(chord(Key::O)),
        );
        c.add(
            command("file.save", "Save")
                .category("File")
                .shortcut(chord(Key::S)),
        );
        c.add(
            command("view.palette", "Show Command Palette")
                .category("View")
                .shortcut(chord(Key::P).shift()),
        );
        c.add(
            command("edit.find", "Find in Files")
                .category("Edit")
                .shortcut(chord(Key::F).shift()),
        );
        c
    }

    #[test]
    fn a_rebind_takes_the_users_keys_and_finds_its_conflicts() {
        let c = registry();
        assert_eq!(c.command_for(chord(Key::S)).as_deref(), Some("file.save"));
        assert!(c.conflicts().is_empty());
        let clash = c.rebind("file.open", [chord(Key::S), chord(Key::S)]);
        assert_eq!(
            clash,
            [Conflict {
                shortcut: chord(Key::S),
                commands: vec!["file.open".into(), "file.save".into()],
                reserved: None,
            }]
        );
        assert_eq!(c.shortcuts("file.open"), [chord(Key::S)], "once");
        assert_eq!(
            c.command_for(chord(Key::S)).as_deref(),
            Some("file.open"),
            "the user's binding wins"
        );
        assert_eq!(c.command_for(chord(Key::O)), None, "its default is gone");
        assert_eq!(c.conflicts().len(), 1);
        c.set_enabled("file.open", false);
        assert_eq!(c.command_for(chord(Key::S)).as_deref(), Some("file.save"));
        c.set_enabled("file.open", true);
        c.reset("file.open");
        assert_eq!(c.command_for(chord(Key::O)).as_deref(), Some("file.open"));
        assert!(c.conflicts().is_empty() && !c.is_rebound("file.open"));
        // A shortcut the system keeps conflicts with any command given it.
        let (reserved, why) = platform_reserved()[0];
        let clash = c.rebind("file.save", [reserved]);
        assert_eq!(clash[0].reserved.as_deref(), Some(why));
        assert_eq!(clash[0].commands, [Arc::<str>::from("file.save")]);
        c.reset_all();
        assert!(c.conflicts().is_empty());
    }

    #[test]
    fn what_the_user_bound_saves_and_loads_back() {
        let c = registry();
        c.rebind(
            "file.save",
            [
                chord(Key::S).alt(),
                Shortcut::new(Key::F2, Modifiers::default()),
            ],
        );
        c.rebind("edit.find", []);
        let saved = c.save();
        assert_eq!(saved, "file.save = Mod+Alt+S, F2\nedit.find =\n");
        let d = registry();
        let errors = d.load(&format!(
            "# mine\n\n{saved}nope\nview.palette = Mod+Hyper+P\ngone = F3\n"
        ));
        assert_eq!(errors.iter().map(|e| e.line).collect::<Vec<_>>(), [5, 6]);
        assert_eq!(d.shortcuts("file.save"), c.shortcuts("file.save"));
        assert!(d.shortcuts("edit.find").is_empty());
        assert_eq!(
            d.shortcuts("view.palette"),
            [chord(Key::P).shift()],
            "a bad line binds nothing"
        );
        assert_eq!(
            parse_shortcut("cmd+shift+1"),
            Some(Shortcut::new(
                Key::Digit1,
                Modifiers {
                    logo: true,
                    shift: true,
                    ..Modifiers::default()
                }
            ))
        );
        assert_eq!(
            parse_shortcut("Ctrl+Period").map(|s| s.key),
            Some(Key::Period)
        );
        assert_eq!(parse_shortcut("Ctrl+"), None);
    }

    #[test]
    fn the_search_scores_word_starts_and_runs_and_lists_the_recent_first_when_empty() {
        let c = registry();
        let ids = |q: &str| {
            c.search(q)
                .into_iter()
                .map(|m| m.id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("scp"), ["view.palette"], "by its word starts");
        assert_eq!(ids("sa"), ["file.save", "view.palette"], "a run first");
        assert_eq!(ids("fif")[0], "file.open", "no lead before its first match");
        assert_eq!(ids("save")[0], "file.save");
        assert_eq!(ids("palette"), ["view.palette"]);
        assert!(ids("zz").is_empty());
        let m = &c.search("sv")[0];
        assert_eq!(m.text, "File: Save");
        assert_eq!(m.hits, [6, 8], "S and v");
        assert_eq!(
            ids(""),
            ["file.open", "file.save", "view.palette", "edit.find"]
        );
        c.0.borrow_mut().recent = vec![3];
        assert_eq!(ids("")[0], "edit.find");
        c.set_enabled("edit.find", false);
        assert!(
            !ids("").contains(&"edit.find".to_owned()),
            "a disabled command is not listed"
        );
    }

    #[test]
    fn a_new_set_keeps_the_place_and_recency_of_those_staying() {
        let c = registry();
        c.rebind("file.open", [chord(Key::K)]);
        c.rebind("file.save", [chord(Key::J)]);
        c.0.borrow_mut().recent = vec![3, 0];
        c.set([
            command("new.one", "New"),
            command("edit.find", "Find").shortcut(chord(Key::G)),
            command("file.save", "Save"),
        ]);
        assert_eq!(
            c.ids(),
            ["file.save", "edit.find", "new.one"].map(Arc::<str>::from)
        );
        assert_eq!(c.0.borrow().recent, [1], "file.open left");
        assert_eq!(c.command_for(chord(Key::G)).as_deref(), Some("edit.find"));
        assert_eq!(c.command_for(chord(Key::J)).as_deref(), Some("file.save"));
        c.set([command("file.open", "Open File").shortcut(chord(Key::O))]);
        assert_eq!(
            c.command_for(chord(Key::O)).as_deref(),
            Some("file.open"),
            "what the user bound to a command that left is forgotten"
        );
    }

    #[test]
    fn a_key_press_asks_for_the_shortcut_it_is_and_a_lone_modifier_for_none() {
        let ev = |key, modifiers| KeyEvent {
            key,
            logical: key.us_char(),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(
            shortcut_of(&ev(Key::K, shift)),
            Some(Shortcut::new(Key::K, shift))
        );
        assert_eq!(shortcut_of(&ev(Key::ShiftLeft, shift)), None);
    }
}
