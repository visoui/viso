//! The languages the editor knows, and how a file's language is told.
//!
//! Each is a [`Lang`], a [`Language`] lexing a line at a time from the
//! state the line before ended in, so an edit re-lexes only from the line
//! it changed until a line ends as it did before. Most C-like languages
//! share one lexer read from a table; the others — Markdown, HTML and XML,
//! CSS, YAML, TOML, INI, shell, patches — have lexers of their own, and the
//! markup ones lex the code they hold in its own language.
//!
//! A file's language is told by its name ([`Lang::from_path`]): its
//! extension, or a whole name like `Makefile` or `Cargo.lock`; failing that
//! by its first line ([`Lang::from_first_line`]): a `#!` interpreter, an
//! XML declaration, a doctype.

mod config;
mod css;
mod family;
mod html;
mod markdown;
mod shell;
mod specs;
#[cfg(feature = "vs")]
pub mod vs;
mod words;
mod yaml;

use std::rc::Rc;

use crate::highlight::{Language, PlainText, Token};

/// A language the editor highlights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    C,
    Cpp,
    CSharp,
    Java,
    Kotlin,
    Swift,
    Go,
    Dart,
    Zig,
    JavaScript,
    Jsx,
    TypeScript,
    Tsx,
    Python,
    Ruby,
    Lua,
    Sql,
    Json,
    Toml,
    Ini,
    Yaml,
    Markdown,
    Html,
    Xml,
    Css,
    Scss,
    Shell,
    Glsl,
    Hlsl,
    Wgsl,
    Metal,
    Protobuf,
    Diff,
    /// Viso's own `.vs`, by the compiler's tokenizer (plain text without
    /// the `vs` feature).
    Vs,
}

/// Every language's names: its display name, then the names a Markdown
/// fence or a caller may give it.
const NAMES: &[(Lang, &[&str])] = &[
    (Lang::Rust, &["Rust", "rust", "rs"]),
    (Lang::C, &["C", "c", "h"]),
    (
        Lang::Cpp,
        &[
            "C++",
            "cpp",
            "c++",
            "cxx",
            "cc",
            "hpp",
            "objc",
            "objective-c",
            "objcpp",
        ],
    ),
    (Lang::CSharp, &["C#", "csharp", "cs", "c#"]),
    (Lang::Java, &["Java", "java"]),
    (Lang::Kotlin, &["Kotlin", "kotlin", "kt", "kts"]),
    (Lang::Swift, &["Swift", "swift"]),
    (Lang::Go, &["Go", "go", "golang"]),
    (Lang::Dart, &["Dart", "dart"]),
    (Lang::Zig, &["Zig", "zig"]),
    (
        Lang::JavaScript,
        &["JavaScript", "javascript", "js", "mjs", "cjs", "node"],
    ),
    (Lang::Jsx, &["JavaScript JSX", "jsx"]),
    (
        Lang::TypeScript,
        &["TypeScript", "typescript", "ts", "mts", "cts"],
    ),
    (Lang::Tsx, &["TypeScript JSX", "tsx"]),
    (Lang::Python, &["Python", "python", "py", "python3", "py3"]),
    (Lang::Ruby, &["Ruby", "ruby", "rb"]),
    (Lang::Lua, &["Lua", "lua"]),
    (
        Lang::Sql,
        &[
            "SQL",
            "sql",
            "postgres",
            "postgresql",
            "mysql",
            "sqlite",
            "plsql",
        ],
    ),
    (Lang::Json, &["JSON", "json", "jsonc", "json5"]),
    (Lang::Toml, &["TOML", "toml"]),
    (
        Lang::Ini,
        &["INI", "ini", "cfg", "conf", "properties", "editorconfig"],
    ),
    (Lang::Yaml, &["YAML", "yaml", "yml"]),
    (Lang::Markdown, &["Markdown", "markdown", "md"]),
    (
        Lang::Html,
        &["HTML", "html", "htm", "xhtml", "vue", "svelte"],
    ),
    (Lang::Xml, &["XML", "xml", "svg", "plist", "xsd", "xsl"]),
    (Lang::Css, &["CSS", "css"]),
    (Lang::Scss, &["SCSS", "scss", "sass", "less"]),
    (
        Lang::Shell,
        &[
            "Shell",
            "sh",
            "shell",
            "bash",
            "zsh",
            "fish",
            "ksh",
            "console",
            "shellscript",
        ],
    ),
    (
        Lang::Glsl,
        &[
            "GLSL", "glsl", "vert", "frag", "comp", "geom", "tesc", "tese",
        ],
    ),
    (Lang::Hlsl, &["HLSL", "hlsl", "fx"]),
    (Lang::Wgsl, &["WGSL", "wgsl"]),
    (Lang::Metal, &["Metal", "metal", "msl"]),
    (Lang::Protobuf, &["Protocol Buffers", "proto", "protobuf"]),
    (Lang::Diff, &["Diff", "diff", "patch"]),
    (Lang::Vs, &["Viso", "vs", "viso"]),
];

