//! Supported profile links found in free-form artist descriptions.

use std::collections::HashSet;

use super::watch::Feed;

/// A canonical watched-feed URL discovered in an artist description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DescriptionLink {
    pub url: String,
    pub source: &'static str,
}

/// Find supported profile links in a source or curated description. Absolute
/// HTTP(S) URLs, `www.` links and bare known profile hosts are considered, and
/// only links that the watch feed parser understands become suggestions. A
/// post, artwork or arbitrary web page is not a feed.
pub(crate) fn in_description(text: &str) -> Vec<DescriptionLink> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for raw in url_candidates(text) {
        let url = if raw.starts_with("http://") || raw.starts_with("https://") {
            raw
        } else {
            format!("https://{raw}")
        };
        let Ok(feed) = Feed::parse(&url) else {
            continue;
        };
        if seen.insert(feed.url.clone()) {
            let source = feed.source();
            links.push(DescriptionLink {
                url: feed.url,
                source,
            });
        }
    }
    links
}

fn url_candidates(text: &str) -> Vec<String> {
    // HTML anchors keep their URL in the href attribute, so scanning the raw
    // string catches both plain descriptions and source-supplied markup.
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    const BARE_HOSTS: &[&str] = &[
        "pixiv.net/",
        "fanbox.cc/",
        "patreon.com/",
        "x.com/",
        "twitter.com/",
        "bsky.app/profile/",
        "danbooru.donmai.us/",
        "gelbooru.com/",
        "pawchive.pw/",
        "pawchive.st/",
    ];
    while index < bytes.len() {
        let rest = &bytes[index..];
        let boundary = index == 0 || (!is_link_char(bytes[index - 1]) && bytes[index - 1] != b'@');
        let prefix = if rest.starts_with(b"https://") {
            8
        } else if rest.starts_with(b"http://") {
            7
        } else if boundary && rest.starts_with(b"www.") {
            4
        } else if boundary
            && BARE_HOSTS
                .iter()
                .any(|host| rest.len() >= host.len() && rest[..host.len()] == *host.as_bytes())
        {
            0
        } else {
            index += 1;
            continue;
        };
        let start = index;
        let mut end = index + prefix;
        while end < bytes.len() && !is_stop(bytes[end]) {
            end += 1;
        }
        let mut candidate = &text[start..end];
        // Markdown, prose parentheses and full-width punctuation wrap links.
        while let Some(ch) = candidate.chars().next_back() {
            if matches!(
                ch,
                '.' | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | ')'
                    | ']'
                    | '}'
                    | '>'
                    | '"'
                    | '\''
                    | '。'
                    | '、'
                    | '）'
                    | '」'
                    | '』'
                    | '】'
            ) {
                candidate = &candidate[..candidate.len() - ch.len_utf8()];
            } else {
                break;
            }
        }
        let candidate =
            htmlescape::decode_html(candidate).unwrap_or_else(|_| candidate.to_string());
        found.push(candidate);
        index = end.max(index + prefix);
    }
    found
}

fn is_link_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'/' | b'-' | b'_' | b'~' | b'%')
}

fn is_stop(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'<' | b'>' | b'"' | b'\'' | b'`' | b'(' | b')' | b'[' | b']'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(text: &str) -> Vec<String> {
        in_description(text)
            .into_iter()
            .map(|link| link.url)
            .collect()
    }

    #[test]
    fn finds_canonical_profile_links_in_plain_markdown_and_html_descriptions() {
        assert_eq!(
            urls(
                "Pixiv: https://www.pixiv.net/en/users/12345/artworks?utm_source=bio\n\
                 [FANBOX](https://paper-bird.fanbox.cc/).\n\
                 X: www.x.com/Paper_Bird\n\
                 <a href=\"https://www.patreon.com/c/paper_bird\">support</a>"
            ),
            [
                "https://www.pixiv.net/users/12345/artworks",
                "https://paper-bird.fanbox.cc/posts",
                "https://x.com/paper_bird/media",
                "https://www.patreon.com/c/paper_bird/posts",
            ]
        );
        let links = in_description(
            "pixiv https://pixiv.net/users/7 and https://www.pixiv.net/users/7/artworks",
        );
        assert_eq!(links.len(), 1, "canonical duplicates collapse: {links:?}");
        assert_eq!(links[0].source, "pixiv");
    }

    #[test]
    fn ignores_posts_other_sites_and_unsafe_links() {
        assert!(
            urls(
                "Art: https://www.pixiv.net/artworks/12345\n\
             Post: https://x.com/artist/status/42\n\
             Store: https://example.com/shop\n\
             Mail: mailto:artist@example.com\n\
             Script: javascript:alert(1)\n\
             Login: https://user:secret@www.pixiv.net/users/9\n\
             Port: https://www.pixiv.net:8443/users/9"
            )
            .is_empty()
        );
    }

    #[test]
    fn trims_trailing_prose_and_html_entities() {
        assert_eq!(
            urls("https://www.pixiv.net/users/8）。 https://bsky.app/profile/artist.bsky.social."),
            [
                "https://www.pixiv.net/users/8/artworks",
                "https://bsky.app/profile/artist.bsky.social/media",
            ]
        );
        assert_eq!(
            urls("https://danbooru.donmai.us/posts?tags=artist%20blue_sky"),
            ["https://danbooru.donmai.us/posts?tags=artist+blue_sky"]
        );
        assert_eq!(
            urls("pixiv.net/users/5 and fanbox.cc/@bare and notx.com/ignored and example.com/x"),
            [
                "https://www.pixiv.net/users/5/artworks",
                "https://bare.fanbox.cc/posts",
            ]
        );
    }
}
