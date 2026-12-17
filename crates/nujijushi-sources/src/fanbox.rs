//! Parse pixivFANBOX posts for the native importer.
//!
//! FANBOX's Cloudflare edge rejects `rustls` and `requests` TLS fingerprints
//! when a `FANBOXSESSID` cookie is attached, so the transport lives in the app
//! (it shells out to `curl`, see `source::fanbox_native`). Everything that can
//! be tested without the network — URL shapes, the API JSON, media order and
//! the gallery-dl-shaped metadata — lives here.
//!
//! The metadata object deliberately mirrors what gallery-dl's FANBOX extractor
//! emits, so `source::normalize::from_gallery_metadata` applies the same rules
//! for dates, authors, ratings and tags on both paths.

use serde_json::Value;

pub const API_ORIGIN: &str = "https://api.fanbox.cc";
pub const WEB_ORIGIN: &str = "https://www.fanbox.cc";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("FANBOX returned invalid or incomplete post data")]
    InvalidResponse,
}

/// A creator's post identity, resolved from either supported URL shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRef {
    pub creator: String,
    pub id: String,
}

/// One downloadable item, in the order the post displays it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub url: String,
    pub extension: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The API's own file name for non-image attachments.
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Post {
    /// gallery-dl-compatible metadata (`category`, `id`, `creatorId`, ...).
    pub metadata: Value,
    pub media: Vec<Media>,
    pub restricted: bool,
}