/// Extensions past the names, and whole file names.
const EXTENSIONS: &[(&str, Lang)] = &[
    ("rs", Lang::Rust),
    ("c", Lang::C),
    ("h", Lang::C),
    ("cpp", Lang::Cpp),
    ("cc", Lang::Cpp),
    ("cxx", Lang::Cpp),
    ("c++", Lang::Cpp),
    ("hpp", Lang::Cpp),
    ("hh", Lang::Cpp),
    ("hxx", Lang::Cpp),
    ("ipp", Lang::Cpp),
    ("inl", Lang::Cpp),
    ("m", Lang::C),
    ("mm", Lang::Cpp),
    ("cu", Lang::Cpp),
    ("cs", Lang::CSharp),
    ("java", Lang::Java),
    ("kt", Lang::Kotlin),
    ("kts", Lang::Kotlin),
    ("swift", Lang::Swift),
    ("go", Lang::Go),
    ("dart", Lang::Dart),
    ("zig", Lang::Zig),
    ("js", Lang::JavaScript),
    ("mjs", Lang::JavaScript),
    ("cjs", Lang::JavaScript),
    ("jsx", Lang::Jsx),
    ("ts", Lang::TypeScript),
    ("mts", Lang::TypeScript),
    ("cts", Lang::TypeScript),
    ("tsx", Lang::Tsx),
    ("py", Lang::Python),
    ("pyi", Lang::Python),
    ("pyw", Lang::Python),
    ("rb", Lang::Ruby),
    ("rake", Lang::Ruby),
    ("gemspec", Lang::Ruby),
    ("lua", Lang::Lua),
    ("sql", Lang::Sql),
    ("json", Lang::Json),
    ("jsonc", Lang::Json),
    ("json5", Lang::Json),
    ("geojson", Lang::Json),
    ("webmanifest", Lang::Json),
    ("toml", Lang::Toml),
    ("lock", Lang::Toml),
    ("ini", Lang::Ini),
    ("cfg", Lang::Ini),
    ("conf", Lang::Ini),
    ("properties", Lang::Ini),
    ("editorconfig", Lang::Ini),
    ("gitconfig", Lang::Ini),
    ("yaml", Lang::Yaml),
    ("yml", Lang::Yaml),
    ("md", Lang::Markdown),
    ("markdown", Lang::Markdown),
    ("mdx", Lang::Markdown),
    ("html", Lang::Html),
    ("htm", Lang::Html),
    ("xhtml", Lang::Html),
    ("vue", Lang::Html),
    ("svelte", Lang::Html),
    ("xml", Lang::Xml),
    ("svg", Lang::Xml),
    ("plist", Lang::Xml),
    ("xsd", Lang::Xml),
    ("xsl", Lang::Xml),
    ("xslt", Lang::Xml),
    ("csproj", Lang::Xml),
    ("vcxproj", Lang::Xml),
    ("storyboard", Lang::Xml),
    ("xib", Lang::Xml),
    ("css", Lang::Css),
    ("scss", Lang::Scss),
    ("sass", Lang::Scss),
    ("less", Lang::Scss),
    ("sh", Lang::Shell),
    ("bash", Lang::Shell),
    ("zsh", Lang::Shell),
    ("ksh", Lang::Shell),
    ("fish", Lang::Shell),
    ("command", Lang::Shell),
    ("glsl", Lang::Glsl),
    ("vert", Lang::Glsl),
    ("frag", Lang::Glsl),
    ("comp", Lang::Glsl),
    ("geom", Lang::Glsl),
    ("tesc", Lang::Glsl),
    ("tese", Lang::Glsl),
    ("vsh", Lang::Glsl),
    ("fsh", Lang::Glsl),
    ("hlsl", Lang::Hlsl),
    ("hlsli", Lang::Hlsl),
    ("fx", Lang::Hlsl),
    ("wgsl", Lang::Wgsl),
    ("metal", Lang::Metal),
    ("proto", Lang::Protobuf),
    ("diff", Lang::Diff),
    ("patch", Lang::Diff),
    ("rej", Lang::Diff),
    ("vs", Lang::Vs),
];

