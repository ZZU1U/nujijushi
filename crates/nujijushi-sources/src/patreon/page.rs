use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::Value;
use url::Url;

use super::{Error, ROOT, creator_ref, media_url_allowed, numeric_id, post_url};

#[derive(Debug)]
pub struct Post {
    pub id: String,
    pub url: String,
    pub title: Option<String>,
    pub content: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub adult: Option<bool>,
    pub author: Option<Author>,
    pub tags: Vec<String>,
    pub viewable: bool,
    pub media: Vec<Media>,
    pub needs_downloader: bool,
}

#[derive(Debug)]
pub struct Author {
    pub id: String,
    pub name: Option<String>,
    pub url: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug)]
pub struct Media {
    pub url: Url,
    pub extension: Option<String>,
    pub video: bool,
}

pub(super) fn campaign_id(html: &str) -> Result<String, Error> {
    bootstrap(html, "campaign")?
        .pointer("/data/id")
        .and_then(Value::as_str)
        .and_then(numeric_id)
        .ok_or(Error::Format("creator campaign ID"))
}

/// Patreon serves its JSON:API documents in a Next.js bootstrap. Older pages
/// used a `window.patreon` envelope; newer pages can stream it as Flight data.
pub(super) fn bootstrap(html: &str, key: &'static str) -> Result<Value, Error> {
    let mut flight = String::new();
    for script in html.split("<script").skip(1) {
        let Some((attrs, body)) = script.split_once('>') else {
            continue;
        };
        let Some((body, _)) = body.split_once("</script>") else {
            continue;
        };
        if (attrs.contains(r#"id="__NEXT_DATA__""#) || attrs.contains("id='__NEXT_DATA__'"))
            && let Ok(next) = serde_json::from_str::<Value>(body)
            && let Some(env) = next.pointer("/props/pageProps/bootstrapEnvelope")
            && let Some(resource) = env["pageBootstrap"]
                .get(key)
                .or_else(|| env["bootstrap"].get(key))
        {
            return Ok(resource.clone());
        }
        if let Some((_, tail)) = body.split_once("window.patreon")
            && let Some((_, json)) = tail.split_once('{')
            && let Some(value) = serde_json::Deserializer::from_str(&format!("{{{json}"))
                .into_iter::<Value>()
                .next()
                .and_then(Result::ok)
            && let Some(resource) = value["bootstrap"].get(key)
        {
            return Ok(resource.clone());
        }
        for tail in body.split("self.__next_f.push(").skip(1) {
            let value = serde_json::Deserializer::from_str(tail)
                .into_iter::<Value>()
                .next()
                .and_then(Result::ok);
            if let Some(text) = value.as_ref().and_then(|v| v[1].as_str()) {
                flight.push_str(text);
            }
        }
    }
    let marker = format!(r#"{{"value":{{"{key}":"#);
    flight
        .match_indices(&marker)
        .find_map(|(start, _)| {
            let json = &flight[start + marker.len()..];
            let value = serde_json::Deserializer::from_str(json)
                .into_iter::<Value>()
                .next()?
                .ok()?;
            value["data"].is_object().then_some(value)
        })
        .ok_or(Error::Format(key))
}

fn linked<'a>(row: &'a Value, key: &str) -> &'a Value {
    &row["relationships"][key]["data"]
}

fn included_attrs<'a>(included: &'a Value, link: &Value) -> Option<&'a Value> {
    let kind = link["type"].as_str()?;
    let id = link["id"].as_str()?;
    included
        .as_array()?
        .iter()
        .find(|row| row["type"].as_str() == Some(kind) && row["id"].as_str() == Some(id))
        .map(|row| &row["attributes"])
}