/// Resolve `www.fanbox.cc/@creator/posts/ID` and `creator.fanbox.cc/posts/ID`.
pub fn post_ref(input: &str) -> Option<PostRef> {
    let url = url::Url::parse(input.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();

    let creator = if host == "fanbox.cc" || host == "www.fanbox.cc" {
        let account = segments.first()?.strip_prefix('@')?;
        if segments.len() != 3 || segments[1] != "posts" {
            return None;
        }
        account
    } else {
        let creator = host.strip_suffix(".fanbox.cc")?;
        if segments.len() != 2 || segments[0] != "posts" {
            return None;
        }
        creator
    };
    if !creator_id(creator) {
        return None;
    }

    let id = segments.last()?;
    if id.is_empty() || id.len() > 32 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(PostRef {
        creator: creator.to_ascii_lowercase(),
        id: id.to_string(),
    })
}

/// The canonical page for a post, as the extension and gallery-dl spell it.
pub fn post_url(creator: &str, id: &str) -> String {
    format!("https://{creator}.fanbox.cc/posts/{id}")
}

/// Same creator-name rules as `source::fanbox`, kept local so the crate has no
/// dependency on the app.
fn creator_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 63
        && !id.eq_ignore_ascii_case("www")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

/// Parse the body of `api.fanbox.cc/post.info`. Accepts the wrapper
/// (`{"body":{"post":{...}}}`), a `{"post":{...}}` object, or the post itself.
pub fn parse_post(value: &Value) -> Result<Post, Error> {
    let post = value
        .get("body")
        .and_then(|body| body.get("post"))
        .or_else(|| value.get("post"))
        .unwrap_or(value);
    let object = post.as_object().ok_or(Error::InvalidResponse)?;
    let id = post
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(Error::InvalidResponse)?;

    let restricted = post
        .get("isRestricted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let body = post.get("body").filter(|body| body.is_object());
    let media = body
        .map(|body| media_from_post(post, body))
        .unwrap_or_else(|| {
            // A restricted post still exposes its public cover.
            post.get("coverImageUrl")
                .and_then(Value::as_str)
                .and_then(|cover| item(strip_cover_size(cover), None, "jpg", true))
                .into_iter()
                .collect()
        });

    let mut metadata = object.clone();
    metadata.insert("category".into(), Value::String("fanbox".into()));
    metadata.insert("id".into(), Value::String(id.to_string()));
    metadata.insert("isCoverImage".into(), Value::Bool(false));
    if let Some(text) = body
        .and_then(|body| body.get("text"))
        .and_then(Value::as_str)
    {
        metadata.insert("text".into(), Value::String(text.to_string()));
    }
    if let Some(content) = body
        .and_then(|body| body.get("blocks"))
        .and_then(block_text)
    {
        metadata.insert("content".into(), Value::String(content));
    }

    Ok(Post {
        metadata: Value::Object(metadata),
        media,
        restricted,
    })
}

/// The creator's public bio from `creator.get`. Missing or empty descriptions
/// are not an error; they simply add no text tags.
pub fn creator_description(value: &Value, expected_creator: &str) -> Option<String> {
    let body = value.get("body").unwrap_or(value);
    let creator_id = body.get("creatorId").and_then(Value::as_str)?;
    if !creator_id.eq_ignore_ascii_case(expected_creator) {
        return None;
    }
    body.get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .map(str::to_owned)
}

/// Media in gallery-dl's order: cover, HTML body media, images, files.
/// Embeds are skipped on purpose; the app imports FANBOX with
/// `extractor.fanbox.embeds=false` too.
fn media_from_post(post: &Value, body: &Value) -> Vec<Media> {
    let mut media = Vec::new();
    if let Some(cover) = post.get("coverImageUrl").and_then(Value::as_str) {
        push(&mut media, item(strip_cover_size(cover), None, "jpg", true));
    }

    if let Some(html) = body.get("html").and_then(Value::as_str) {
        for url in attribute_values(html, "data-src-original") {
            push(&mut media, item(url, None, "jpg", true));
        }
        for url in attribute_values(html, "href") {
            if url.contains("fanbox.pixiv.net/images/entry") || url.contains("downloads.fanbox.cc")
            {
                push(&mut media, item(url, None, "bin", false));
            }
        }
    }

    // Newer posts place media in `imageMap`/`fileMap` and reference it from
    // `blocks`; honour the block order and drop unreferenced entries, exactly
    // like gallery-dl's `_sort_map`.
    let image_order = block_ids(body, "imageId");
    let file_order = block_ids(body, "fileId");
    for item in group(body, "images", "imageMap", &image_order) {
        let url = item.get("originalUrl").and_then(Value::as_str);
        push(&mut media, media_item(item, url, "jpg", true));
    }
    for item in group(body, "files", "fileMap", &file_order) {
        let url = item.get("url").and_then(Value::as_str);
        push(&mut media, media_item(item, url, "bin", false));
    }
    media
}

fn media_item(item: &Value, url: Option<&str>, fallback: &str, image: bool) -> Option<Media> {
    let name = item.get("name").and_then(Value::as_str);
    item_with(url?.to_string(), item, name, fallback, image)
}

fn item(url: String, item: Option<&Value>, fallback: &str, image: bool) -> Option<Media> {
    match item {
        Some(item) => item_with(url, item, None, fallback, image),
        None => Some(Media {
            extension: extension_from_url(&url).unwrap_or_else(|| fallback.to_string()),
            url,
            width: None,
            height: None,
            name: None,
        }),
    }
}

fn item_with(
    url: String,
    item: &Value,
    name: Option<&str>,
    fallback: &str,
    image: bool,
) -> Option<Media> {
    if url.trim().is_empty() {
        return None;
    }
    let extension = item
        .get("extension")
        .and_then(Value::as_str)
        .and_then(clean_extension)
        .or_else(|| name.and_then(extension_from_url))
        .or_else(|| extension_from_url(&url))
        .unwrap_or_else(|| if image { fallback } else { "bin" }.to_string());
    Some(Media {
        url,
        extension,
        width: item.get("width").and_then(Value::as_u64).map(|v| v as u32),
        height: item.get("height").and_then(Value::as_u64).map(|v| v as u32),
        name: name.map(str::to_string),
    })
}

fn push(media: &mut Vec<Media>, item: Option<Media>) {
    if let Some(item) = item
        && !media.iter().any(|existing| existing.url == item.url)
    {
        media.push(item);
    }
}

/// `images`/`files` arrays, or the `imageMap`/`fileMap` objects. When blocks
/// reference IDs, only those survive and in that order (gallery-dl behaviour).
fn group<'a>(body: &'a Value, array: &str, map: &str, order: &[String]) -> Vec<&'a Value> {
    if let Some(items) = body.get(array).and_then(Value::as_array) {
        return items.iter().collect();
    }
    let Some(items) = body.get(map).and_then(Value::as_object) else {
        return Vec::new();
    };
    if order.is_empty() {
        return items.values().collect();
    }
    order.iter().filter_map(|id| items.get(id)).collect()
}