/// Whole file names.
const FILE_NAMES: &[(&str, Lang)] = &[
    ("Cargo.lock", Lang::Toml),
    ("Pipfile", Lang::Toml),
    ("Gemfile", Lang::Ruby),
    ("Rakefile", Lang::Ruby),
    ("Podfile", Lang::Ruby),
    ("Vagrantfile", Lang::Ruby),
    (".bashrc", Lang::Shell),
    (".bash_profile", Lang::Shell),
    (".zshrc", Lang::Shell),
    (".zprofile", Lang::Shell),
    (".profile", Lang::Shell),
    (".envrc", Lang::Shell),
    ("PKGBUILD", Lang::Shell),
    (".gitconfig", Lang::Ini),
    (".gitmodules", Lang::Ini),
    (".editorconfig", Lang::Ini),
    (".npmrc", Lang::Ini),
    (".babelrc", Lang::Json),
    (".eslintrc", Lang::Json),
    ("tsconfig.json", Lang::Json),
    ("CMakeLists.txt", Lang::Shell),
];

impl Lang {
    /// Every language, in index order.
    pub const ALL: [Lang; 35] = [
        Lang::Rust,
        Lang::C,
        Lang::Cpp,
        Lang::CSharp,
        Lang::Java,
        Lang::Kotlin,
        Lang::Swift,
        Lang::Go,
        Lang::Dart,
        Lang::Zig,
        Lang::JavaScript,
        Lang::Jsx,
        Lang::TypeScript,
        Lang::Tsx,
        Lang::Python,
        Lang::Ruby,
        Lang::Lua,
        Lang::Sql,
        Lang::Json,
        Lang::Toml,
        Lang::Ini,
        Lang::Yaml,
        Lang::Markdown,
        Lang::Html,
        Lang::Xml,
        Lang::Css,
        Lang::Scss,
        Lang::Shell,
        Lang::Glsl,
        Lang::Hlsl,
        Lang::Wgsl,
        Lang::Metal,
        Lang::Protobuf,
        Lang::Diff,
        Lang::Vs,
    ];

    /// Its place in [`Lang::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    /// The language at `index` of [`Lang::ALL`].
    pub fn from_index(index: usize) -> Option<Lang> {
        Lang::ALL.get(index).copied()
    }

