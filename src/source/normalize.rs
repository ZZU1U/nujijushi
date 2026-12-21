//! Map messy per-site metadata (gallery-dl output) onto [`NormalizedPost`].

use chrono::{DateTime, TimeZone, Utc};
use nujijushi_sources::patreon;
use nujijushi_sources::pawchive as pawchive_api;
use serde_json::Value;

use crate::db::tags;
use crate::model::Rating;
use crate::source::{NormalizedPost, PostAuthor};

use super::fanbox;

/// Rating words that appear in booru/pixiv metadata.
fn rating_from_words(raw: &str) -> Option<Rating> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "s" | "safe" | "sfw" | "general" | "g" => Some(Rating::Sfw),
        "q" | "questionable" | "suggestive" | "sensitive" | "mature" => Some(Rating::Questionable),
        "e" | "x" | "explicit" | "nsfw" | "porn" | "adult" => Some(Rating::Explicit),
        _ => None,
    }
}

/// Fall back to tag heuristics when the platform gives us nothing.
pub fn rating_from_tags(tags: &[String]) -> Rating {
    const EXPLICIT_HINTS: &[&str] = &[
        "explicit",
        "nsfw",
        "porn",
        "hentai",
        "nude",
        "naked",
        "sex",
        "xxx",
        "cum",
        "genitalia",
        "penis",
        "vagina",
        "anal",
        "oral",
        "masturbation",
        "orgasm",
        "creampie",
    ];
    const SUGGESTIVE_HINTS: &[&str] = &[
        "suggestive",
        "questionable",
        "ecchi",
        "lingerie",
        "underwear",
        "panties",
        "topless",
        "cleavage",
        "lewd",
        "seductive",
        "bikini",
        "swimsuit",
        "bondage",
        "nsfw_light",
    ];
    let has = |hints: &[&str]| tags.iter().any(|t| hints.iter().any(|h| t.contains(h)));
    if has(EXPLICIT_HINTS) {
        Rating::Explicit
    } else if has(SUGGESTIVE_HINTS) {
        Rating::Questionable
    } else {
        Rating::Sfw
    }
}

pub(super) fn pixiv_rating(restriction: i64) -> Rating {
    match restriction {
        0 => Rating::Sfw,
        1 => Rating::Questionable,
        _ => Rating::Explicit,
    }
}

pub(super) fn add_text_tags(
    tags: Vec<String>,
    title: Option<&str>,
    description: Option<&str>,
    artist_description: Option<&str>,
) -> Vec<String> {
    tags::add_text_tags(tags, &[title, description, artist_description])
}

/// Mark a post as AI-generated. Pixiv reports the flag explicitly; this tag is
/// kept out of the caption's regular tag budget and disclosed separately.
pub(super) fn mark_ai_generated(tags: &mut Vec<String>) {
    if !tags.iter().any(|tag| tag == tags::AI_GENERATED) {
        tags.push(tags::AI_GENERATED.to_string());
    }
}

/// Pixiv's explicit AI flag in gallery-dl metadata or a stored native API body.
/// Only the platform's own value (`2`) sets this flag; text cues are handled by
/// the shared description extractor.
pub(super) fn pixiv_ai_generated(meta: &Value) -> bool {
    ["illust_ai_type", "ai_type", "aiType"]
        .iter()
        .any(|key| json_integer(meta.get(*key)) == Some(2))
}