fn block_ids(body: &Value, key: &str) -> Vec<String> {
    body.get("blocks")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block.get(key).and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// gallery-dl stores block text as `content`, joined with newlines.
fn block_text(blocks: &Value) -> Option<String> {
    let mut lines = Vec::new();
    for block in blocks.as_array()? {
        if let Some(text) = block.get("text").and_then(Value::as_str) {
            lines.push(text.to_string());
        }
        if let Some(links) = block.get("links").and_then(Value::as_array) {
            lines.extend(
                links
                    .iter()
                    .filter_map(|link| link.get("url").and_then(Value::as_str))
                    .map(str::to_string),
            );
        }
    }
    let text = lines.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

/// The API's cover URL carries a `/c/<size>` thumbnail segment; the original
/// lives without it (gallery-dl strips the same segment).
fn strip_cover_size(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let segments: Vec<&str> = path.split('/').collect();
    if let Some(index) = segments.iter().position(|segment| *segment == "c")
        && index + 1 < segments.len()
    {
        let mut kept = segments;
        kept.drain(index..=index + 1);
        return format!("{scheme}://{host}/{}", kept.join("/"));
    }
    url.to_string()
}

fn clean_extension(value: &str) -> Option<String> {
    let extension = value.trim().trim_start_matches('.').to_ascii_lowercase();
    (!extension.is_empty()
        && extension.len() <= 8
        && extension.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    .then_some(extension)
}

fn extension_from_url(url: &str) -> Option<String> {
    let path = url::Url::parse(url).ok()?.path().to_string();
    let name = path.rsplit('/').next()?;
    let (_, extension) = name.rsplit_once('.')?;
    clean_extension(extension)
}

/// Every value of a simple `name="value"` or `name='value'` attribute.
fn attribute_values(html: &str, attribute: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut rest = html;
    while let Some(index) = rest.find(attribute) {
        rest = &rest[index + attribute.len()..];
        let trimmed = rest.trim_start();
        if trimmed == rest && !trimmed.starts_with(['=', ' ', '\t', '\n', '\r']) {
            // "data-src-original" is also a prefix of another attribute name.
            continue;
        }
        let Some(after_eq) = trimmed.strip_prefix('=') else {
            continue;
        };
        let after_eq = after_eq.trim_start();
        let Some(quote) = after_eq.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        let body = &after_eq[quote.len_utf8()..];
        if let Some(end) = body.find(quote) {
            let value = &body[..end];
            if !value.trim().is_empty() {
                values.push(value.to_string());
            }
            rest = &body[end + quote.len_utf8()..];
        } else {
            break;
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_both_supported_post_urls() {
        assert_eq!(
            post_ref("https://www.fanbox.cc/@rakugaki-nye/posts/12997938"),
            Some(PostRef {
                creator: "rakugaki-nye".into(),
                id: "12997938".into()
            })
        );
        assert_eq!(
            post_ref("https://rakugaki-nye.fanbox.cc/posts/12997938?x=1#y"),
            Some(PostRef {
                creator: "rakugaki-nye".into(),
                id: "12997938".into()
            })
        );
        assert_eq!(
            post_ref("http://fanbox.cc/@paper-bird/posts/501/"),
            Some(PostRef {
                creator: "paper-bird".into(),
                id: "501".into()
            })
        );
    }

    #[test]
    fn rejects_profiles_feeds_and_foreign_hosts() {
        for target in [
            "https://www.fanbox.cc/@paper-bird",
            "https://www.fanbox.cc/@paper-bird/posts",
            "https://paper-bird.fanbox.cc/",
            "https://paper-bird.fanbox.cc/posts",
            "https://paper-bird.fanbox.cc/posts/abc",
            "https://www.fanbox.cc/@paper-bird/posts/501/extra",
            "https://example.com/@paper-bird/posts/501",
            "not a url",
        ] {
            assert_eq!(post_ref(target), None, "{target} should not resolve");
        }
    }

    fn public_post() -> Value {
        json!({
            "body": { "post": {
                "id": "501",
                "title": "Paper Bird",
                "feeRequired": 0,
                "publishedDatetime": "2025-09-02T14:11:03+09:00",
                "tags": ["illustration", "paper"],
                "isRestricted": false,
                "creatorId": "paper-bird",
                "hasAdultContent": true,
                "type": "image",
                "user": {"userId": "720", "name": "Paper Bird", "iconUrl": "https://example.test/i.png"},
                "coverImageUrl": "https://pixiv.pximg.net/c/1200x630_90_a2_g5/fanbox/public/images/post/501/cover/abc.jpeg",
                "body": {
                    "text": "hello there",
                    "blocks": [
                        {"type": "p", "text": "first line"},
                        {"type": "p", "text": "second line"},
                        {"type": "image", "imageId": "img-b"},
                        {"type": "image", "imageId": "img-a"},
                        {"type": "file", "fileId": "file-a"}
                    ],
                    "imageMap": {
                        "img-a": {"id": "img-a", "extension": "png", "width": 100, "height": 200,
                                 "originalUrl": "https://downloads.fanbox.cc/images/post/501/a.png"},
                        "img-b": {"id": "img-b", "extension": "jpeg", "width": 300, "height": 400,
                                 "originalUrl": "https://downloads.fanbox.cc/images/post/501/b.jpeg"},
                        "img-c": {"id": "img-c", "extension": "jpeg", "width": 10, "height": 10,
                                 "originalUrl": "https://downloads.fanbox.cc/images/post/501/c.jpeg"}
                    },
                    "fileMap": {
                        "file-a": {"id": "file-a", "name": "paper.pdf", "extension": "pdf",
                                  "url": "https://downloads.fanbox.cc/files/post/501/paper.pdf"}
                    },
                    "html": "<a href=\"https://downloads.fanbox.cc/images/post/501/html.png\">x</a>\
                             <img data-src-original=\"https://downloads.fanbox.cc/images/post/501/raw.webp\">\
                             <a href=\"https://example.test/elsewhere\">y</a>"
                }
            } }
        })
    }

    #[test]
    fn maps_metadata_and_media_in_display_order() {
        let post = parse_post(&public_post()).unwrap();
        assert!(!post.restricted);
        assert_eq!(post.metadata["category"], "fanbox");
        assert_eq!(post.metadata["id"], "501");
        assert_eq!(post.metadata["creatorId"], "paper-bird");
        assert_eq!(post.metadata["text"], "hello there");
        assert_eq!(post.metadata["content"], "first line\nsecond line");

        let urls: Vec<&str> = post.media.iter().map(|m| m.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://pixiv.pximg.net/fanbox/public/images/post/501/cover/abc.jpeg",
                "https://downloads.fanbox.cc/images/post/501/raw.webp",
                "https://downloads.fanbox.cc/images/post/501/html.png",
                "https://downloads.fanbox.cc/images/post/501/b.jpeg",
                "https://downloads.fanbox.cc/images/post/501/a.png",
                "https://downloads.fanbox.cc/files/post/501/paper.pdf",
            ]
        );
        // `img-c` is not referenced from `blocks`, so it is dropped like gallery-dl does.
        assert_eq!(post.media[3].extension, "jpeg");
        assert_eq!(post.media[3].width, Some(300));
        assert_eq!(post.media[5].extension, "pdf");
        assert_eq!(post.media[5].name.as_deref(), Some("paper.pdf"));
    }

    #[test]
    fn reads_the_public_creator_description() {
        let response = json!({
            "body": {
                "creatorId": "paper-bird",
                "description": "rkgk and WIP illustrations",
                "user": {"userId": "720", "name": "Paper Bird"}
            }
        });
        assert_eq!(
            creator_description(&response, "paper-bird").as_deref(),
            Some("rkgk and WIP illustrations")
        );
        assert_eq!(creator_description(&response, "other"), None);
        assert_eq!(
            creator_description(
                &json!({"body": {"creatorId": "paper-bird", "description": "  "}}),
                "paper-bird"
            ),
            None
        );
    }

    #[test]
    fn restricted_posts_expose_only_the_cover() {
        let post = parse_post(&json!({"body": {"post": {
            "id": "12997938",
            "title": "paid",
            "feeRequired": 500,
            "isRestricted": true,
            "hasAdultContent": true,
            "creatorId": "rakugaki-nye",
            "publishedDatetime": "2026-11-27T21:30:00+09:00",
            "user": {"userId": "61513236", "name": "らくがき人間"},
            "coverImageUrl": "https://pixiv.pximg.net/c/1200x630_90_a2_g5/fanbox/public/images/post/12997938/cover/x.jpeg",
            "body": null
        }}}))
        .unwrap();
        assert!(post.restricted);
        assert_eq!(
            post.media.len(),
            1,
            "an anonymous response still has the cover"
        );
        assert_eq!(post.media[0].extension, "jpeg");
    }

    #[test]
    fn image_and_file_arrays_keep_their_order() {
        let post = parse_post(&json!({"id": "7", "isRestricted": false, "body": {
            "images": [
                {"id": "a", "extension": "jpg", "width": 1, "height": 2,
                 "originalUrl": "https://downloads.fanbox.cc/images/post/7/a.jpg"},
                {"id": "b", "extension": "png", "width": 3, "height": 4,
                 "originalUrl": "https://downloads.fanbox.cc/images/post/7/b.png"}
            ],
            "files": [
                {"id": "f", "name": "book.zip", "extension": "zip",
                 "url": "https://downloads.fanbox.cc/files/post/7/book.zip"}
            ]
        }}))
        .unwrap();
        let urls: Vec<&str> = post.media.iter().map(|m| m.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://downloads.fanbox.cc/images/post/7/a.jpg",
                "https://downloads.fanbox.cc/images/post/7/b.png",
                "https://downloads.fanbox.cc/files/post/7/book.zip",
            ]
        );
        assert_eq!(post.media[2].extension, "zip");
    }

    #[test]
    fn rejects_payloads_without_an_id() {
        assert!(matches!(
            parse_post(&json!({"body": {"post": {"title": "x"}}})),
            Err(Error::InvalidResponse)
        ));
        assert!(matches!(
            parse_post(&json!("nope")),
            Err(Error::InvalidResponse)
        ));
    }

    #[test]
    fn attribute_scanning_ignores_prefix_matches() {
        let html = "<img data-src-original=\"/a.jpg\"><span data-src-original-extra=\"nope\">";
        assert_eq!(attribute_values(html, "data-src-original"), ["/a.jpg"]);
    }
}