    /// Its display name.
    pub fn display_name(self) -> &'static str {
        NAMES[self.index()].1[0]
    }

    /// The language named `name`, as a Markdown fence names it: `rust`,
    /// `js`, `C++`, in any case.
    pub fn from_name(name: &str) -> Option<Lang> {
        if name.is_empty() {
            return None;
        }
        NAMES
            .iter()
            .find(|(_, names)| names.iter().any(|n| n.eq_ignore_ascii_case(name)))
            .map(|(l, _)| *l)
    }

    /// The language of a file at `path`, by its name or its extension.
    pub fn from_path(path: &str) -> Option<Lang> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        if let Some((_, l)) = FILE_NAMES.iter().find(|(n, _)| *n == name) {
            return Some(*l);
        }
        let lower = name.to_ascii_lowercase();
        if lower == "makefile" || lower == "gnumakefile" || lower == "dockerfile" {
            return Some(Lang::Shell);
        }
        let (_, ext) = name.rsplit_once('.')?;
        let ext = ext.to_ascii_lowercase();
        EXTENSIONS.iter().find(|(e, _)| *e == ext).map(|(_, l)| *l)
    }

    /// The language a file's first line says it is in: a `#!` line's
    /// interpreter, an XML declaration, a doctype.
    pub fn from_first_line(line: &str) -> Option<Lang> {
        let line = line.trim_start_matches('\u{feff}');
        if let Some(rest) = line.strip_prefix("#!") {
            let mut words = rest.split_whitespace();
            let mut program = words.next()?.rsplit('/').next()?;
            if program == "env" {
                program = words.find(|w| !w.starts_with('-'))?;
            }
            let program = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
            return match program {
                "sh" | "bash" | "zsh" | "ksh" | "dash" | "ash" | "fish" => Some(Lang::Shell),
                "python" | "pypy" => Some(Lang::Python),
                "node" | "deno" | "bun" => Some(Lang::JavaScript),
                "ts-node" => Some(Lang::TypeScript),
                "ruby" => Some(Lang::Ruby),
                "lua" | "luajit" => Some(Lang::Lua),
                "swift" => Some(Lang::Swift),
                "kotlin" => Some(Lang::Kotlin),
                "dart" => Some(Lang::Dart),
                "rust-script" | "cargo" => Some(Lang::Rust),
                _ => None,
            };
        }
        let t = line.trim_start();
        if t.starts_with("<?xml") {
            return Some(Lang::Xml);
        }
        if t.len() >= 9 && t[..9].eq_ignore_ascii_case("<!doctype") {
            return Some(Lang::Html);
        }
        None
    }

    /// The language of a file at `path` holding `text`: by its name, else
    /// by its first line.
    pub fn detect(path: &str, text: &str) -> Option<Lang> {
        Lang::from_path(path).or_else(|| Lang::from_first_line(text.lines().next().unwrap_or("")))
    }

    /// Lexes `line` from `state` into `out`; returns the state its end is
    /// in.
    pub(crate) fn lex_line(self, state: u32, line: &str, out: &mut Vec<Token>) -> u32 {
        use family::lex as f;
        match self {
            Lang::Rust => f(&specs::RUST, state, line, out),
            Lang::C => f(&specs::C, state, line, out),
            Lang::Cpp => f(&specs::CPP, state, line, out),
            Lang::CSharp => f(&specs::CSHARP, state, line, out),
            Lang::Java => f(&specs::JAVA, state, line, out),
            Lang::Kotlin => f(&specs::KOTLIN, state, line, out),
            Lang::Swift => f(&specs::SWIFT, state, line, out),
            Lang::Go => f(&specs::GO, state, line, out),
            Lang::Dart => f(&specs::DART, state, line, out),
            Lang::Zig => f(&specs::ZIG, state, line, out),
            Lang::JavaScript => f(&specs::JAVASCRIPT, state, line, out),
            Lang::Jsx => f(&specs::JSX, state, line, out),
            Lang::TypeScript => f(&specs::TYPESCRIPT, state, line, out),
            Lang::Tsx => f(&specs::TSX, state, line, out),
            Lang::Python => f(&specs::PYTHON, state, line, out),
            Lang::Ruby => f(&specs::RUBY, state, line, out),
            Lang::Lua => f(&specs::LUA, state, line, out),
            Lang::Sql => f(&specs::SQL, state, line, out),
            Lang::Json => f(&specs::JSON, state, line, out),
            Lang::Glsl => f(&specs::GLSL, state, line, out),
            Lang::Hlsl => f(&specs::HLSL, state, line, out),
            Lang::Wgsl => f(&specs::WGSL, state, line, out),
            Lang::Metal => f(&specs::METAL, state, line, out),
            Lang::Protobuf => f(&specs::PROTOBUF, state, line, out),
            Lang::Toml => config::toml(state, line, out),
            Lang::Ini => config::ini(state, line, out),
            Lang::Diff => config::patch(state, line, out),
            Lang::Yaml => yaml::lex(state, line, out),
            Lang::Markdown => markdown::lex(state, line, out),
            Lang::Html => html::lex(state, line, out, false),
            Lang::Xml => html::lex(state, line, out, true),
            Lang::Css => css::lex(state, line, out, false),
            Lang::Scss => css::lex(state, line, out, true),
            Lang::Shell => shell::lex(state, line, out),
            #[cfg(feature = "vs")]
            Lang::Vs => vs::Vs.line(state, line, out),
            #[cfg(not(feature = "vs"))]
            Lang::Vs => 0,
        }
    }
}