fn json_integer(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn first_string(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        match value.get(*key) {
            Some(Value::String(s)) if !s.trim().is_empty() => return Some(s.trim().to_string()),
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

/// `first_string` that also accepts dotted paths, for the shapes where gallery-dl
/// nests the author (`{"user": {"name": …, "nick": …}}`).
fn first_string_path(value: &Value, paths: &[&str]) -> Option<String> {
    for path in paths {
        let mut cursor = value;
        let mut resolved = true;
        for key in path.split('.') {
            match cursor.get(key) {
                Some(next) => cursor = next,
                None => {
                    resolved = false;
                    break;
                }
            }
        }
        if !resolved {
            continue;
        }
        match cursor {
            Value::String(s) if !s.trim().is_empty() => return Some(s.trim().to_string()),
            Value::Number(n) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

/// `first_string_path`, but only a value `accept` agrees with.
fn first_string_path_matching(
    value: &Value,
    paths: &[&str],
    accept: impl Fn(&str) -> bool,
) -> Option<String> {
    paths
        .iter()
        .filter_map(|path| first_string_path(value, &[*path]))
        .find(|candidate| accept(candidate))
}

fn first_profile_text(meta: &Value, roots: &[&str]) -> Option<String> {
    for root in roots {
        for field in [
            "description",
            "bio",
            "biography",
            "comment",
            "summary",
            "about",
            "one_liner",
        ] {
            for prefix in ["", "legacy."] {
                let path = format!("{root}.{prefix}{field}");
                if let Some(text) = first_string_path(meta, &[&path]) {
                    return Some(text);
                }
            }
        }
    }
    None
}

/// The source artist's bio, when the page metadata carries one. On X,
/// gallery-dl puts the original author in `author` and the timeline/profile
/// owner in `user`, so a repost or reply must not borrow the wrong account's
/// bio. Other extractors expose creator/profile text under their own author
/// objects.
fn author_description(meta: &Value, twitter: bool, repost_id: Option<&str>) -> Option<String> {
    if let Some(text) = first_string(meta, &["author_description"]) {
        return Some(text);
    }
    if twitter {
        return first_profile_text(meta, &["author"]).or_else(|| {
            (repost_id.is_none() && meta.get("author").is_none())
                .then(|| first_profile_text(meta, &["user"]))
                .flatten()
        });
    }
    first_profile_text(
        meta,
        &[
            "author",
            "user",
            "creator",
            "campaign",
            "artist",
            "user_profile",
            "profile",
        ],
    )
}

fn metadata_text_parts(meta: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let category = first_string(meta, &["category"]).unwrap_or_default();
    let source = normalize_source_name(&category);
    let twitter = source == "twitter" || source == "x";
    let repost_id = if twitter {
        twitter_repost_id(meta)
    } else {
        None
    };
    let title = first_string(meta, &["title", "subject"]);
    let description = first_string(
        meta,
        &["description", "content", "commentary", "note", "caption"],
    )
    .map(|text| {
        if repost_id.is_some() {
            strip_repost_prefix(&text).to_string()
        } else {
            text
        }
    });
    let artist = author_description(meta, twitter, repost_id.as_deref());
    (title, description, artist)
}

/// The source artist's bio from stored gallery-dl or native metadata.
pub(crate) fn metadata_artist_description(raw_json: &str) -> Option<String> {
    let meta = serde_json::from_str::<Value>(raw_json).ok()?;
    metadata_text_parts(&meta).2
}

/// Text tags recoverable from metadata stored by an earlier import. The
/// migration uses this to apply the extractor to existing posts and source
/// snapshots, including X author bios that were present in raw gallery-dl JSON.
pub(crate) fn metadata_text_tags(raw_json: &str) -> Vec<String> {
    let Ok(meta) = serde_json::from_str::<Value>(raw_json) else {
        return Vec::new();
    };
    let (title, description, artist) = metadata_text_parts(&meta);
    tags::add_text_tags(
        Vec::new(),
        &[title.as_deref(), description.as_deref(), artist.as_deref()],
    )
}

/// Pawchive's gallery-dl metadata carries the service and creator alongside the
/// post id. Both are part of the archive identity because a Patreon and a FANBOX
/// post can share a numeric id.
fn pawchive_identity(meta: &Value) -> Option<(String, String, String)> {
    let service = first_string(meta, &["service"])?;
    let user = first_string(meta, &["user"])?;
    let id = first_string(meta, &["id"])?;
    if !safe_segment(&service) || !safe_segment(&user) || !safe_segment(&id) {
        return None;
    }
    Some((service.to_ascii_lowercase(), user, id))
}

fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// gallery-dl's Patreon extractor skips posts the session cannot view, but a
/// stale session can still hand us metadata for one. Only an explicit `false`
/// counts: a missing field must not turn a visible post into an error.
pub fn patreon_restricted(meta: &Value) -> bool {
    meta.get("current_user_can_view").and_then(Value::as_bool) == Some(false)
}

/// Patreon gives us the creator as `full_name`, a profile URL and (usually) a
/// numeric user id. Campaign attributes are the fallback, but a campaign id is
/// never used as the user identity: it names the page, not the person.
fn patreon_author(meta: &Value) -> Option<PostAuthor> {
    let creator_id =
        first_string_path(meta, &["creator.id"]).and_then(|id| patreon::numeric_id(&id));
    let name = first_string_path(meta, &["creator.full_name"])
        .or_else(|| first_string_path(meta, &["campaign.name"]));
    let creator = first_string_path(meta, &["creator.url"])
        .as_deref()
        .and_then(patreon::creator_ref)
        .or_else(|| {
            first_string_path(meta, &["campaign.url"])
                .as_deref()
                .and_then(patreon::creator_ref)
        });
    let handle = match &creator {
        Some(patreon::CreatorRef::Vanity(slug)) => Some(slug.clone()),
        _ => None,
    };
    let source_id = creator_id
        .or_else(|| match &creator {
            Some(patreon::CreatorRef::User(id)) => Some(id.clone()),
            Some(patreon::CreatorRef::Vanity(slug)) => Some(slug.clone()),
            Some(patreon::CreatorRef::Campaign(_)) | None => None,
        })
        .unwrap_or_else(|| "unknown".to_string());
    let name = name.filter(|name| !same_handle(name, handle.as_deref()));
    let url = creator.as_ref().map(patreon::CreatorRef::url);
    if source_id == "unknown" && name.is_none() && handle.is_none() {
        return None;
    }
    Some(PostAuthor {
        source_id,
        name,
        handle,
        url,
    })
}

/// Patreon publishes no per-post rating on the post object, only the campaign's
/// adult flag. A missing campaign must rate conservatively (Questionable), an
/// explicit `is_nsfw = true` (or a nested sensitive flag or explicit tag) is
/// Explicit, and an explicit `false` keeps the tag heuristics.
fn patreon_rating(meta: &Value, tags_rating: Rating) -> Rating {
    if sensitive(meta) || tags_rating == Rating::Explicit {
        return Rating::Explicit;
    }
    match meta.pointer("/campaign/is_nsfw").and_then(Value::as_bool) {
        Some(false) => tags_rating,
        _ => Rating::Questionable,
    }
}

/// Twitter screen names are `[A-Za-z0-9_]` (1–50 chars, optional leading `@`).
///
/// Display names are free text — `tamanegi@FANBOX` is one — so this is the check
/// that keeps a display name out of the handle slot.
fn looks_like_screen_name(raw: &str) -> bool {
    let name = raw.trim().trim_start_matches('@');
    !name.is_empty()
        && name.len() <= 50
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The `@handle` in `https://x.com/<handle>/status/<id>`.
///
/// Last resort when the metadata has no usable handle. Twitter's non-profile
/// paths (`/i/`, `/home`, …) answer `None`; a repost's URL names the account that
/// posted it, which is the honest answer for a shape we cannot resolve.
pub(super) fn handle_from_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let (host, tail) = rest.split_once('/')?;
    let host = host.to_ascii_lowercase();
    if !(host.ends_with("x.com") || host.ends_with("twitter.com")) {
        return None;
    }
    let first = tail.split(['/', '?', '#']).next()?;
    match first {
        "" | "i" | "home" | "search" | "explore" | "hashtag" | "intent" | "share" | "login"
        | "settings" => None,
        handle if looks_like_screen_name(handle) => Some(handle.to_string()),
        _ => None,
    }
}

/// The original tweet id of a downloaded repost wrapper, if this metadata is one.
///
/// gallery-dl writes the activity wrapper's id to `tweet_id` and the reposted
/// tweet's id to `retweet_id` when `extractor.twitter.retweets` includes
/// reposts (a bare profile import and an explicit `/reposts` import both do).
/// With `retweets = "original"` gallery-dl instead replaces the wrapper with the
/// original and sets both ids to the same value, so equal ids are not a repost
/// wrapper and must keep their ordinary mapping.
pub(super) fn twitter_repost_id(meta: &Value) -> Option<String> {
    let original = positive_twitter_id(meta.get("retweet_id"))?;
    let wrapper =
        positive_twitter_id(meta.get("tweet_id")).or_else(|| positive_twitter_id(meta.get("id")));
    if wrapper.as_deref() == Some(original.as_str()) {
        return None;
    }
    Some(original)
}

fn positive_twitter_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Number(number) => number
            .as_u64()
            .filter(|id| *id > 0)
            .map(|id| id.to_string()),
        Value::String(text) => text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0)
            .map(|id| id.to_string()),
        _ => None,
    }
}

/// Is this display name just the handle, spelled differently (`@Name` vs `name`)?
/// Such a name adds nothing: captions print `**name** (handle)`.
pub(super) fn same_handle(name: &str, handle: Option<&str>) -> bool {
    let Some(handle) = handle else {
        return false;
    };
    let clean = |value: &str| value.trim().trim_start_matches('@').to_lowercase();
    !clean(handle).is_empty() && clean(name) == clean(handle)
}

/// Any truthy "this one is sensitive" flag anywhere in the metadata. gallery-dl
/// nests them (a retweet or quote carries its own object, media items carry a
/// `sensitive` flag of their own), and the cost of missing one is adult media
/// reaching a channel that believed the post was sfw — so scan the whole tree.
///
/// `pair` calls this per staged file, so a flag on one image of a tweet is kept
/// per item instead of being flattened into the post.
pub fn sensitive(value: &Value) -> bool {
    // On FANBOX the post and the creator can each have a separate adult flag.
    value.get("hasAdultContent").is_some_and(truthy)
        || has_sensitive_flags(value)
        || has_sensitive_flag(value)
}

/// The X extractor reports the original media's sensitive-media warnings (for
/// example `["Nudity"]`) in a `sensitive_flags` list next to
/// `possibly_sensitive`. It is a list, so the boolean flag scan above cannot
/// see it, but a non-empty list is a positive warning.
fn has_sensitive_flags(value: &Value) -> bool {
    match value.get("sensitive_flags") {
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::String(flags)) => !flags.trim().is_empty(),
        Some(other) => truthy(other),
        None => false,
    }
}

fn has_sensitive_flag(value: &Value) -> bool {
    const KEYS: &[&str] = &[
        "possibly_sensitive",
        "sensitive",
        "nsfw",
        "is_nsfw",
        "adult",
        "explicit_content",
    ];
    match value {
        Value::Object(map) => map.iter().any(|(key, val)| {
            (KEYS.contains(&key.to_ascii_lowercase().as_str()) && truthy(val))
                || has_sensitive_flag(val)
        }),
        Value::Array(items) => items.iter().any(has_sensitive_flag),
        _ => false,
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().unwrap_or_default() != 0,
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "1" | "sensitive" | "nsfw"
        ),
        _ => false,
    }
}

/// Tags may be an array, a comma/space separated string, or an object with arrays.
fn collect_tags(value: &Value, keys: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // A single string is a space/comma separated list (booru `tag_string`),
    // while array elements are already one tag each and must not be split.
    fn split_list(raw: &str) -> Vec<String> {
        raw.split([',', ' ', '\t', '\n'])
            .filter(|t| !t.trim().is_empty())
            .map(|t| t.to_string())
            .collect()
    }

    for key in keys {
        match value.get(*key) {
            Some(Value::Array(items)) => {
                for item in items {
                    match item {
                        Value::String(name) => out.push(name.clone()),
                        Value::Object(obj) => {
                            if let Some(Value::String(name)) = obj.get("name") {
                                out.push(name.clone());
                            } else if let Some(Value::String(tag)) = obj.get("tag") {
                                out.push(tag.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some(Value::String(s)) => out.extend(split_list(s)),
            Some(Value::Object(map)) => {
                for (_, nested) in map {
                    match nested {
                        Value::String(s) => out.push(s.clone()),
                        Value::Array(items) => {
                            for item in items {
                                if let Value::String(s) = item {
                                    out.push(s.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    tags::normalize_all(out)
}

pub(crate) fn copyright_tags(metadata: &Value) -> Vec<String> {
    collect_tags(metadata, &["tag_string_copyright", "tags_copyright"])
}

fn parse_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(n) = value.as_i64() {
        // seconds or milliseconds since epoch
        let secs = if n > 100_000_000_000 { n / 1000 } else { n };
        return Utc.timestamp_opt(secs, 0).single();
    }
    if let Some(s) = value.as_str() {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(dt.with_timezone(&Utc));
        }
        if let Ok(dt) = DateTime::parse_from_str(s, "%a %b %d %H:%M:%S %z %Y") {
            return Some(dt.with_timezone(&Utc));
        }
        if let Ok(dt) = DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%#z") {
            return Some(dt.with_timezone(&Utc));
        }
        if let Ok(dt) = DateTime::parse_from_str(&format!("{s} +0000"), "%Y-%m-%d %H:%M:%S %z") {
            return Some(dt.with_timezone(&Utc));
        }
    }
    None
}

/// The first parseable timestamp among `keys`.
///
/// For a twitter repost wrapper `date` is the repost activity time while
/// `date_original` is the original tweet's time: a watch checkpoint uses the
/// former, the archived post the latter.
pub(super) fn first_timestamp(value: &Value, keys: &[&str]) -> Option<DateTime<Utc>> {
    for key in keys {
        if let Some(v) = value.get(*key)
            && let Some(dt) = parse_timestamp(v)
        {
            return Some(dt);
        }
    }
    None
}

/// X's snowflake ids encode their creation time. gallery-dl supplies
/// `date_original` for a wrapper, but a hand-written sidecar may only have the
/// id.
fn twitter_snowflake_date(id: &str) -> Option<DateTime<Utc>> {
    let id: i64 = id.parse().ok()?;
    if id <= 0 {
        return None;
    }
    Utc.timestamp_millis_opt((id >> 22) + 1_288_834_974_657)
        .single()
}

/// gallery-dl decorates a repost's copied text with `RT @<author>: `; the
/// archive stores the original post, so the wrapper's decoration is dropped.
fn strip_repost_prefix(content: &str) -> &str {
    let Some(rest) = content.strip_prefix("RT @") else {
        return content;
    };
    rest.split_once(": ").map_or(content, |(_, body)| body)
}

/// Strip trailing hashtag spam blocks and collapse whitespace in descriptions.
pub fn tidy_description(raw: &str) -> Option<String> {
    // Source sites hand us HTML bodies; flatten before the tag/whitespace rules
    // so the stored description (and every caption built from it) is text.
    let plain = crate::text::plain_if_markup(raw);
    let mut lines: Vec<String> = Vec::new();
    for line in plain.replace('\r', "").lines() {
        if line.trim().is_empty() {
            // keep the paragraph break; the fold below collapses runs of them
            lines.push(String::new());
            continue;
        }
        let scrubbed = scrub_tokens(line.trim_end());
        if scrubbed.trim().is_empty() {
            // the line was nothing but hashtags/handles
            continue;
        }
        lines.push(scrubbed);
    }
    let joined = lines.join("\n");
    let squeezed = joined
        .lines()
        .fold(Vec::<String>::new(), |mut acc: Vec<String>, line| {
            if line.trim().is_empty() {
                if !acc.last().map(|l: &String| l.is_empty()).unwrap_or(true) {
                    acc.push(String::new());
                }
            } else {
                acc.push(line.trim().to_string());
            }
            acc
        });
    let text = squeezed.join("\n").trim().to_string();
    // a post body is shown in one caption: keep it bounded
    let text = crate::render::truncate::shorten(&text, DESCRIPTION_LIMIT);
    if text.is_empty() { None } else { Some(text) }
}

/// Longest stored description; longer ones are cut with an ellipsis.
pub const DESCRIPTION_LIMIT: usize = 1000;

/// Drop `#hashtag` and `@mention` tokens: Telegram treats both as markup and a
/// caption repeating them reads badly. Only a leading marker counts, so `C#` and
/// `user@host` survive.
fn scrub_tokens(line: &str) -> String {
    line.split_whitespace()
        .filter(|token| !(token.starts_with('#') || token.starts_with('@')))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Build a post from one gallery-dl metadata object.
pub fn from_gallery_metadata(
    meta: &Value,
    files: Vec<crate::source::PostFile>,
    fallback_source: &str,
    fallback_url: Option<&str>,
) -> Option<NormalizedPost> {
    let category = first_string(meta, &["category"]).unwrap_or_else(|| fallback_source.to_string());
    let source = normalize_source_name(&category);
    let is_fanbox = source == "fanbox";
    let is_pawchive = source == "pawchive";
    let is_patreon = source == "patreon";
    let pawchive = if is_pawchive {
        pawchive_identity(meta)
    } else {
        None
    };
    let twitter = source == "twitter" || source == "x";
    // gallery-dl's `retweet_id` names the original tweet of a downloaded
    // repost wrapper. Equal ids are `retweets = "original"` output, which is
    // the original post rather than a wrapper.
    let repost_id = if twitter {
        twitter_repost_id(meta)
    } else {
        None
    };

    let mut source_id = first_string(
        meta,
        &[
            "id",
            "post_id",
            "tweet_id",
            "media_id",
            "illust_id",
            "artwork_id",
            "status_id",
            "shortcode",
            "pageid",
            "sha1",
            "filename",
        ],
    )?;
    if is_patreon {
        // A Patreon post id is the stable numeric id; gallery-dl sometimes
        // carries a slug in the same field, which must not become the archive
        // identity.
        source_id = patreon::numeric_id(&source_id)?;
    }
    if let Some(original) = &repost_id {
        // The archive stores the original post, not the repost activity.
        source_id = original.clone();
    }

    let mut post = NormalizedPost::new(source.clone(), source_id);
    if let Some((service, _, id)) = &pawchive {
        post.source_id = pawchive_api::post_source_id(service, id);
    }

    post.url = first_string(meta, &["post_url", "url", "webpage_url", "tweet_url"])
        .or_else(|| fallback_url.map(|u| u.to_string()));
    if is_patreon {
        post.url = Some(patreon::post_url(&post.source_id));
    }
    if let Some((service, user, id)) = &pawchive {
        post.url = Some(pawchive_api::post_url(service, user, id));
    }
    if let Some(id) = repost_id.as_deref().and_then(|id| id.parse::<u64>().ok()) {
        // A profile import's fallback URL names the profile, and gallery-dl's
        // twitter metadata has no post URL; the archived original must link to
        // its own status instead of the account that reposted it.
        post.url = Some(nujijushi_sources::twitter::status_url(id));
    }

    if source == "pixiv"
        && !category.contains("novel")
        && !post
            .url
            .as_deref()
            .is_some_and(|url| url.contains("/novel/"))
        && !fallback_url.is_some_and(|url| url.contains("/novel/"))
        && !meta
            .get("subcategory")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.contains("novel"))
    {
        let artwork_id = first_string(meta, &["illust_id", "artwork_id", "id", "post_id"]);
        if let Some(id) = artwork_id.filter(|id| {
            id.bytes().all(|byte| byte.is_ascii_digit()) && !id.trim_start_matches('0').is_empty()
        }) {
            post.url = Some(format!("https://www.pixiv.net/artworks/{id}"));
        }
    }

    // `title` and `caption` overlap on several sites: never duplicate one into the other.
    let (raw_title, raw_description, author_bio) = metadata_text_parts(meta);
    post.title = raw_title.as_deref().and_then(tidy_description);
    post.description = raw_description
        .as_deref()
        .and_then(tidy_description)
        .filter(|d| Some(d) != post.title.as_ref());
    if post.title.is_none() && post.description.is_none() {
        post.title = first_string(meta, &["caption"]).and_then(|t| tidy_description(&t));
    }

    let tags = collect_tags(
        meta,
        &[
            "tags",
            "tag_string_general",
            "tag_string_character",
            "hashtags",
            "tag_string",
            "tag_string_copyright",
            "tag_string_artist",
            "tag_string_meta",
        ],
    );
    post.tags = add_text_tags(
        tags,
        raw_title.as_deref(),
        raw_description.as_deref(),
        author_bio.as_deref(),
    );
    if source == "pixiv" && pixiv_ai_generated(meta) {
        mark_ai_generated(&mut post.tags);
    }

    // rating: explicit field first, then flags, then tag heuristics
    let mut rating = first_string(meta, &["rating", "x_restrict", "safety", "rating_general"])
        .and_then(|r| rating_from_words(&r))
        // the platform's own "sensitive" flag beats guessing from tags
        // the platform's own "sensitive" flag beats guessing from tags, and a
        // flag that only sits on one staged item still rates the whole post
        .or_else(|| {
            (sensitive(meta) || files.iter().any(|file| file.sensitive)).then_some(Rating::Explicit)
        });
    if rating.is_none()
        && let Some(x) = meta.get("x_restrict").and_then(|v| v.as_i64())
    {
        rating = Some(pixiv_rating(x));
    }
    post.rating = rating.unwrap_or_else(|| rating_from_tags(&post.tags));
    if is_patreon {
        post.rating = patreon_rating(meta, post.rating);
    }
    if is_pawchive && post.rating == Rating::Sfw {
        post.rating = Rating::Questionable;
    }
    // A repost wrapper is archived as the original tweet, but gallery-dl copies
    // only the original's media and text — not `possibly_sensitive`. Even an
    // explicit `false` on the wrapper says nothing about the original, so an
    // otherwise-sfw wrapper stays at least Questionable. The automatic watch
    // refetches the original independently and can rate it exactly.
    if repost_id.is_some() && post.rating == Rating::Sfw {
        post.rating = Rating::Questionable;
    }

    // FANBOX retains the original ISO timestamp, including its timezone.
    let fanbox_date = if is_fanbox {
        first_timestamp(meta, &["publishedDatetime"])
    } else {
        None
    };
    // Patreon's `date` has already lost its timezone; the original ISO string
    // is the better checkpoint value.
    let patreon_date = if is_patreon {
        first_timestamp(meta, &["published_at"])
    } else {
        None
    };
    // A wrapper's `date` is when the account reposted the work; the archive
    // stores the original, so `date_original` (or the id's embedded time) wins.
    let repost_date = repost_id.as_deref().and_then(|id| {
        first_timestamp(meta, &["date_original"]).or_else(|| twitter_snowflake_date(id))
    });
    post.posted_at = patreon_date.or(fanbox_date).or(repost_date).or_else(|| {
        first_timestamp(
            meta,
            &[
                "date",
                "posted_at",
                "created_at",
                "upload_date",
                "timestamp",
                "published_at",
                "create_date",
            ],
        )
    });

    // gallery-dl's author fields are source-specific, and two of them disagree:
    //   twitter (extractor/twitter.py): `user.name` is the *screen name* and
    //     `user.nick` the display name (`"name": core["screen_name"],
    //     "nick": core["name"]`) — the display name is free text and often
    //     contains `@`, so it must never be mistaken for the handle;
    //   pixiv: `user.account` is the handle, `user.name` the display name.
    // So the handle and the name come from separate, source-aware lists, a
    // twitter handle has to *look* like one, and the URL is the last resort.
    let handle_keys: &[&str] = if twitter && repost_id.is_some() {
        &[
            // A wrapper names the original poster in `author`; `user` is the
            // account whose timeline produced it (the imported/watched artist).
            // Only `author` may answer, or the repost would be misattributed.
            "author.core.screen_name",
            "author.legacy.screen_name",
            "author.name",
            "author.screen_name",
            "author.username",
        ]
    } else if twitter {
        &[
            // raw GraphQL user (gallery-dl's default, `metadata-user = false`):
            // `{"core": {"screen_name": handle, "name": display}}`
            "user.core.screen_name",
            "author.core.screen_name",
            "user.legacy.screen_name",
            "author.legacy.screen_name",
            // flattened user (`metadata-user = true`): name = screen name
            "user.name",
            "author.name",
            "screen_name",
            "user.screen_name",
            "user_account",
            "handle",
            "username",
            "user.username",
            "user_nick",
            "user.nick",
        ]
    } else {
        &[
            "user.account",
            "user_account",
            "screen_name",
            "user.screen_name",
            "handle",
            "user_nick",
            "username",
            "user.username",
            "user.nick",
        ]
    };
    let author_handle = if twitter {
        let found = first_string_path_matching(meta, handle_keys, looks_like_screen_name);
        if repost_id.is_some() {
            // No URL fallback: the profile URL names the reposting account.
            found
        } else {
            found.or_else(|| post.url.as_deref().and_then(handle_from_url))
        }
    } else if is_fanbox {
        meta.get("creatorId")
            .and_then(Value::as_str)
            .and_then(fanbox::creator_id)
            .map(str::to_ascii_lowercase)
    } else {
        first_string_path(meta, handle_keys)
    };
    let name_keys: &[&str] = if twitter && repost_id.is_some() {
        &[
            // only the original poster's display name; never `user.*`
            "author.core.name",
            "author.legacy.name",
            "author.nick",
            "author.name",
        ]
    } else if twitter {
        &[
            // raw GraphQL user: the display name sits next to the screen name
            "user.core.name",
            "author.core.name",
            "user.legacy.name",
            "author.legacy.name",
            // flattened user: `nick` is the display name
            "user.nick",
            "author.nick",
            "user_name",
            "fullname",
            "display_name",
            "full_name",
            "nick",
            "user.name",
        ]
    } else {
        &[
            "user_name",
            "artist_name",
            "creator_name",
            "author_name",
            "display_name",
            "nick",
            "full_name",
            "artist",
            "uploader",
            "user.name",
        ]
    };
    let author_name = first_string_path_matching(meta, name_keys, |name| {
        !same_handle(name, author_handle.as_deref())
    });
    let mut author_id = if twitter && repost_id.is_some() {
        // A wrapper's `user.rest_id` is the reposting account; only `author`
        // identifies the original poster.
        first_string_path(meta, &["author.rest_id", "author.id", "author.id_str"])
    } else {
        first_string_path(
            meta,
            &[
                "user_id",
                "userid",
                "artist_id",
                "creator_id",
                "uid",
                "author_id",
                "user.id",
                // raw GraphQL user: the numeric id is `rest_id`
                "user.rest_id",
                "author.rest_id",
            ],
        )
    }
    .or_else(|| author_handle.clone());
    let mut author_url = first_string(
        meta,
        &["user_url", "artist_url", "creator_url", "author_url"],
    );
    if is_fanbox {
        if let Some(creator) = author_handle.as_deref() {
            author_id = Some(creator.to_owned());
            author_url = Some(fanbox::creator_url(creator));
        } else {
            author_id = author_id.or_else(|| first_string_path(meta, &["user.userId"]));
        }
    }
    if author_id.is_some() || author_name.is_some() || author_handle.is_some() {
        post.author = Some(PostAuthor {
            source_id: author_id.unwrap_or_else(|| "unknown".to_string()),
            name: author_name,
            handle: author_handle,
            url: author_url,
        });
    }
    if is_patreon {
        post.author = patreon_author(meta);
    }
    if let Some((service, user, _)) = &pawchive {
        let profile_id =
            first_string_path(meta, &["user_profile.id"]).unwrap_or_else(|| user.clone());
        let handle = first_string_path(meta, &["user_profile.public_id"])
            .filter(|handle| !handle.trim().is_empty() && !handle.contains(char::is_whitespace));
        let name = first_string_path(meta, &["user_profile.name", "username"])
            .filter(|name| !same_handle(name, handle.as_deref()));
        post.author = Some(PostAuthor {
            source_id: pawchive_api::author_source_id(service, &profile_id),
            name,
            handle,
            url: Some(pawchive_api::creator_url(service, user)),
        });
    }

    post.author_description = author_bio;
    post.files = files;
    post.raw_json = serde_json::to_string(meta).ok();
    Some(post)
}

pub fn normalize_source_name(category: &str) -> String {
    let raw = category.trim().to_ascii_lowercase();
    let name = raw.trim_start_matches("www.").trim_end_matches('.');
    // accept both extractor names ("pixiv") and bare hosts ("www.pixiv.net")
    let mapped = if matches!(name, "fanbox" | "fanbox.cc") || name.ends_with(".fanbox.cc") {
        "fanbox"
    } else if name == "x" || name.ends_with("x.com") || name.ends_with("twitter.com") {
        "twitter"
    } else if name.ends_with("pixiv.net") || name.contains("pixiv") {
        "pixiv"
    } else if matches!(
        name,
        "rednote" | "xiaohongshu" | "rednote.com" | "xiaohongshu.com"
    ) {
        "rednote"
    } else if matches!(
        name,
        "pawchive" | "pawchive.pw" | "www.pawchive.pw" | "pawchive.st" | "www.pawchive.st"
    ) {
        "pawchive"
    } else if name.ends_with("danbooru.donmai.us") || name.contains("danbooru") {
        "danbooru"
    } else if name.contains("gelbooru") {
        "gelbooru"
    } else if name.contains("artstation") {
        "artstation"
    } else if name.contains("deviantart") {
        "deviantart"
    } else if name.contains("mastodon") || name == "fediverse" {
        "mastodon"
    } else if name.contains("bsky") || name.contains("bluesky") {
        "bluesky"
    } else if name.contains("tumblr") {
        "tumblr"
    } else if name == "patreon" || name.ends_with("patreon.com") {
        "patreon"
    } else if name.is_empty() {
        "unknown"
    } else {
        return name.to_string();
    };
    mapped.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rating_words() {
        assert_eq!(rating_from_words("s"), Some(Rating::Sfw));
        assert_eq!(rating_from_words("sensitive"), Some(Rating::Questionable));
        assert_eq!(rating_from_words("e"), Some(Rating::Explicit));
        assert_eq!(rating_from_words("wat"), None);
    }

    #[test]
    fn tag_heuristics() {
        assert_eq!(rating_from_tags(&["nsfw".into()]), Rating::Explicit);
        assert_eq!(rating_from_tags(&["lingerie".into()]), Rating::Questionable);
        assert_eq!(rating_from_tags(&["landscape".into()]), Rating::Sfw);
    }

    #[test]
    fn pixiv_artwork_urls_replace_image_links_on_import() {
        let cdn = "https://i.pximg.net/img-original/123_p0.png";
        let artwork = json!({"category":"pixiv", "id":123, "url":cdn});
        let artwork = from_gallery_metadata(&artwork, vec![], "pixiv", Some(cdn)).unwrap();
        assert_eq!(
            artwork.url.as_deref(),
            Some("https://www.pixiv.net/artworks/123")
        );
        let unknown = json!({"category":"pixiv", "id":"filename", "url":cdn});
        let unknown = from_gallery_metadata(&unknown, vec![], "pixiv", None).unwrap();
        assert_eq!(unknown.url.as_deref(), Some(cdn));
        let novel = json!({"category":"pixiv", "subcategory":"novel", "id":123, "url":cdn});
        let novel = from_gallery_metadata(&novel, vec![], "pixiv", None).unwrap();
        assert_eq!(novel.url.as_deref(), Some(cdn));
    }

    #[test]
    fn pixiv_shape() {
        let meta = json!({
            "category": "pixiv",
            "id": 123456,
            "title": "Sunset",
            "caption": "a warm evening",
            "tags": ["original", "landscape", "sunset"],
            "user_name": "SomeArtist",
            "user_id": 4242,
            "x_restrict": 1,
            "date": "2024-05-01T12:00:00+00:00",
            "post_url": "https://www.pixiv.net/artworks/123456"
        });
        let post = from_gallery_metadata(&meta, vec![], "pixiv", None).unwrap();
        assert_eq!(post.source, "pixiv");
        assert_eq!(post.source_id, "123456");
        assert_eq!(post.rating, Rating::Questionable);
        assert_eq!(
            post.author.as_ref().unwrap().name.as_deref(),
            Some("SomeArtist")
        );
        assert!(post.tags.contains(&"landscape".to_string()));
        assert_eq!(post.description.as_deref(), Some("a warm evening"));
        assert!(post.posted_at.is_some());
    }

    #[test]
    fn pixiv_ai_flag_and_explicit_text_signals_are_mapped() {
        for key in ["illust_ai_type", "ai_type", "aiType"] {
            let mut meta = json!({"category": "pixiv", "id": 123});
            meta[key] = json!(2);
            let post = from_gallery_metadata(&meta, vec![], "pixiv", None).unwrap();
            assert!(
                post.tags.contains(&tags::AI_GENERATED.to_string()),
                "{key} == 2 should mark the post"
            );
        }
        for key in ["illust_ai_type", "ai_type", "aiType"] {
            for value in [json!(0), json!(1), json!("0"), json!("1"), json!(null)] {
                let label = value.to_string();
                let mut meta = json!({"category": "pixiv", "id": 123});
                meta[key] = value;
                let post = from_gallery_metadata(&meta, vec![], "pixiv", None).unwrap();
                assert!(
                    !post.tags.contains(&tags::AI_GENERATED.to_string()),
                    "{key} = {label} is not a signal"
                );
            }
        }
        // AI spellings in tags and text feed the same canonical tag.
        let meta = json!({
            "category": "pixiv",
            "id": 123,
            "title": "AI generated",
            "caption": "made with an AI workflow",
            "tags": ["aiart"]
        });
        let post = from_gallery_metadata(&meta, vec![], "pixiv", None).unwrap();
        assert_eq!(
            post.tags
                .iter()
                .filter(|tag| *tag == tags::AI_GENERATED)
                .count(),
            1,
            "{:?}",
            post.tags
        );
        // A bare "ai" in ordinary text or a display name is not evidence.
        let meta = json!({
            "category": "pixiv",
            "id": 123,
            "title": "First Aid",
            "caption": "a portrait of Ai",
            "user_name": "AI Artist"
        });
        let post = from_gallery_metadata(&meta, vec![], "pixiv", None).unwrap();
        assert!(!post.tags.contains(&tags::AI_GENERATED.to_string()));
        // An explicit flag on another source is not a Pixiv AI signal.
        let meta = json!({"category": "twitter", "tweet_id": 9, "aiType": 2});
        let post = from_gallery_metadata(&meta, vec![], "twitter", None).unwrap();
        assert!(!post.tags.contains(&tags::AI_GENERATED.to_string()));
    }

    #[test]
    fn post_and_artist_descriptions_supply_text_tags() {
        let meta = json!({
            "category": "twitter",
            "tweet_id": 10,
            "date": "2024-05-01T12:00:00+00:00",
            "author": {
                "id": 1,
                "name": "artist",
                "nick": "Artist",
                "description": "AIイラストと落書き / WIP"
            },
            "user": {
                "id": 2,
                "name": "viewer",
                "nick": "Viewer",
                "description": "doodle"
            },
            "content": "new sketch #BlueSky"
        });
        let post = from_gallery_metadata(&meta, vec![], "twitter", None).unwrap();
        assert!(
            post.tags.contains(&tags::AI_GENERATED.to_string()),
            "{:?}",
            post.tags
        );
        assert!(post.tags.contains(&"wip".to_string()), "{:?}", post.tags);
        assert!(post.tags.contains(&"rkgk".to_string()), "{:?}", post.tags);
        assert!(post.tags.contains(&"sketch".to_string()), "{:?}", post.tags);
        assert!(
            post.tags.contains(&"bluesky".to_string()),
            "{:?}",
            post.tags
        );
        assert!(
            !post.tags.contains(&"doodle".to_string()),
            "{:?}",
            post.tags
        );
    }

    #[test]
    fn a_repost_uses_the_original_authors_bio_not_the_wrapper() {
        let meta = json!({
            "category": "twitter",
            "tweet_id": 200,
            "retweet_id": 100,
            "date": "2024-05-01T12:00:00+00:00",
            "author": {
                "id": 1,
                "name": "original",
                "nick": "Original",
                "description": "rkgk"
            },
            "user": {
                "id": 2,
                "name": "reposter",
                "nick": "Reposter",
                "description": "aiart"
            },
            "content": "RT @original: a warm evening"
        });
        let post = from_gallery_metadata(&meta, vec![], "twitter", None).unwrap();
        assert!(post.tags.contains(&"rkgk".to_string()), "{:?}", post.tags);
        assert!(
            !post.tags.contains(&tags::AI_GENERATED.to_string()),
            "{:?}",
            post.tags
        );

        let meta = json!({
            "category": "twitter",
            "tweet_id": 202,
            "retweet_id": 101,
            "date": "2024-05-01T12:00:00+00:00",
            "author": {"id": 1, "name": "original", "nick": "Original"},
            "user": {"id": 2, "name": "reposter", "nick": "Reposter", "description": "aiart"},
            "content": "RT @original: a warm evening"
        });
        let post = from_gallery_metadata(&meta, vec![], "twitter", None).unwrap();
        assert!(
            !post.tags.contains(&tags::AI_GENERATED.to_string()),
            "{:?}",
            post.tags
        );
    }

    #[test]
    fn patreon_campaign_summary_supplies_text_tags() {
        let meta = json!({
            "category": "patreon",
            "id": 1,
            "content": "plain post text",
            "creator": {"id": "2", "full_name": "Artist"},
            "campaign": {"name": "Studio", "summary": "Ink drawings, WIP and rkgk."}
        });
        let post = from_gallery_metadata(&meta, vec![], "patreon", None).unwrap();
        assert!(post.tags.contains(&"rkgk".to_string()), "{:?}", post.tags);
        assert!(post.tags.contains(&"wip".to_string()), "{:?}", post.tags);
    }

    #[test]
    fn pixiv_ai_flag_does_not_duplicate_a_source_tag() {
        let meta = json!({
            "category": "pixiv",
            "id": 123,
            "illust_ai_type": 2,
            "tags": ["AI generated", "original"]
        });
        let post = from_gallery_metadata(&meta, vec![], "pixiv", None).unwrap();
        assert_eq!(
            post.tags
                .iter()
                .filter(|tag| *tag == tags::AI_GENERATED)
                .count(),
            1,
            "{:?}",
            post.tags
        );
    }

    #[test]
    fn twitter_shape() {
        let meta = json!({
            "category": "twitter",
            "tweet_id": 99,
            "content": "line one\n#art #test",
            "username": "handle",
            "possibly_sensitive": true,
            "hashtags": ["art", "test"],
            "date": 1714564800,
        });
        let post = from_gallery_metadata(&meta, vec![], "twitter", None).unwrap();
        assert_eq!(post.source, "twitter");
        assert_eq!(post.source_id, "99");
        assert_eq!(post.rating, Rating::Explicit);
        assert_eq!(post.description.as_deref(), Some("line one"));
        // the handle is the artist, and doubles as the id without a user_id
        let author = post.author.as_ref().unwrap();
        assert_eq!(author.handle.as_deref(), Some("handle"));
        assert_eq!(author.name, None);
        assert_eq!(author.source_id, "handle");
        assert_eq!(author.display(), "handle");
    }

    /// A downloaded repost wrapper is archived as the original tweet: the
    /// wrapper id is repost activity, `user` is the importing/republishing
    /// account, and the wrapper's `date` is when it was reposted.
    #[test]
    fn a_twitter_repost_wrapper_is_stored_as_the_original_post() {
        let original_id = 1_900_000_000_000_000_000i64;
        let wrapper_id = 2_000_000_000_000_000_000i64;
        let meta = json!({
            "category": "twitter",
            "tweet_id": wrapper_id,
            "retweet_id": original_id,
            "date": "2026-12-09T18:00:00+00:00",
            "date_original": "2024-05-01T12:00:00+00:00",
            "author": {"id": 4242, "name": "original_handle", "nick": "Original Artist"},
            "user": {"id": 77, "name": "reposting_handle", "nick": "Reposting Artist"},
            "content": "RT @original_handle: a warm evening #art",
            "hashtags": ["art"],
            "possibly_sensitive": null,
        });
        let post = from_gallery_metadata(
            &meta,
            vec![],
            "twitter",
            Some("https://x.com/reposting_handle/reposts"),
        )
        .unwrap();
        assert_eq!(post.source, "twitter");
        assert_eq!(post.source_id, original_id.to_string());
        assert_eq!(
            post.url.as_deref(),
            Some("https://x.com/i/web/status/1900000000000000000")
        );
        assert_eq!(
            post.posted_at.unwrap().to_rfc3339(),
            "2024-05-01T12:00:00+00:00",
            "the archived date is the original's, not the repost activity"
        );
        assert_eq!(post.description.as_deref(), Some("a warm evening"));
        // attribution is the original author, never the watched/imported account
        let author = post.author.as_ref().unwrap();
        assert_eq!(author.source_id, "4242");
        assert_eq!(author.handle.as_deref(), Some("original_handle"));
        assert_eq!(author.name.as_deref(), Some("Original Artist"));
        assert_eq!(author.display(), "Original Artist");
        // gallery-dl does not copy the original's `possibly_sensitive`
        assert_eq!(post.rating, Rating::Questionable);
    }

    #[test]
    fn a_repost_keeps_media_sensitivity_and_never_trusts_a_wrapper_false() {
        assert!(sensitive(&json!({"sensitive_flags": ["Nudity"]})));
        assert!(!sensitive(&json!({"sensitive_flags": []})));

        let base = json!({
            "category": "twitter",
            "tweet_id": 2,
            "retweet_id": 1,
            "date": "2026-12-09T18:00:00+00:00",
            "author": {"id": 1, "name": "orig", "nick": "Orig"},
        });
        let rating = |extra: Value| {
            let mut meta = base.clone();
            if let (Some(meta), Some(extra)) = (meta.as_object_mut(), extra.as_object()) {
                meta.extend(extra.clone());
            }
            from_gallery_metadata(&meta, vec![], "twitter", None)
                .unwrap()
                .rating
        };
        assert_eq!(
            rating(json!({"sensitive_flags": ["Nudity"]})),
            Rating::Explicit
        );
        assert_eq!(
            rating(json!({"possibly_sensitive": false})),
            Rating::Questionable,
            "an explicit false on the wrapper says nothing about the original"
        );
        assert_eq!(
            rating(json!({"possibly_sensitive": true})),
            Rating::Explicit
        );
        assert_eq!(rating(json!({"sensitive_flags": []})), Rating::Questionable);
    }

    #[test]
    fn twitter_repost_id_requires_a_distinct_original() {
        assert_eq!(
            twitter_repost_id(&json!({"tweet_id": 2, "retweet_id": 1})),
            Some("1".to_string())
        );
        assert_eq!(
            twitter_repost_id(&json!({"tweet_id": "2", "retweet_id": "1"})),
            Some("1".to_string())
        );
        assert_eq!(
            twitter_repost_id(&json!({"retweet_id": 5})),
            Some("5".to_string())
        );
        for meta in [
            json!({"tweet_id": 1, "retweet_id": 1}),
            json!({"tweet_id": 1, "retweet_id": null}),
            json!({"tweet_id": 1, "retweet_id": 0}),
            json!({"tweet_id": 1, "retweet_id": -2}),
            json!({"tweet_id": 1, "retweet_id": "not-an-id"}),
        ] {
            assert_eq!(twitter_repost_id(&meta), None, "{meta}");
        }
    }

    #[test]
    fn a_repost_without_date_original_or_author_stays_canonical() {
        let original_id = 1_900_000_000_000_000_000i64;
        let meta = json!({
            "category": "twitter",
            "tweet_id": 2_000_000_000_000_000_000i64,
            "retweet_id": original_id,
            "date": "2026-12-09T18:00:00+00:00",
            "user": {"id": 77, "name": "watched_handle", "nick": "Watched Artist"},
        });
        let post = from_gallery_metadata(
            &meta,
            vec![],
            "twitter",
            Some("https://x.com/watched_handle"),
        )
        .unwrap();
        assert_eq!(post.source_id, original_id.to_string());
        assert_eq!(
            post.url.as_deref(),
            Some("https://x.com/i/web/status/1900000000000000000")
        );
        assert_eq!(
            post.posted_at.unwrap().timestamp_millis(),
            (original_id >> 22) + 1_288_834_974_657,
            "the original time comes from the snowflake, not the repost date"
        );
        assert!(
            post.author.is_none(),
            "the watched profile is not the original author"
        );
    }

    #[test]
    fn an_ordinary_twitter_post_keeps_its_mapping() {
        let meta = json!({
            "category": "twitter",
            "tweet_id": 100,
            "date": "2024-01-01T00:00:00+00:00",
            "author": {"id": 7, "name": "artist", "nick": "Artist Name"},
            "user": {"id": 7, "name": "artist", "nick": "Artist Name"},
            "content": "original post #art",
            "possibly_sensitive": false,
        });
        let post =
            from_gallery_metadata(&meta, vec![], "twitter", Some("https://x.com/artist")).unwrap();
        assert_eq!(post.source_id, "100");
        assert_eq!(post.url.as_deref(), Some("https://x.com/artist"));
        assert_eq!(
            post.posted_at.unwrap().to_rfc3339(),
            "2024-01-01T00:00:00+00:00"
        );
        assert_eq!(post.rating, Rating::Sfw);
        assert_eq!(post.description.as_deref(), Some("original post"));
        let author = post.author.unwrap();
        assert_eq!(author.source_id, "7");
        assert_eq!(author.handle.as_deref(), Some("artist"));
        assert_eq!(author.name.as_deref(), Some("Artist Name"));
    }

    #[test]
    fn equal_retweet_and_tweet_ids_are_not_a_repost_wrapper() {
        let meta = json!({
            "category": "twitter",
            "tweet_id": 100,
            "retweet_id": 100,
            "date": "2026-01-02T03:04:05+00:00",
            "date_original": "2020-01-01T00:00:00+00:00",
            "author": {"id": 1, "name": "orig", "nick": "Original"},
            "user": {"id": 2, "name": "watched", "nick": "Watched"},
            "possibly_sensitive": false,
        });
        let post = from_gallery_metadata(&meta, vec![], "twitter", None).unwrap();
        assert_eq!(post.source_id, "100");
        assert_eq!(
            post.posted_at.unwrap().to_rfc3339(),
            "2026-01-02T03:04:05+00:00"
        );
        assert_eq!(post.rating, Rating::Sfw);
        assert_eq!(
            post.author.unwrap().handle.as_deref(),
            Some("watched"),
            "equal ids are the original post and keep the ordinary mapping"
        );
    }

    /// gallery-dl's twitter user object is `{name: <screen name>, nick: <display
    /// name>}` (`extractor/twitter.py`: `"name": core["screen_name"], "nick":
    /// core["name"]`). Swapping the two put a display name in the handle slot,
    /// which is exactly what `@tamanegi@FANBOX` was.
    #[test]
    fn twitter_author_survives_both_gallery_dl_shapes() {
        // modern shape: flat handle plus a display name, which is kept now
        let flat = json!({
            "category": "twitter",
            "tweet_id": 1,
            "username": "asobinin",
            "fullname": "アソビニン",
            "user_id": 4242,
        });
        let author = from_gallery_metadata(&flat, vec![], "twitter", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.source_id, "4242");
        assert_eq!(author.handle.as_deref(), Some("asobinin"));
        assert_eq!(author.name.as_deref(), Some("アソビニン"));
        assert_eq!(author.display(), "アソビニン");

        // nested shape: `user.name` is the handle, `user.nick` the display name
        let nested = json!({
            "category": "twitter",
            "tweet_id": 2,
            "user": { "id": 77, "name": "nested_handle", "nick": "Nested Name" },
        });
        let author = from_gallery_metadata(&nested, vec![], "twitter", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.source_id, "77");
        assert_eq!(author.handle.as_deref(), Some("nested_handle"));
        assert_eq!(author.name.as_deref(), Some("Nested Name"));
        assert_eq!(author.display(), "Nested Name");

        // other sources still prefer the human name, and pixiv's account is the
        // handle (gallery-dl's pixiv user dict: `account` + `name`)
        let pixiv = json!({
            "category": "pixiv",
            "illust_id": 5,
            "user_name": "Nightjar",
            "user_account": "nightjar_",
            "user_id": 9,
        });
        let author = from_gallery_metadata(&pixiv, vec![], "pixiv", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.display(), "Nightjar");
        assert_eq!(author.handle.as_deref(), Some("nightjar_"));
    }

    /// The reported case: the display name carries an `@`, and the handle only
    /// exists in the URL (`x.com/<handle>/status/…`).
    #[test]
    fn a_display_name_never_becomes_the_twitter_handle() {
        let meta = json!({
            "category": "twitter",
            "tweet_id": 3,
            "post_url": "https://x.com/tamaneg2346/status/3",
            "user": { "id": 7, "name": "tamanegi@FANBOX", "nick": "tamanegi@FANBOX" },
        });
        let author = from_gallery_metadata(&meta, vec![], "twitter", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(
            author.handle.as_deref(),
            Some("tamaneg2346"),
            "the display name is not a handle, so the URL answers"
        );
        assert_eq!(author.name.as_deref(), Some("tamanegi@FANBOX"));
        assert_eq!(author.display(), "tamanegi@FANBOX");

        // a handle that only lives in `nick` is still accepted (defensive: some
        // shapes put the screen name there)
        let only_nick = json!({
            "category": "twitter",
            "tweet_id": 4,
            "user": { "id": 8, "nick": "asobinin" },
        });
        let author = from_gallery_metadata(&only_nick, vec![], "twitter", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.handle.as_deref(), Some("asobinin"));

        // a display name that *is* the handle is dropped, so captions cannot
        // print `**@x** (@x)`
        let same = json!({
            "category": "twitter",
            "tweet_id": 5,
            "user": { "id": 9, "name": "asobinin", "nick": "@Asobinin" },
        });
        let author = from_gallery_metadata(&same, vec![], "twitter", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.handle.as_deref(), Some("asobinin"));
        assert_eq!(author.name, None, "the same word twice is noise");
    }

    /// gallery-dl's *default* emits the raw GraphQL user object
    /// (`metadata-user = false` → `_transform_user = util.identity`), where the
    /// handle is `core.screen_name` and the display name `core.name`.
    #[test]
    fn the_raw_graphql_user_shape_is_understood_too() {
        let meta = json!({
            "category": "twitter",
            "tweet_id": 6,
            "user": {
                "rest_id": "11",
                "core": { "screen_name": "tamaneg2346", "name": "tamanegi@FANBOX" },
            },
        });
        let author = from_gallery_metadata(&meta, vec![], "twitter", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.source_id, "11", "rest_id is the numeric id");
        assert_eq!(author.handle.as_deref(), Some("tamaneg2346"));
        assert_eq!(author.name.as_deref(), Some("tamanegi@FANBOX"));
    }

    #[test]
    fn the_url_only_answers_for_a_twitter_profile_path() {
        assert_eq!(
            handle_from_url("https://twitter.com/SomeOne/status/1"),
            Some("SomeOne".into())
        );
        assert_eq!(
            handle_from_url("https://x.com/SomeOne/status/1?s=20"),
            Some("SomeOne".into())
        );
        // twitter's own non-profile paths, and other sites, are not handles
        assert_eq!(handle_from_url("https://x.com/i/status/1"), None);
        assert_eq!(handle_from_url("https://x.com/home"), None);
        assert_eq!(handle_from_url("https://t.me/night_art/42"), None);
        assert_eq!(handle_from_url("not a url"), None);
    }

    #[test]
    fn sensitive_flag_is_found_where_gallery_dl_nests_it() {
        let rating = |meta: Value| {
            from_gallery_metadata(&meta, vec![], "twitter", None)
                .unwrap()
                .rating
        };

        // flat, the usual tweet shape
        assert_eq!(
            rating(json!({"tweet_id": 1, "possibly_sensitive": true})),
            Rating::Explicit
        );
        // a retweet carries the original tweet in its own object
        assert_eq!(
            rating(json!({
                "tweet_id": 2,
                "retweet": {"tweet_id": 1, "possibly_sensitive": true},
            })),
            Rating::Explicit,
            "a nested retweet flag must not be lost"
        );
        // media items can be flagged one by one
        assert_eq!(
            rating(json!({
                "tweet_id": 3,
                "media": [{"url": "a.jpg", "sensitive": true}],
            })),
            Rating::Explicit
        );
        // extractors that hand the flag over as a string
        assert_eq!(
            rating(json!({"tweet_id": 4, "possibly_sensitive": "true"})),
            Rating::Explicit
        );

        // and an explicit "no" stays sfw: no false positives
        assert_eq!(
            rating(json!({
                "tweet_id": 5,
                "possibly_sensitive": false,
                "media": [{"sensitive": "no"}],
            })),
            Rating::Sfw
        );
    }

    #[test]
    fn tidy_flattens_source_html() {
        assert_eq!(
            tidy_description("first<br />second &amp; third").unwrap(),
            "first\nsecond & third"
        );
    }

    #[test]
    fn tidy_drops_tag_only_lines() {
        let out = tidy_description("hello\n\n\n#art #nsfw\n  world  \n").unwrap();
        assert_eq!(out, "hello\n\nworld");
        assert!(tidy_description("#only #tags").is_none());
    }

    #[test]
    fn tidy_strips_hashtags_and_mentions_and_caps_length() {
        let out = tidy_description("great art #drawing @friend\n\n\n\nmore #art").unwrap();
        assert_eq!(
            out, "great art\n\nmore",
            "tags removed, one blank line kept"
        );
        // a marker inside a token is not a tag
        assert_eq!(
            tidy_description("written in C#, by me@example.com").unwrap(),
            "written in C#, by me@example.com"
        );
        let long = "word ".repeat(400);
        let capped = tidy_description(&long).unwrap();
        assert!(
            capped.chars().count() <= DESCRIPTION_LIMIT,
            "got {} chars",
            capped.chars().count()
        );
        assert!(capped.ends_with('…'), "a cut body ends with an ellipsis");
    }

    #[test]
    fn pawchive_metadata_maps_composite_ids_creator_and_url() {
        let meta: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/pawchive_sidecar.json"))
                .unwrap();
        let post = from_gallery_metadata(&meta, vec![], "pawchive", None).unwrap();
        assert_eq!(post.source, "pawchive");
        assert_eq!(post.source_id, "patreon_176707628");
        assert_eq!(
            post.url.as_deref(),
            Some("https://pawchive.pw/patreon/user/2339026/post/176707628")
        );
        assert_eq!(post.rating, Rating::Explicit);
        assert_eq!(post.title.as_deref(), Some("Pulsar in the Sheets"));
        assert_eq!(post.description.as_deref(), Some("First & second"));
        assert_eq!(
            post.tags,
            vec![
                "cum".to_string(),
                "pulsar".to_string(),
                "sketch".to_string()
            ]
        );
        assert_eq!(
            post.posted_at.unwrap().to_rfc3339(),
            "2025-09-02T12:00:00+00:00"
        );
        let author = post.author.unwrap();
        assert_eq!(author.source_id, "patreon_2339026");
        assert_eq!(author.name.as_deref(), Some("Pulsar"));
        assert_eq!(author.handle.as_deref(), Some("pulsarbird"));
        assert_eq!(
            author.url.as_deref(),
            Some("https://pawchive.pw/patreon/user/2339026")
        );

        let mut untagged = meta;
        untagged["tags"] = json!([]);
        let post = from_gallery_metadata(&untagged, vec![], "pawchive", None).unwrap();
        assert_eq!(post.rating, Rating::Questionable);
    }

    #[test]
    fn patreon_metadata_maps_the_canonical_post_and_creator() {
        let meta: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/patreon_sidecar.json"))
                .unwrap();
        let post = from_gallery_metadata(&meta, vec![], "patreon", None).unwrap();
        assert_eq!(post.source, "patreon");
        assert_eq!(post.source_id, "987654321");
        assert_eq!(
            post.url.as_deref(),
            Some("https://www.patreon.com/posts/987654321"),
            "the canonical numeric post URL, not the slugged patreon_url"
        );
        assert_eq!(post.title.as_deref(), Some("Crimson Study"));
        assert_eq!(
            post.description.as_deref(),
            Some("first line\nsecond & third"),
            "HTML is flattened and hashtag-only lines are dropped"
        );
        assert_eq!(
            post.tags,
            vec![
                "sketch".to_string(),
                "portrait".to_string(),
                "art".to_string(),
                "wip".to_string()
            ]
        );
        assert_eq!(post.rating, Rating::Explicit);
        assert_eq!(
            post.posted_at.unwrap().to_rfc3339(),
            "2025-09-02T09:11:03+00:00",
            "the original ISO timestamp keeps its offset for checkpoints"
        );
        let author = post.author.unwrap();
        assert_eq!(author.source_id, "4242");
        assert_eq!(author.name.as_deref(), Some("Some Artist"));
        assert_eq!(author.handle.as_deref(), Some("someartist"));
        assert_eq!(
            author.url.as_deref(),
            Some("https://www.patreon.com/c/someartist/posts")
        );
    }

    #[test]
    fn patreon_rating_defaults_to_questionable_without_campaign_safety_data() {
        let rating = |meta: Value| {
            from_gallery_metadata(&meta, vec![], "patreon", None)
                .unwrap()
                .rating
        };
        // no campaign object at all: conservative, never an accidental SFW
        assert_eq!(
            rating(json!({"id": 1, "title": "Study"})),
            Rating::Questionable
        );
        // an explicit non-NSFW campaign keeps tag heuristics
        assert_eq!(
            rating(json!({
                "id": 2,
                "campaign": {"is_nsfw": false},
                "tags": ["landscape"],
            })),
            Rating::Sfw
        );
        assert_eq!(
            rating(json!({
                "id": 3,
                "campaign": {"is_nsfw": false},
                "tags": ["lingerie"],
            })),
            Rating::Questionable
        );
        // explicit tags and nested sensitive flags win even when the campaign
        // says it is not NSFW
        assert_eq!(
            rating(json!({
                "id": 4,
                "campaign": {"is_nsfw": false},
                "tags": ["nsfw"],
            })),
            Rating::Explicit
        );
        assert_eq!(
            rating(json!({
                "id": 5,
                "campaign": {"is_nsfw": false},
                "media": [{"url": "a.png", "sensitive": true}],
            })),
            Rating::Explicit
        );
        assert_eq!(
            rating(json!({"id": 6, "campaign": {"is_nsfw": true}})),
            Rating::Explicit
        );
    }

    #[test]
    fn patreon_author_uses_the_numeric_user_and_never_the_campaign_id() {
        // gallery-dl's included user object can omit `id`; `/user?u=` still
        // names the numeric user.
        let user = json!({
            "id": 7,
            "creator": {
                "full_name": "Some Artist",
                "url": "https://www.patreon.com/user?u=123",
            },
        });
        let author = from_gallery_metadata(&user, vec![], "patreon", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.source_id, "123");
        assert_eq!(author.handle, None);
        assert_eq!(
            author.url.as_deref(),
            Some("https://www.patreon.com/user?u=123")
        );

        // only campaign data: the vanity may identify the creator, the campaign
        // id must not become the user id
        let campaign = json!({
            "id": 8,
            "campaign": {
                "id": "777",
                "is_nsfw": false,
                "name": "Some Artist",
                "url": "https://www.patreon.com/c/someartist/posts",
            },
        });
        let author = from_gallery_metadata(&campaign, vec![], "patreon", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.source_id, "someartist");
        assert_eq!(author.name.as_deref(), Some("Some Artist"));
        assert_eq!(author.handle.as_deref(), Some("someartist"));

        // an unparseable legacy URL still keeps the name instead of rejecting
        let legacy = json!({
            "id": 9,
            "creator": {
                "full_name": "Some Artist",
                "url": "https://www.patreon.com/profile/legacy",
            },
        });
        let author = from_gallery_metadata(&legacy, vec![], "patreon", None)
            .unwrap()
            .author
            .unwrap();
        assert_eq!(author.source_id, "unknown");
        assert_eq!(author.name.as_deref(), Some("Some Artist"));
        assert_eq!(author.url, None);
    }

    #[test]
    fn patreon_rejects_a_non_numeric_post_identity() {
        assert!(
            from_gallery_metadata(
                &json!({"id": "crimson-study", "title": "Study"}),
                vec![],
                "patreon",
                None
            )
            .is_none()
        );
    }

    #[test]
    fn patreon_only_skips_an_explicit_false_visibility() {
        assert!(patreon_restricted(&json!({"current_user_can_view": false})));
        assert!(!patreon_restricted(&json!({"current_user_can_view": true})));
        assert!(!patreon_restricted(&json!({})), "missing is not restricted");
    }

    #[test]
    fn missing_id_is_rejected() {
        assert!(from_gallery_metadata(&json!({"title": "x"}), vec![], "pixiv", None).is_none());
    }

    #[test]
    fn a_sensitive_file_rates_the_post_without_a_metadata_flag() {
        // the flag lives on one image's sidecar, the tweet metadata is clean
        let meta = json!({ "tweet_id": 42, "username": "asobinin" });
        let files = vec![crate::source::PostFile {
            path: std::path::PathBuf::from("/tmp/a.png"),
            is_video: false,
            sensitive: true,
            meta: None,
        }];
        let post = from_gallery_metadata(&meta, files, "twitter", None).unwrap();
        assert_eq!(post.rating, Rating::Explicit);
    }
}