fn text(data: &Value, key: &str) -> Option<String> {
    data[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(super) fn post(row: &Value, included: &Value, expected: Option<&str>) -> Result<Post, Error> {
    let id = row["id"]
        .as_str()
        .and_then(numeric_id)
        .ok_or(Error::Format("post identity"))?;
    if row["type"] != "post" || expected.is_some_and(|expected| id != expected) {
        return Err(Error::Format("matching post ID"));
    }
    let attr = &row["attributes"];
    let viewable = attr["current_user_can_view"]
        .as_bool()
        .ok_or(Error::Format("post access status"))?;
    let campaign = included_attrs(included, linked(row, "campaign"));
    let user_link = linked(row, "user");
    let user = included_attrs(included, user_link);
    let author = user_link["id"].as_str().and_then(numeric_id).map(|id| {
        let name = user
            .and_then(|v| text(v, "full_name"))
            .or_else(|| campaign.and_then(|v| text(v, "name")));
        let url = [campaign, user]
            .into_iter()
            .flatten()
            .find_map(|v| {
                text(v, "url").and_then(|url| {
                    let url = Url::parse(ROOT).ok()?.join(&url).ok()?;
                    creator_ref(url.as_str()).map(|creator| creator.url())
                })
            })
            .or_else(|| Some(super::CreatorRef::User(id.clone()).url()));
        let description = campaign
            .and_then(|v| text(v, "summary"))
            .or_else(|| {
                user.and_then(|v| {
                    text(v, "about")
                        .or_else(|| text(v, "description"))
                        .or_else(|| text(v, "bio"))
                })
            })
            .or_else(|| campaign.and_then(|v| text(v, "one_liner")));
        Author {
            id,
            name,
            url,
            description,
        }
    });
    let url = post_url(&id);
    let tags = linked(row, "user_defined_tags")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tag| {
            (tag["type"] == "post_tag").then_some(())?;
            included_attrs(included, tag)
                .and_then(|data| text(data, "value"))
                .or_else(|| {
                    Some(
                        tag["id"]
                            .as_str()?
                            .strip_prefix("user_defined;")?
                            .to_owned(),
                    )
                })
        })
        .collect();
    let (media, needs_downloader) = if viewable {
        collect_media(row, included, attr)
    } else {
        (Vec::new(), false)
    };
    Ok(Post {
        id,
        url,
        title: text(attr, "title"),
        content: text(attr, "content").filter(|_| viewable),
        published_at: text(attr, "published_at").as_deref().and_then(|date| {
            DateTime::parse_from_rfc3339(date)
                .ok()
                .map(|date| date.with_timezone(&Utc))
        }),
        adult: campaign.and_then(|value| value["is_nsfw"].as_bool()),
        author,
        tags,
        viewable,
        media,
        needs_downloader,
    })
}

fn collect_media(row: &Value, included: &Value, attr: &Value) -> (Vec<Media>, bool) {
    let mut gallery = Gallery::default();
    for key in ["images", "attachments_media", "attachments"] {
        for item in linked(row, key).as_array().into_iter().flatten() {
            if let Some(file) = included_attrs(included, item) {
                gallery.add(file, &["download_url", "url"], key == "images", false);
            } else {
                gallery.needs_downloader = true;
            }
        }
    }
    let is_video = attr["post_type"].as_str().is_some_and(|kind| {
        kind.starts_with("video") && kind != "video_embed" || kind == "podcastVideo"
    });
    gallery.add(&attr["post_file"], &["url"], false, is_video);
    if is_video && !gallery.files.iter().any(|file| file.video) {
        gallery.needs_downloader = true;
    }
    if !is_video && linked(row, "images").as_array().is_none_or(Vec::is_empty) {
        gallery.add(&attr["image"], &["large_url"], true, false);
    }
    // Embedded third-party links aren't archive media. For Patreon-hosted
    // inline figures, delegate the full gallery if the HTML points at an
    // additional image we don't already have from the resource relations.
    if let Some(content) = attr["content"].as_str() {
        for tail in content.split("<figure").skip(1) {
            let Some(tag) = tail
                .split_once("<img ")
                .and_then(|(_, tail)| tail.split('>').next())
            else {
                continue;
            };
            let src = tag
                .split_once("src=\"")
                .and_then(|(_, s)| s.split('"').next());
            if let Some(url) = src.and_then(|s| Url::parse(&s.replace("&amp;", "&")).ok())
                && media_url_allowed(&url)
                && !gallery.seen.contains(&media_key(&url))
            {
                gallery.needs_downloader = true;
            }
        }
    } else if attr["content_json_string"]
        .as_str()
        .is_some_and(|s| s.contains("\"image\""))
    {
        gallery.needs_downloader = true;
    }
    (gallery.files, gallery.needs_downloader)
}

#[derive(Default)]
struct Gallery {
    files: Vec<Media>,
    seen: HashSet<String>,
    needs_downloader: bool,
}

impl Gallery {
    fn add(&mut self, file: &Value, keys: &[&str], image: bool, video: bool) {
        if file.is_null() {
            return;
        }
        let raw = keys.iter().find_map(|key| file[*key].as_str());
        let url = raw.and_then(|raw| Url::parse(ROOT).ok()?.join(raw).ok());
        let name = file["file_name"].as_str().or_else(|| file["name"].as_str());
        let ext = name
            .and_then(extension)
            .or_else(|| url.as_ref().and_then(|u| extension(u.path())));
        let mime = file["mimetype"]
            .as_str()
            .or_else(|| file["mime_type"].as_str());
        let kind = match ext.as_deref() {
            Some(
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "tiff" | "tif" | "jxl",
            ) => Some(false),
            Some("mp4" | "webm" | "m4v" | "mov" | "mkv") => Some(true),
            _ if video || mime.is_some_and(|s| s.starts_with("video/")) => Some(true),
            _ if image || mime.is_some_and(|s| s.starts_with("image/")) => Some(false),
            Some("m3u8") => Some(true),
            _ => None,
        };
        let Some(video) = kind else { return };
        let Some(url) = url.filter(media_url_allowed) else {
            self.needs_downloader = true;
            return;
        };
        if ext.as_deref() == Some("m3u8") || self.files.len() >= 100 {
            self.needs_downloader = true;
            return;
        }
        if self.seen.insert(media_key(&url)) {
            self.files.push(Media {
                url,
                extension: ext,
                video,
            });
        }
    }
}

fn media_key(url: &Url) -> String {
    if let Some(hash) = url
        .path()
        .split('/')
        .find(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return hash.to_ascii_lowercase();
    }
    let mut key = url.clone();
    key.set_fragment(None);
    if !super::site(url) {
        key.set_query(None);
    }
    key.to_string()
}

fn extension(name: &str) -> Option<String> {
    let suffix = name.rsplit('/').next()?.rsplit_once('.')?.1;
    (suffix.len() <= 8 && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| suffix.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_legacy_bootstrap_and_split_flight_campaign() {
        let legacy = r#"<script>window.patreon = wrapInProxy({"bootstrap":{"campaign":{"data":{"type":"campaign","id":"456"}}},"apiServer":"www.patreon.com"});</script>"#;
        assert_eq!(campaign_id(legacy).unwrap(), "456");
        let first = serde_json::json!([1, "15:[\"$\",{\"value\":{\"campaign\":"]);
        let last = serde_json::json!([1, "{\"data\":{\"type\":\"campaign\",\"id\":\"123\"}}}}]"]);
        let flight = format!(
            "<script>self.__next_f.push({first})</script><script>self.__next_f.push({last})</script>"
        );
        assert_eq!(campaign_id(&flight).unwrap(), "123");
    }

    #[test]
    fn rejects_download_origins_that_are_not_patreon() {
        for bad in [
            "https://patreonusercontent.com.invalid.test/a",
            "http://c10.patreonusercontent.com/a",
            "https://c10.patreonusercontent.com:456/a",
            "https://127.0.0.1/a",
            "https://www.patreon.com/api/posts",
        ] {
            assert!(!media_url_allowed(&bad.parse().unwrap()), "{bad}");
        }
        for good in [
            "https://c10.patreonusercontent.com/a.png",
            "https://www.patreon.com/file?h=1&i=2",
        ] {
            assert!(media_url_allowed(&good.parse().unwrap()), "{good}");
        }
    }
}
