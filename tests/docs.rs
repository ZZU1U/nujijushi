//! Keeps the mdBook sources honest.
//!
//! `docs/` is both the site source and the repository documentation, so a page
//! that is missing from `SUMMARY.md` never gets published and a link to a
//! renamed page or heading silently breaks on GitHub Pages. This test walks the
//! markdown instead of trusting review.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs")
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read docs directory") {
        let path = entry.expect("read docs entry").path();
        if path.is_dir() {
            markdown_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
}

/// Page paths as written in `SUMMARY.md`, for example `using/captions.md`.
fn summary_pages(summary: &str) -> Vec<String> {
    links(summary)
        .into_iter()
        .map(|(target, _)| target)
        .filter(|target| target.ends_with(".md"))
        .collect()
}

/// Markdown links in `text`, as `(target, source_line)`, ignoring fenced and
/// inline code so that examples never count as real links.
fn links(text: &str) -> Vec<(String, usize)> {
    let mut found = Vec::new();
    for (index, line) in strip_code(text).lines().enumerate() {
        let mut rest = line;
        while let Some(start) = rest.find("](") {
            let after = &rest[start + 2..];
            let end = match after.find(')') {
                Some(end) => end,
                None => break,
            };
            found.push((after[..end].trim().to_owned(), index + 1));
            rest = &after[end + 1..];
        }
    }
    found
}

/// Removes fenced blocks and inline code spans, keeping line breaks so that
/// reported line numbers stay useful.
fn strip_code(text: &str) -> String {
    let mut out = String::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            out.push('\n');
            continue;
        }
        if fenced {
            out.push('\n');
            continue;
        }
        let mut in_span = false;
        for character in line.chars() {
            match character {
                '`' => in_span = !in_span,
                _ if in_span => {}
                _ => out.push(character),
            }
        }
        out.push('\n');
    }
    out
}

/// The GitHub/mdBook heading anchor for a heading line.
fn slug(heading: &str) -> String {
    // Markdown allows a closing run of `#` characters as decoration.
    let text = heading.trim().trim_start_matches('#').trim();
    let text = text.trim_end_matches('#').trim_end();
    let mut slug = String::new();
    for character in text.chars() {
        if character.is_alphanumeric() {
            slug.extend(character.to_lowercase());
        } else if character == ' ' || character == '-' {
            slug.push('-');
        } else if character == '_' {
            slug.push('_');
        }
    }
    slug
}

fn anchors(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter(|line| line.starts_with('#'))
        .map(slug)
        .collect()
}

#[test]
fn every_page_is_listed_and_every_link_resolves() {
    let docs = docs_dir();
    let summary_text =
        fs::read_to_string(docs.join("SUMMARY.md")).expect("docs/SUMMARY.md is missing");
    let listed: BTreeSet<String> = summary_pages(&summary_text).into_iter().collect();

    let mut files = Vec::new();
    markdown_files(&docs, &mut files);
    let pages: BTreeSet<String> = files
        .iter()
        .filter_map(|path| {
            path.strip_prefix(&docs)
                .ok()
                .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        })
        .filter(|relative| relative != "SUMMARY.md")
        .collect();

    let missing_from_summary: Vec<&String> = pages.difference(&listed).collect();
    assert!(
        missing_from_summary.is_empty(),
        "add these pages to docs/SUMMARY.md: {missing_from_summary:#?}"
    );

    for page in &listed {
        assert!(
            pages.contains(page),
            "docs/SUMMARY.md lists a page that does not exist: docs/{page}"
        );
    }

    let mut problems = Vec::new();
    for path in &files {
        let relative = path
            .strip_prefix(&docs)
            .expect("page inside docs")
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(path).expect("read page");
        for (target, line) in links(&text) {
            if target.starts_with("https://")
                || target.starts_with("http://")
                || target.starts_with("mailto:")
            {
                continue;
            }
            let (file, anchor) = match target.split_once('#') {
                Some((file, anchor)) => (file, Some(anchor)),
                None => (target.as_str(), None),
            };
            let resolved = if file.is_empty() {
                path.clone()
            } else {
                path.parent().expect("page directory").join(file)
            };
            if file.ends_with(".md") && !resolved.is_file() {
                problems.push(format!(
                    "docs/{relative}:{line} links to missing file {file}"
                ));
                continue;
            }
            let Some(anchor) = anchor else { continue };
            if !resolved.is_file() || !file.ends_with(".md") {
                continue;
            }
            let target_text = fs::read_to_string(&resolved).expect("read target page");
            if !anchors(&target_text).contains(anchor) {
                problems.push(format!(
                    "docs/{relative}:{line} links to missing heading #{anchor} in {file}"
                ));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "broken documentation links:\n{}",
        problems.join("\n")
    );
}
