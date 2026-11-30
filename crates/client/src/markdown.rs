//! An answer's Markdown as the text it reads as, for copying without the
//! markup.

use markdown::mdast::Node;
use markdown::{ParseOptions, to_mdast};

/// `source` without its Markdown markup: blocks a blank line apart, list
/// items one a line under their marker, a table's cells a tab apart, and
/// links as their text. Source that does not parse is given back as it is.
pub fn plain_text(source: &str) -> String {
    match to_mdast(source, &ParseOptions::gfm()) {
        Ok(root) => {
            let mut out = String::new();
            blocks(root.children().map_or(&[][..], Vec::as_slice), "", &mut out);
            out
        }
        Err(_) => source.to_owned(),
    }
}

/// Writes `nodes`, flow content, a blank line apart, each line after the
/// first of a block starting with `indent`.
fn blocks(nodes: &[Node], indent: &str, out: &mut String) {
    let mut first = true;
    for node in nodes {
        let mut text = String::new();
        block(node, indent, &mut text);
        if text.is_empty() {
            continue;
        }
        if !first {
            out.push_str("\n\n");
            out.push_str(indent);
        }
        first = false;
        out.push_str(&text);
    }
}

fn block(node: &Node, indent: &str, out: &mut String) {
    match node {
        Node::Paragraph(paragraph) => inline(&paragraph.children, out),
        Node::Heading(heading) => inline(&heading.children, out),
        Node::Code(code) => push_lines(&code.value, indent, out),
        Node::Math(math) => push_lines(&math.value, indent, out),
        Node::Html(html) => push_lines(&html.value, indent, out),
        Node::Blockquote(quote) => blocks(&quote.children, indent, out),
        Node::List(list) => {
            let mut number = list.start.unwrap_or(1);
            for (index, item) in list.children.iter().enumerate() {
                let Node::ListItem(item) = item else { continue };
                if index > 0 {
                    out.push('\n');
                    out.push_str(indent);
                }
                let marker = if list.ordered {
                    let marker = format!("{number}. ");
                    number += 1;
                    marker
                } else {
                    "- ".to_owned()
                };
                out.push_str(&marker);
                match item.checked {
                    Some(true) => out.push_str("[x] "),
                    Some(false) => out.push_str("[ ] "),
                    None => {}
                }
                let inner = format!("{indent}{}", " ".repeat(marker.len()));
                list_item(&item.children, &inner, out);
            }
        }
        Node::Table(table) => {
            for (index, row) in table.children.iter().enumerate() {
                let Node::TableRow(row) = row else { continue };
                if index > 0 {
                    out.push('\n');
                    out.push_str(indent);
                }
                let cells: Vec<String> = row
                    .children
                    .iter()
                    .map(|cell| {
                        let mut text = String::new();
                        if let Some(children) = cell.children() {
                            inline(children, &mut text);
                        }
                        text
                    })
                    .collect();
                out.push_str(&cells.join("\t"));
            }
        }
        // A rule, a definition or front matter reads as nothing.
        _ => {}
    }
}

/// A list item's blocks, one line apart rather than a blank one, so a
/// tight list stays tight.
fn list_item(nodes: &[Node], indent: &str, out: &mut String) {
    for (index, node) in nodes.iter().enumerate() {
        if index > 0 {
            out.push('\n');
            out.push_str(indent);
        }
        block(node, indent, out);
    }
}

fn inline(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(&text.value),
            Node::InlineCode(code) => out.push_str(&code.value),
            Node::InlineMath(math) => out.push_str(&math.value),
            Node::Html(html) => out.push_str(&html.value),
            Node::Break(_) => out.push('\n'),
            Node::Image(image) => out.push_str(&image.alt),
            Node::ImageReference(image) => out.push_str(&image.alt),
            other => {
                if let Some(children) = other.children() {
                    inline(children, out);
                }
            }
        }
    }
}

fn push_lines(text: &str, indent: &str, out: &mut String) {
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            out.push('\n');
            out.push_str(indent);
        }
        out.push_str(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_markup_is_dropped() {
        assert_eq!(
            plain_text("Run **`cargo test`** and see [the docs](https://example.com)."),
            "Run cargo test and see the docs."
        );
    }

    #[test]
    fn blocks_are_a_blank_line_apart() {
        assert_eq!(
            plain_text("# Title\n\nSome *text*.\n\n```rust\nfn main() {}\n```"),
            "Title\n\nSome text.\n\nfn main() {}"
        );
    }

    #[test]
    fn lists_keep_their_markers_one_item_a_line() {
        assert_eq!(
            plain_text("- one\n- two\n  - nested\n\n3. three\n4. four\n\n- [x] done"),
            "- one\n- two\n  - nested\n\n3. three\n4. four\n\n- [x] done"
        );
    }

    #[test]
    fn a_table_s_cells_are_a_tab_apart() {
        assert_eq!(
            plain_text("| a | b |\n| - | - |\n| 1 | **2** |"),
            "a\tb\n1\t2"
        );
    }
}
