//! A Linux desktop app's launcher entry, as the freedesktop.org desktop
//! entry specification writes it, and the shared-mime-info package naming
//! the kinds of file it opens that the system may not know.

use crate::Links;
use crate::xml::escape;

/// The `.desktop` file of the app `name` that runs `exec` with the icon
/// `icon`, in the directory it is unpacked in, and handles the URLs of the
/// schemes of `links` and the files of its document types: each passed as
/// the program's argument.
pub fn desktop_entry(name: &str, exec: &str, icon: Option<&str>, links: &Links) -> String {
    let field = if !links.documents.is_empty() {
        " %U"
    } else if !links.schemes.is_empty() {
        " %u"
    } else {
        ""
    };
    let mut entry = format!(
        "[Desktop Entry]\nType=Application\nVersion=1.5\nName={}\nExec={}{field}\n\
         Terminal=false\n",
        value(name),
        exec_quoted(exec)
    );
    if let Some(icon) = icon {
        entry.push_str(&format!("Icon={}\n", value(icon)));
    }
    entry.push_str("Categories=Utility;\n");
    let mut types: Vec<String> = links
        .schemes
        .iter()
        .map(|scheme| format!("x-scheme-handler/{scheme}"))
        .collect();
    for mime in links.documents.iter().flat_map(|doc| doc.mime_types()) {
        if !types.contains(&mime) {
            types.push(mime);
        }
    }
    if !types.is_empty() {
        entry.push_str("MimeType=");
        for mime in types {
            entry.push_str(&value(&mime));
            entry.push(';');
        }
        entry.push('\n');
    }
    if !links.shortcuts.is_empty() {
        entry.push_str("Actions=");
        for shortcut in &links.shortcuts {
            entry.push_str(&shortcut.id);
            entry.push(';');
        }
        entry.push('\n');
        // Each action starts the program for its shortcut, which the
        // running instance takes when there is one.
        for shortcut in &links.shortcuts {
            entry.push_str(&format!(
                "\n[Desktop Action {id}]\nName={}\nExec={} --viso-shortcut={id}\n",
                value(&shortcut.title),
                exec_quoted(exec),
                id = shortcut.id,
            ));
        }
    }
    entry
}

/// The shared-mime-info package, for `~/.local/share/mime/packages/`, that
/// names each extension of `links`' document types the system may not
/// know, under the type's first MIME type; `None` when there is none.
pub fn mime_package(links: &Links) -> Option<String> {
    let mut types = String::new();
    for doc in &links.documents {
        let globs: Vec<&str> = doc.unknown_extensions().collect();
        if globs.is_empty() {
            continue;
        }
        types.push_str(&format!(
            "  <mime-type type=\"{}\">\n    <comment>{}</comment>\n",
            escape(&doc.mime_types()[0], true),
            escape(&doc.name, false)
        ));
        for ext in globs {
            types.push_str(&format!(
                "    <glob pattern=\"*.{}\"/>\n",
                escape(ext, true)
            ));
        }
        types.push_str("  </mime-type>\n");
    }
    (!types.is_empty()).then(|| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n\
             {types}</mime-info>\n"
        )
    })
}

/// A string value: no line breaks, `\` escaped.
fn value(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// The program of an `Exec` key, quoted when it has a reserved character.
fn exec_quoted(program: &str) -> String {
    let reserved = |c: char| " \t\n\"'\\><~|&;$*?#()`".contains(c);
    if program.contains(reserved) {
        // Escaped for the quotes, then again as any string value is.
        let inner = program
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('`', "\\`")
            .replace('$', "\\$");
        value(&format!("\"{inner}\""))
    } else {
        value(program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_names_the_app_its_program_and_icon() {
        let none = Links::default();
        let entry = desktop_entry("Notes", "notes", Some("notes"), &none);
        assert!(entry.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(entry.contains("\nName=Notes\nExec=notes\n"));
        assert!(entry.contains("\nIcon=notes\n"));
        assert!(!entry.contains("MimeType"));
        assert!(!desktop_entry("A", "a", None, &none).contains("Icon="));
        assert!(desktop_entry("A", "my app", None, &none).contains("Exec=\"my app\"\n"));
    }

    #[test]
    fn each_shortcut_is_an_action_starting_the_program_for_it() {
        let links = Links {
            shortcuts: vec![
                crate::Shortcut {
                    id: "compose".into(),
                    title: "New Message".into(),
                    subtitle: Some("Unused here".into()),
                },
                crate::Shortcut {
                    id: "inbox".into(),
                    title: "Inbox".into(),
                    subtitle: None,
                },
            ],
            ..Links::default()
        };
        let entry = desktop_entry("Mail", "my mail", None, &links);
        assert!(entry.contains("\nExec=\"my mail\"\n"), "{entry}");
        assert!(
            entry.ends_with(
                "\nActions=compose;inbox;\n\
                 \n[Desktop Action compose]\nName=New Message\nExec=\"my mail\" --viso-shortcut=compose\n\
                 \n[Desktop Action inbox]\nName=Inbox\nExec=\"my mail\" --viso-shortcut=inbox\n"
            ),
            "{entry}"
        );
    }

    #[test]
    fn the_entry_hands_the_app_the_urls_of_its_schemes() {
        let schemes = Links {
            schemes: vec!["notes".to_owned(), "x-notes".to_owned()],
            ..Links::default()
        };
        let entry = desktop_entry("Notes", "notes", None, &schemes);
        assert!(entry.contains("\nExec=notes %u\n"), "{entry}");
        assert!(entry.ends_with("\nMimeType=x-scheme-handler/notes;x-scheme-handler/x-notes;\n"));
        let spaced = desktop_entry("A", "my app", None, &schemes);
        assert!(spaced.contains("\nExec=\"my app\" %u\n"));
    }

    #[test]
    fn the_entry_takes_files_of_its_document_types_and_names_the_unknown_ones() {
        let doc = |name: &str, exts: &[&str], mime: &[&str], owned| crate::Document {
            name: name.into(),
            extensions: exts.iter().map(|e| (*e).into()).collect(),
            mime: mime.iter().map(|m| (*m).into()).collect(),
            editor: true,
            owned,
        };
        let links = Links {
            schemes: vec!["notes".to_owned()],
            documents: vec![
                doc("Notes <1>", &["note", "notes"], &[], true),
                doc("Markdown", &["md", "markdown"], &[], false),
                doc("Text", &["txt"], &["text/plain"], false),
            ],
            ..Links::default()
        };
        let entry = desktop_entry("Notes", "notes", None, &links);
        assert!(entry.contains("\nExec=notes %U\n"), "{entry}");
        assert!(entry.ends_with(
            "\nMimeType=x-scheme-handler/notes;application/x-note;text/markdown;text/plain;\n"
        ));
        assert_eq!(
            mime_package(&links).unwrap(),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">
  <mime-type type=\"application/x-note\">
    <comment>Notes &lt;1&gt;</comment>
    <glob pattern=\"*.note\"/>
    <glob pattern=\"*.notes\"/>
  </mime-type>
</mime-info>
"
        );
        assert_eq!(mime_package(&Links::default()), None);
    }
}
