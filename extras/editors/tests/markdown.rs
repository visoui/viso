//! Markdown read into blocks and written back: the supported subset round
//! trips unchanged, and an edit of the source reads again only the blocks
//! it touches.

use viso_editors::MarkdownSource;
use viso_editors::markdown::{list_numbers, parse, to_markdown};
use viso_editors::rich_text::{Block, BlockKind, Mark, MarkSpan};

/// Parses `src`, writes it back, and parses that again.
fn round_trip(src: &str) {
    let blocks = parse(src);
    let written = to_markdown(&blocks);
    assert_eq!(written, src, "written back from {blocks:#?}");
    let again = parse(&written);
    assert_eq!(strip(&again), strip(&blocks));
}

/// Blocks without their ids.
fn strip(blocks: &[Block]) -> Vec<(BlockKind, String, Vec<MarkSpan>)> {
    blocks
        .iter()
        .map(|b| (b.kind.clone(), b.text().to_owned(), b.marks().to_vec()))
        .collect()
}

#[test]
fn the_supported_subset_round_trips() {
    for src in [
        "# One\n\n## Two\n\n###### Six\n",
        "plain text\n",
        "a **bold** and *italic* and ~~gone~~ and `code` and <u>under</u>\n",
        "***both*** and **bold *nested* bold**\n",
        "[a link](https://example.com) and [**strong link**](https://x.y/z)\n",
        "<span style=\"color:#ff0000\">red</span> text\n",
        "- one\n- two\n    - nested\n        - deeper\n- three\n",
        "1. first\n2. second\n    1. inner\n3. third\n",
        "- [ ] todo\n- [x] done\n",
        "> a quote\n",
        "```rust\nfn main() {}\n\nlet x = 1;\n```\n",
        "````\nhas ``` inside\n````\n",
        "above\n\n---\n\nbelow\n",
        "escaped \\*stars\\* and \\_under\\_ and \\[brackets\\]\n",
        "\\# not a heading\n\n\\- not a list\n\n1\\. not numbered\n",
        "line one\nline two\n",
    ] {
        round_trip(src);
    }
}

#[test]
fn blocks_read_as_they_say() {
    let blocks = parse(
        "# T\n\ntext with **b**\n\n- a\n    - b\n\n3. c\n4. d\n\n- [x] t\n\n> q\n\n---\n\n```js\nx\n```\n",
    );
    let kinds: Vec<BlockKind> = blocks.iter().map(|b| b.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            BlockKind::Heading(1),
            BlockKind::Paragraph,
            BlockKind::Bullet { depth: 0 },
            BlockKind::Bullet { depth: 1 },
            BlockKind::Ordered { depth: 0, start: 3 },
            BlockKind::Ordered { depth: 0, start: 4 },
            BlockKind::Task {
                depth: 0,
                checked: true
            },
            BlockKind::Quote,
            BlockKind::Rule,
            BlockKind::Code {
                language: "js".into()
            },
        ]
    );
    assert_eq!(blocks[1].text(), "text with b");
    assert_eq!(blocks[1].marks(), &[MarkSpan::new(10..11, Mark::Bold)]);
    let numbers = list_numbers(&blocks);
    assert_eq!(&numbers[4..6], &[3, 4]);
}

#[test]
fn a_one_character_edit_in_a_thousand_blocks_reads_one_block_again() {
    let mut src = String::new();
    for i in 0..1000 {
        match i % 4 {
            0 => src.push_str(&format!("## Heading {i}\n\n")),
            1 => src.push_str(&format!("Paragraph {i} with **bold** text.\n\n")),
            2 => src.push_str(&format!("- item {i}\n- item {i}b\n\n")),
            _ => src.push_str(&format!("> quote {i}\n\n")),
        }
    }
    let (mut source, blocks) = MarkdownSource::parse(&src);
    assert_eq!(source.reparsed(), blocks.len());
    assert!(blocks.len() >= 1000);
    // One character typed in a paragraph in the middle.
    let at = src.find("Paragraph 501 ").expect("there") + "Paragraph 50".len();
    let reparse = source.edit(at..at, "7");
    assert!(
        source.reparsed() <= 3,
        "reparsed {} blocks",
        source.reparsed()
    );
    assert_eq!(reparse.removed, reparse.blocks.len());
    let mut edited = src.clone();
    edited.insert(at, '7');
    assert_eq!(source.text(), edited);
    // What it read is what a full parse reads there.
    let full = parse(&edited);
    let mut patched = blocks.clone();
    patched.splice(reparse.at..reparse.at + reparse.removed, reparse.blocks);
    assert_eq!(strip(&patched), strip(&full));
    // A heading made a line of the paragraph after it: the two are read
    // again as one, and no more.
    let from = edited.find("## Heading 600\n\n").expect("there");
    let range = from..from + "## Heading 600\n\n".len();
    let r = source.edit(range.clone(), "Heading 600\n");
    assert!(source.reparsed() <= 6, "reparsed {}", source.reparsed());
    assert_eq!(r.removed, r.blocks.len() + 1);
    edited.replace_range(range, "Heading 600\n");
    assert_eq!(source.text(), edited);
    assert_eq!(parse(&source.text()).len(), full.len() - 1);
}

#[test]
fn a_heading_typed_over_a_paragraph_is_read_again() {
    let (mut source, mut blocks) = MarkdownSource::parse("one\n\ntwo\n\nthree\n");
    let r = source.edit(5..5, "# ");
    blocks.splice(r.at..r.at + r.removed, r.blocks);
    assert_eq!(blocks[1].kind, BlockKind::Heading(1));
    assert_eq!(blocks[1].text(), "two");
    assert_eq!(source.text(), "one\n\n# two\n\nthree\n");
    assert_eq!(blocks.len(), 3);
}

#[test]
fn blocks_written_back_keep_the_rest_of_the_source() {
    let src = "#   Title\n\nSome text.\n\n* a\n* b\n";
    let (mut source, mut blocks) = MarkdownSource::parse(src);
    blocks[1] = Block::paragraph("Other text.");
    source.replace(
        &blocks,
        viso_editors::rich_text::Splice {
            at: 1,
            removed: 1,
            inserted: 1,
        },
    );
    // Only the edited block is written again; the rest of the source keeps
    // the way it was written.
    assert_eq!(source.text(), "#   Title\n\nOther text.\n\n* a\n* b\n");
}
