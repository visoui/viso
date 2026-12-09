//! An installed web app: the manifest a browser installs the site as, with
//! its icons and the kinds of file it opens (the File Handling API), which
//! reach the page through its `launchQueue`.

use std::path::Path;

use crate::{Document, io};

/// The manifest's file, beside the page.
pub const MANIFEST: &str = "manifest.webmanifest";

/// The sides of the icons written, the two a browser installs with.
pub const ICON_SIZES: [u32; 2] = [192, 512];

/// What the manifest says of the app.
#[derive(Debug, Clone)]
pub struct WebApp<'a> {
    /// The name a person sees.
    pub name: &'a str,
    /// Square PNGs by their side, [`ICON_SIZES`]; none without an icon.
    pub icons: Vec<(u32, Vec<u8>)>,
    /// The kinds of file it opens.
    pub documents: &'a [Document],
}

/// The icon of side `size`, as the manifest names it.
fn icon_file(size: u32) -> String {
    format!("icon-{size}.png")
}

/// The manifest of `app`.
pub fn manifest(app: &WebApp<'_>) -> String {
    let mut fields = vec![
        format!("\"name\": {}", json(app.name)),
        format!("\"short_name\": {}", json(app.name)),
        "\"start_url\": \"./\"".to_owned(),
        "\"scope\": \"./\"".to_owned(),
        "\"display\": \"standalone\"".to_owned(),
    ];
    if !app.icons.is_empty() {
        let icons: Vec<String> = app
            .icons
            .iter()
            .map(|(size, _)| {
                format!(
                    "{{ \"src\": {}, \"sizes\": \"{size}x{size}\", \"type\": \"image/png\" }}",
                    json(&icon_file(*size))
                )
            })
            .collect();
        fields.push(format!("\"icons\": [\n    {}\n  ]", icons.join(",\n    ")));
    }
    if !app.documents.is_empty() {
        let handlers: Vec<String> = app
            .documents
            .iter()
            .map(|doc| {
                let extensions: Vec<String> = doc
                    .extensions
                    .iter()
                    .map(|ext| json(&format!(".{ext}")))
                    .collect();
                let accept: Vec<String> = doc
                    .mime_types()
                    .iter()
                    .map(|mime| format!("{}: [{}]", json(mime), extensions.join(", ")))
                    .collect();
                format!(
                    "{{ \"action\": \"./\", \"name\": {}, \"accept\": {{ {} }} }}",
                    json(&doc.name),
                    accept.join(", ")
                )
            })
            .collect();
        fields.push(format!(
            "\"file_handlers\": [\n    {}\n  ]",
            handlers.join(",\n    ")
        ));
        // A file opened while the app runs goes to the window it has.
        fields.push("\"launch_handler\": { \"client_mode\": \"focus-existing\" }".to_owned());
    }
    format!("{{\n  {}\n}}\n", fields.join(",\n  "))
}

/// Writes `app`'s manifest and icons into `dir` and links the manifest
/// from its `index.html`.
pub fn write_app(dir: &Path, app: &WebApp<'_>) -> Result<(), String> {
    for (size, png) in &app.icons {
        let path = dir.join(icon_file(*size));
        io(&path, std::fs::write(&path, png))?;
    }
    let path = dir.join(MANIFEST);
    io(&path, std::fs::write(&path, manifest(app)))?;
    let index = dir.join("index.html");
    let page = io(&index, std::fs::read_to_string(&index))?;
    let link = format!("<link rel=\"manifest\" href=\"./{MANIFEST}\">\n</head>");
    let linked = page.replacen("</head>", &link, 1);
    if linked == page {
        return Err(format!(
            "{} has no `</head>` to link the manifest in",
            index.display()
        ));
    }
    io(&index, std::fs::write(&index, linked))
}

/// `text` as a JSON string.
fn json(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note() -> Document {
        Document {
            name: "Notes \"Document\"".to_owned(),
            extensions: vec!["visonote".to_owned()],
            mime: Vec::new(),
            editor: true,
            owned: true,
        }
    }

    #[test]
    fn the_manifest_names_the_app_its_icons_and_the_files_it_opens() {
        let documents = [note()];
        let app = WebApp {
            name: "Notes",
            icons: vec![(192, vec![1]), (512, vec![2])],
            documents: &documents,
        };
        let written = manifest(&app);
        assert!(written.contains("\"name\": \"Notes\""), "{written}");
        assert!(written.contains("\"display\": \"standalone\""));
        assert!(written.contains(
            "{ \"src\": \"icon-512.png\", \"sizes\": \"512x512\", \"type\": \"image/png\" }"
        ));
        assert!(
            written.contains(
                "{ \"action\": \"./\", \"name\": \"Notes \\\"Document\\\"\", \"accept\": \
                 { \"application/x-visonote\": [\".visonote\"] } }"
            ),
            "{written}"
        );
        assert!(written.contains("\"client_mode\": \"focus-existing\""));

        let plain = manifest(&WebApp {
            name: "Plain",
            icons: Vec::new(),
            documents: &[],
        });
        assert!(!plain.contains("icons") && !plain.contains("file_handlers"));
    }

    #[test]
    fn the_page_links_the_manifest_and_the_icons_lie_beside_it() {
        let dir = std::env::temp_dir().join(format!("viso-web-app-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<head>\n</head><body></body>").unwrap();
        let documents = [note()];
        let app = WebApp {
            name: "Notes",
            icons: vec![(192, vec![7])],
            documents: &documents,
        };
        write_app(&dir, &app).unwrap();
        let page = std::fs::read_to_string(dir.join("index.html")).unwrap();
        assert_eq!(
            page,
            "<head>\n<link rel=\"manifest\" href=\"./manifest.webmanifest\">\n</head><body></body>"
        );
        assert_eq!(std::fs::read(dir.join("icon-192.png")).unwrap(), [7]);
        assert!(dir.join(MANIFEST).is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