impl Language for Lang {
    fn name(&self) -> &str {
        self.display_name()
    }

    fn line(&self, state: u32, line: &str, out: &mut Vec<Token>) -> u32 {
        self.lex_line(state, line, out)
    }

    fn line_comment(&self) -> Option<&str> {
        match self {
            Lang::Python | Lang::Ruby | Lang::Toml | Lang::Yaml | Lang::Shell | Lang::Ini => {
                Some("#")
            }
            Lang::Lua | Lang::Sql => Some("--"),
            Lang::Markdown | Lang::Html | Lang::Xml | Lang::Css | Lang::Diff => None,
            _ => Some("//"),
        }
    }

    fn auto_pairs(&self) -> &[(char, char)] {
        const C: &[(char, char)] = &[('(', ')'), ('[', ']'), ('{', '}'), ('"', '"')];
        const QUOTES: &[(char, char)] =
            &[('(', ')'), ('[', ']'), ('{', '}'), ('"', '"'), ('\'', '\'')];
        const TICKS: &[(char, char)] = &[
            ('(', ')'),
            ('[', ']'),
            ('{', '}'),
            ('"', '"'),
            ('\'', '\''),
            ('`', '`'),
        ];
        const MARKUP: &[(char, char)] =
            &[('(', ')'), ('[', ']'), ('{', '}'), ('"', '"'), ('`', '`')];
        match self {
            Lang::JavaScript
            | Lang::Jsx
            | Lang::TypeScript
            | Lang::Tsx
            | Lang::Go
            | Lang::Shell
            | Lang::Kotlin
            | Lang::Sql => TICKS,
            Lang::Python
            | Lang::Ruby
            | Lang::Lua
            | Lang::Dart
            | Lang::Json
            | Lang::Toml
            | Lang::Yaml
            | Lang::Css
            | Lang::Scss
            | Lang::Html
            | Lang::Xml
            | Lang::Protobuf => QUOTES,
            Lang::Markdown => MARKUP,
            Lang::Diff => &[],
            _ => C,
        }
    }

    fn indents_after(&self, line: &str) -> bool {
        let t = line.trim_end();
        match self {
            Lang::Python | Lang::Yaml => t.ends_with(':') || t.ends_with('{') || t.ends_with('['),
            Lang::Lua | Lang::Ruby => {
                t.ends_with("then")
                    || t.ends_with("do")
                    || t.ends_with('{')
                    || t.trim_start().starts_with("function")
                    || t.trim_start().starts_with("def ")
            }
            Lang::Diff | Lang::Markdown => false,
            _ => t.ends_with('{') || t.ends_with('(') || t.ends_with('['),
        }
    }
}

/// The language a file at `path` is in, by its name: plain text for one
/// the editor does not know.
pub fn for_path(path: &str) -> Rc<dyn Language> {
    match Lang::from_path(path) {
        #[cfg(feature = "vs")]
        Some(Lang::Vs) => Rc::new(vs::Vs),
        Some(l) => Rc::new(l),
        None => Rc::new(PlainText),
    }
}

/// The language of a file at `path` holding `text`, by its name or else its
/// first line: plain text for one the editor does not know.
pub fn detect(path: &str, text: &str) -> Rc<dyn Language> {
    match Lang::detect(path, text) {
        #[cfg(feature = "vs")]
        Some(Lang::Vs) => Rc::new(vs::Vs),
        Some(l) => Rc::new(l),
        None => Rc::new(PlainText),
    }
}
