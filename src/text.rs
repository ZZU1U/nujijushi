//! Readable plain text for descriptions some sources deliver as HTML.
//!
//! Pixiv and FANBOX return post bodies with `<br>` and `<a href>` markup while
//! Telegram wants text. Converting at the edge keeps stored descriptions as
//! close to the source as possible while every visible surface (cards, queue,
//! editor, captions) shows text a person can read.

/// Markers that mean a body arrived as HTML rather than as text somebody
/// typed. Deliberately narrow: an operator's literal `<script>` note, or a
/// mathematical `a < b`, must survive untouched.
pub fn looks_like_markup(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    ["<br", "<p>", "<p ", "</p>", "<div", "</div", "<a href"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Flatten HTML into text: block tags become newlines, other tags disappear,
/// entities are decoded, and runs of blank lines are squeezed.
pub fn plain(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            // an unfinished tag is literal text, not markup
            text.push_str(after);
            rest = "";
            break;
        };
        let tag = after[1..end].trim().to_ascii_lowercase();
        let name = tag
            .trim_start_matches('/')
            .split(|character: char| character.is_whitespace() || character == '/')
            .next()
            .unwrap_or("");
        let closing = tag.starts_with('/');
        if name == "br" || (closing && matches!(name, "p" | "div" | "li" | "tr")) {
            text.push('\n');
        }
        rest = &after[end + 1..];
    }
    text.push_str(rest);

    let decoded = htmlescape::decode_html(&text)
        .unwrap_or(text)
        .replace('\r', "")
        .replace('\u{a0}', " ");

    let mut lines: Vec<&str> = Vec::new();
    for line in decoded.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !lines.last().is_some_and(|last| last.trim().is_empty()) {
                lines.push("");
            }
        } else {
            lines.push(line);
        }
    }
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// `plain` when the body looks like source HTML, otherwise the original text.
pub fn plain_if_markup(raw: &str) -> String {
    if looks_like_markup(raw) {
        plain(raw)
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_and_entities_become_text() {
        assert_eq!(
            plain("line one<br />line two &amp; three"),
            "line one\nline two & three"
        );
        assert_eq!(plain("a<br>b<br/>c"), "a\nb\nc");
    }

    #[test]
    fn links_keep_their_label_and_lose_the_tag() {
        assert_eq!(
            plain(
                "FANBOX：<a href=\"https://x.test/p/1\" target=\"_blank\">https://x.test/p/1</a>"
            ),
            "FANBOX：https://x.test/p/1"
        );
    }

    #[test]
    fn paragraphs_and_lists_become_lines() {
        assert_eq!(
            plain("<p>first</p><p>second</p><div>third</div>"),
            "first\nsecond\nthird"
        );
    }

    #[test]
    fn blank_runs_and_nbsp_are_normalised() {
        assert_eq!(
            plain("one<br /><br /><br />two&nbsp;three"),
            "one\n\ntwo three"
        );
    }

    #[test]
    fn typed_text_is_left_alone() {
        let note = "A curated description & notes.\r\n\r\n</textarea><script>alert(1)</script>";
        assert!(!looks_like_markup(note));
        assert_eq!(plain_if_markup(note), note);
        assert_eq!(plain_if_markup("5 < 6 and a > b"), "5 < 6 and a > b");
    }

    #[test]
    fn a_cut_tag_is_literal_text() {
        assert_eq!(plain("one <br"), "one <br");
    }
}
