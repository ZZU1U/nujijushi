//! Read-only access to Pixiv's web artwork and creator endpoints.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

use chrono::{DateTime, Utc};
use reqwest::header::{ACCEPT, COOKIE, HeaderValue, REFERER};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;
use url::Url;

const ORIGIN: &str = "https://www.pixiv.net";
const SUMMARY_BATCH: usize = 48;
const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_UGOIRA_FRAMES: usize = 1000;
const MAX_UGOIRA_DELAY_MS: u32 = 60_000;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Pixiv requires a valid session with access to this content")]
    Authentication,
    #[error("Pixiv rate limit exceeded")]
    RateLimited,
    #[error("Pixiv artwork or creator is unavailable")]
    Unavailable,
    #[error("Pixiv request failed (HTTP {0})")]
    Http(StatusCode),
    #[error("Pixiv request timed out")]
    Timeout,
    #[error("Pixiv request failed")]
    Transport,
    #[error("Pixiv returned invalid or incomplete {0}")]
    InvalidResponse(&'static str),
    #[error("Pixiv returned incomplete creator summaries")]
    MissingSummaries,
    #[error("Pixiv did not provide all original artwork pages")]
    MissingOriginal,
}

pub struct Pixiv {
    http: Client,
    cookie: Option<HeaderValue>,
    origin: String,
}

pub struct Artist {
    pub id: u64,
    pub name: String,
    pub account: Option<String>,
}

pub struct Artwork {
    pub id: u64,
    pub artist: Artist,
    pub title: String,
    pub description: String,
    pub published_at: DateTime<Utc>,
    pub restriction: u8,
    pub ai_type: u8,
    pub tags: Vec<String>,
    pub pages: Vec<Original>,
    pub animation: Option<Animation>,
    pub metadata: Value,
}

pub struct Original {
    pub url: Url,
    pub width: u32,
    pub height: u32,
}

pub struct Animation {
    pub archive: Url,
    pub frames: Vec<Frame>,
}

pub struct Frame {
    pub file: String,
    pub delay: u32,
}

pub struct FeedItem {
    pub id: u64,
    pub published_at: DateTime<Utc>,
}

pub fn artwork_url(id: u64) -> String {
    format!("{ORIGIN}/artworks/{id}")
}

pub fn artwork_id(input: &str) -> Option<u64> {
    let url = Url::parse(input).ok()?;
    if !matches!(url.host_str(), Some("pixiv.net" | "www.pixiv.net"))
        || !matches!(url.scheme(), "http" | "https")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
    match segments.as_slice() {
        ["artworks" | "i", id] => parse_id(id),
        [locale, "artworks", id]
            if (locale.len() == 2 && locale.bytes().all(|b| b.is_ascii_lowercase()))
                || matches!(*locale, "zh-cn" | "zh-tw") =>
        {
            parse_id(id)
        }
        ["member_illust.php"] => {
            let mut ids = url.query_pairs().filter(|(key, _)| key == "illust_id");
            let (_, id) = ids.next()?;
            (ids.next().is_none()).then(|| parse_id(&id)).flatten()
        }
        _ => None,
    }
}

impl Pixiv {
    /// Supply a client with redirects disabled. The session header is sensitive
    /// and belongs only on the fixed Pixiv metadata origin.
    pub fn new(http: Client, mut cookie: Option<HeaderValue>) -> Self {
        if let Some(value) = &mut cookie {
            value.set_sensitive(true);
        }
        Self {
            http,
            cookie,
            origin: ORIGIN.into(),
        }
    }

    #[cfg(feature = "test-support")]
    pub fn with_test_origin(mut self, origin: &Url) -> Self {
        self.origin = origin.origin().ascii_serialization();
        self
    }

    pub async fn artwork(&self, id: u64) -> Result<Artwork, Error> {
        let metadata = self.artwork_detail(id).await?;
        let detail: Detail = decode(metadata.clone(), "artwork detail")?;
        if detail.id != id {
            return Err(Error::InvalidResponse("artwork identity"));
        }
        let animation = match detail.kind {
            0 | 1 => None,
            2 => Some(self.ugoira(id).await?),
            _ => return Err(Error::InvalidResponse("artwork type")),
        };
        let pages = if animation.is_some() {
            Vec::new()
        } else {
            if detail.page_count == 0 {
                return Err(Error::MissingOriginal);
            }
            let pages = if detail.page_count == 1 {
                vec![Page {
                    urls: detail.urls,
                    width: detail.width,
                    height: detail.height,
                }]
            } else {
                decode(
                    self.get(&format!("/ajax/illust/{id}/pages"), &[], "artwork pages")
                        .await?,
                    "artwork pages",
                )?
            };
            if pages.len() != detail.page_count {
                return Err(Error::MissingOriginal);
            }
            pages
        };
        let mut seen_urls = BTreeSet::new();
        let mut originals = Vec::with_capacity(pages.len());
        for Page {
            urls,
            width,
            height,
        } in pages
        {
            let url = urls
                .original
                .and_then(|raw| Url::parse(&raw).ok())
                .filter(is_original)
                .ok_or(Error::MissingOriginal)?;
            if !seen_urls.insert(url.clone()) {
                return Err(Error::MissingOriginal);
            }
            originals.push(Original { url, width, height });
        }
        Ok(Artwork {
            id,
            artist: Artist {
                id: detail.user_id,
                name: detail.user_name,
                account: detail.user_account,
            },
            title: detail.title,
            description: detail.description,
            published_at: detail.create_date,
            restriction: detail.x_restrict,
            ai_type: detail.ai_type.unwrap_or_default(),
            tags: detail.tags.tags.into_iter().map(|item| item.tag).collect(),
            pages: originals,
            animation,
            metadata,
        })
    }

    async fn ugoira(&self, id: u64) -> Result<Animation, Error> {
        let meta = self
            .get(
                &format!("/ajax/illust/{id}/ugoira_meta"),
                &[],
                "ugoira metadata",
            )
            .await?;
        ugoira_animation(decode(meta, "ugoira metadata")?, id)
    }

    pub async fn artwork_artist(&self, id: u64) -> Result<Artist, Error> {
        let detail: ArtworkArtist = decode(self.artwork_detail(id).await?, "artwork author")?;
        if detail.id != id {
            return Err(Error::InvalidResponse("artwork identity"));
        }
        Ok(Artist {
            id: detail.user_id,
            name: detail.user_name,
            account: detail.user_account,
        })
    }

    async fn artwork_detail(&self, id: u64) -> Result<Value, Error> {
        self.get(&format!("/ajax/illust/{id}"), &[], "artwork detail")
            .await
    }

    pub async fn creator_index(&self, id: u64) -> Result<BTreeSet<u64>, Error> {
        let index: Profile = decode(
            self.get(
                &format!("/ajax/user/{id}/profile/all"),
                &[],
                "creator listing",
            )
            .await?,
            "creator listing",
        )?;
        index
            .illusts
            .ids()
            .chain(index.manga.ids())
            .map(|key| parse_id(&key).ok_or(Error::InvalidResponse("creator artwork ID")))
            .collect()
    }

    pub async fn creator_summaries(&self, id: u64, ids: &[u64]) -> Result<Vec<FeedItem>, Error> {
        let path = format!("/ajax/user/{id}/profile/illusts");
        let mut result = Vec::with_capacity(ids.len());
        for batch in ids.chunks(SUMMARY_BATCH) {
            let mut params = vec![
                ("work_category", "illustManga".into()),
                ("is_first_page", "0".into()),
            ];
            params.extend(batch.iter().map(|id| ("ids[]", id.to_string())));
            let summaries: Summaries = decode(
                self.get(&path, &params, "creator summaries").await?,
                "creator summaries",
            )?;
            for (key, summary) in summaries.works {
                if key != summary.id.to_string()
                    || !batch.contains(&summary.id)
                    || summary.user_id != id
                {
                    return Err(Error::InvalidResponse("creator artwork identity"));
                }
                result.push(FeedItem {
                    id: summary.id,
                    published_at: summary.create_date,
                });
            }
        }
        if result.len() != ids.len() {
            Err(Error::MissingSummaries)
        } else {
            Ok(result)
        }
    }

    async fn get(
        &self,
        path: &str,
        query: &[(&str, String)],
        operation: &'static str,
    ) -> Result<Value, Error> {
        let mut request = self
            .http
            .get(format!("{}{path}", self.origin))
            .query(query)
            .header(ACCEPT, "application/json")
            .header(REFERER, ORIGIN);
        if let Some(cookie) = &self.cookie {
            request = request.header(COOKIE, cookie.clone());
        }
        let mut response = request.send().await.map_err(transport)?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Error::Authentication),
            StatusCode::NOT_FOUND | StatusCode::GONE => return Err(Error::Unavailable),
            StatusCode::TOO_MANY_REQUESTS => return Err(Error::RateLimited),
            status if !status.is_success() => return Err(Error::Http(status)),
            _ => {}
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if chunk.len() > MAX_JSON_BYTES - bytes.len() {
                return Err(Error::InvalidResponse(operation));
            }
            bytes.extend_from_slice(&chunk);
        }
        let envelope: Envelope =
            serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse(operation))?;
        if !envelope.error {
            return envelope.body.ok_or(Error::InvalidResponse(operation));
        }
        let message = envelope.message.unwrap_or_default().to_ascii_lowercase();
        if message.contains("rate limit") || message.contains("too many requests") {
            return Err(Error::RateLimited);
        }
        if message.contains("login")
            || message.contains("log in")
            || message.contains("sign in")
            || (self.cookie.is_some() && message == "an unknown error occurred")
        {
            return Err(Error::Authentication);
        }
        Err(Error::Unavailable)
    }
}

fn transport(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Transport
    }
}

fn is_original(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("i.pximg.net")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/img-original/")
}

fn is_ugoira_archive(url: &Url, id: u64) -> bool {
    if url.scheme() != "https"
        || url.host_str() != Some("i.pximg.net")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().starts_with("/img-zip-ugoira/")
    {
        return false;
    }
    let Some(name) = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
    else {
        return false;
    };
    let prefix = format!("{id}_ugoira");
    name.starts_with(&prefix) && name.ends_with(".zip")
}

fn is_frame_file(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return false;
    }
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty() && matches!(extension, "jpg" | "jpeg" | "png")
}

fn ugoira_animation(meta: UgoiraMeta, id: u64) -> Result<Animation, Error> {
    let raw = meta
        .original_src
        .as_deref()
        .or(meta.src.as_deref())
        .ok_or(Error::InvalidResponse("ugoira archive"))?;
    let archive = Url::parse(raw).map_err(|_| Error::InvalidResponse("ugoira archive"))?;
    if !is_ugoira_archive(&archive, id) {
        return Err(Error::InvalidResponse("ugoira archive"));
    }
    if meta.frames.is_empty() || meta.frames.len() > MAX_UGOIRA_FRAMES {
        return Err(Error::InvalidResponse("ugoira frames"));
    }
    let mut seen = BTreeSet::new();
    let mut frames = Vec::with_capacity(meta.frames.len());
    for frame in meta.frames {
        if !is_frame_file(&frame.file) || !seen.insert(frame.file.clone()) {
            return Err(Error::InvalidResponse("ugoira frames"));
        }
        if frame.delay == 0 || frame.delay > MAX_UGOIRA_DELAY_MS {
            return Err(Error::InvalidResponse("ugoira frame delay"));
        }
        frames.push(Frame {
            file: frame.file,
            delay: frame.delay,
        });
    }
    Ok(Animation { archive, frames })
}

fn parse_id(value: &str) -> Option<u64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<NonZeroU64>().ok().map(NonZeroU64::get)
}

fn deserialize_id<'de, D: Deserializer<'de>>(de: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(NonZeroU64),
        Text(String),
    }
    match Id::deserialize(de)? {
        Id::Number(id) => Ok(id.get()),
        Id::Text(text) => {
            parse_id(&text).ok_or_else(|| serde::de::Error::custom("invalid Pixiv ID"))
        }
    }
}

fn decode<T: DeserializeOwned>(value: Value, operation: &'static str) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|_| Error::InvalidResponse(operation))
}

#[derive(Deserialize)]
struct Envelope {
    error: bool,
    body: Option<Value>,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArtworkArtist {
    #[serde(deserialize_with = "deserialize_id")]
    id: u64,
    #[serde(deserialize_with = "deserialize_id")]
    user_id: u64,
    user_name: String,
    user_account: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    #[serde(deserialize_with = "deserialize_id")]
    id: u64,
    #[serde(deserialize_with = "deserialize_id")]
    user_id: u64,
    user_name: String,
    user_account: Option<String>,
    title: String,
    description: String,
    create_date: DateTime<Utc>,
    x_restrict: u8,
    ai_type: Option<u8>,
    #[serde(rename = "illustType")]
    kind: u8,
    page_count: usize,
    width: u32,
    height: u32,
    #[serde(default)]
    urls: ImageUrls,
    tags: Tags,
}

#[derive(Default, Deserialize)]
struct ImageUrls {
    original: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    urls: ImageUrls,
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct Tags {
    tags: Vec<Tag>,
}

#[derive(Deserialize)]
struct Tag {
    tag: String,
}

#[derive(Deserialize)]
struct Profile {
    illusts: ArtworkIds,
    manga: ArtworkIds,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ArtworkIds {
    Map(BTreeMap<String, ()>),
    Empty([(); 0]),
}

impl ArtworkIds {
    fn ids(self) -> impl Iterator<Item = String> {
        match self {
            Self::Map(ids) => ids.into_keys(),
            Self::Empty([]) => BTreeMap::new().into_keys(),
        }
    }
}

#[derive(Deserialize)]
struct Summaries {
    works: BTreeMap<String, Summary>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    #[serde(deserialize_with = "deserialize_id")]
    id: u64,
    #[serde(deserialize_with = "deserialize_id")]
    user_id: u64,
    create_date: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UgoiraMeta {
    #[serde(default)]
    original_src: Option<String>,
    #[serde(default)]
    src: Option<String>,
    #[serde(default)]
    frames: Vec<UgoiraFrame>,
}

#[derive(Deserialize)]
struct UgoiraFrame {
    file: String,
    delay: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_individual_artwork_links_only() {
        for input in [
            "https://www.pixiv.net/artworks/42",
            "https://www.pixiv.net/en/artworks/42?p=3",
            "https://pixiv.net/i/42",
            "https://www.pixiv.net/member_illust.php?mode=medium&illust_id=42",
        ] {
            assert_eq!(artwork_id(input), Some(42));
        }
        for input in [
            "https://www.pixiv.net/users/42",
            "https://www.pixiv.net/novel/show.php?id=42",
            "https://www.pixiv.net/artworks/0",
            "https://pixiv.net.evil.test/artworks/42",
            "https://someone@pixiv.net/artworks/42",
            "https://www.pixiv.net/member_illust.php?illust_id=42&illust_id=43",
        ] {
            assert_eq!(artwork_id(input), None);
        }
    }

    fn ugoira_meta(id: u64) -> Value {
        json!({
            "src": format!(
                "https://i.pximg.net/img-zip-ugoira/img/2019/05/01/00/00/00/{id}_ugoira600x600.zip"
            ),
            "originalSrc": format!(
                "https://i.pximg.net/img-zip-ugoira/img/2019/05/01/00/00/00/{id}_ugoira1920x1080.zip"
            ),
            "mime_type": "image/jpeg",
            "frames": [
                {"file": "000000.jpg", "delay": 30},
                {"file": "000001.jpeg", "delay": 40},
                {"file": "000002.png", "delay": 50}
            ]
        })
    }

    fn decode_animation(body: Value, id: u64) -> Result<Animation, Error> {
        ugoira_animation(decode(body, "ugoira metadata")?, id)
    }

    fn frame_batch(count: usize) -> Value {
        Value::Array(
            (0..count)
                .map(|index| json!({"file": format!("{index:06}.jpg"), "delay": 10}))
                .collect(),
        )
    }

    #[test]
    fn decodes_ugoira_animation_metadata() {
        let animation = decode_animation(ugoira_meta(148578604), 148578604).unwrap();
        assert_eq!(
            animation.archive.as_str(),
            "https://i.pximg.net/img-zip-ugoira/img/2019/05/01/00/00/00/148578604_ugoira1920x1080.zip"
        );
        let frames: Vec<_> = animation
            .frames
            .iter()
            .map(|frame| (frame.file.as_str(), frame.delay))
            .collect();
        assert_eq!(
            frames,
            [("000000.jpg", 30), ("000001.jpeg", 40), ("000002.png", 50)]
        );
    }

    #[test]
    fn falls_back_to_the_resized_archive_only_without_an_original() {
        let mut body = ugoira_meta(7);
        let _ = body.as_object_mut().unwrap().remove("originalSrc");
        let animation = decode_animation(body, 7).unwrap();
        assert!(animation.archive.as_str().ends_with("/7_ugoira600x600.zip"));

        let mut body = ugoira_meta(7);
        let _ = body
            .as_object_mut()
            .unwrap()
            .insert("originalSrc".into(), json!("https://example.test/7.zip"));
        assert!(matches!(
            decode_animation(body, 7),
            Err(Error::InvalidResponse("ugoira archive"))
        ));
    }

    #[test]
    fn rejects_unsafe_archive_urls() {
        for url in [
            "http://i.pximg.net/img-zip-ugoira/a/7_ugoira600x600.zip",
            "https://i.pximg.net.evil.test/img-zip-ugoira/a/7_ugoira600x600.zip",
            "https://user@i.pximg.net/img-zip-ugoira/a/7_ugoira600x600.zip",
            "https://i.pximg.net:8443/img-zip-ugoira/a/7_ugoira600x600.zip",
            "https://i.pximg.net/img-original/a/7_ugoira600x600.zip",
            "https://i.pximg.net/img-zip-ugoira/a/7_ugoira600x600.png",
            "https://i.pximg.net/img-zip-ugoira/a/8_ugoira600x600.zip",
            "https://i.pximg.net/img-zip-ugoira/a/7_ugoira600x600.zip?download=1",
            "https://i.pximg.net/img-zip-ugoira/a/7_ugoira600x600.zip#frames",
            "https://i.pximg.net/img-zip-ugoira/",
        ] {
            let mut body = ugoira_meta(7);
            let _ = body
                .as_object_mut()
                .unwrap()
                .insert("originalSrc".into(), json!(url));
            assert!(
                matches!(
                    decode_animation(body, 7),
                    Err(Error::InvalidResponse("ugoira archive"))
                ),
                "{url} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_invalid_frame_names() {
        for file in [
            "",
            ".",
            "..",
            "../000000.jpg",
            "frames/000000.jpg",
            "frames\\000000.jpg",
            "/000000.jpg",
            ".jpg",
            "000000",
            "000000.gif",
            "000000.JPG",
            "000000.jpg\u{0}",
            "000 000.jpg",
        ] {
            let mut body = ugoira_meta(7);
            body["frames"] = json!([{"file": file, "delay": 30}]);
            assert!(
                matches!(
                    decode_animation(body, 7),
                    Err(Error::InvalidResponse("ugoira frames"))
                ),
                "{file:?} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_duplicate_frames_and_invalid_delays() {
        let mut body = ugoira_meta(7);
        body["frames"] = json!([
            {"file": "000000.jpg", "delay": 30},
            {"file": "000000.jpg", "delay": 40}
        ]);
        assert!(matches!(
            decode_animation(body, 7),
            Err(Error::InvalidResponse("ugoira frames"))
        ));

        for delay in [0, MAX_UGOIRA_DELAY_MS + 1] {
            let mut body = ugoira_meta(7);
            body["frames"] = json!([{"file": "000000.jpg", "delay": delay}]);
            assert!(
                matches!(
                    decode_animation(body, 7),
                    Err(Error::InvalidResponse("ugoira frame delay"))
                ),
                "delay {delay} should be rejected"
            );
        }
    }

    #[test]
    fn bounds_the_frame_count() {
        let mut body = ugoira_meta(7);
        body["frames"] = frame_batch(MAX_UGOIRA_FRAMES);
        assert_eq!(
            decode_animation(body, 7).unwrap().frames.len(),
            MAX_UGOIRA_FRAMES
        );

        let mut body = ugoira_meta(7);
        body["frames"] = frame_batch(MAX_UGOIRA_FRAMES + 1);
        assert!(matches!(
            decode_animation(body, 7),
            Err(Error::InvalidResponse("ugoira frames"))
        ));
    }

    #[test]
    fn rejects_incomplete_ugoira_metadata() {
        assert!(matches!(
            decode_animation(json!({"frames": [{"file": "000000.jpg", "delay": 30}]}), 7),
            Err(Error::InvalidResponse("ugoira archive"))
        ));
        assert!(matches!(
            decode_animation(json!({"originalSrc": ugoira_meta(7)["originalSrc"]}), 7),
            Err(Error::InvalidResponse("ugoira frames"))
        ));
        let mut body = ugoira_meta(7);
        body["frames"] = json!([{"file": "000000.jpg"}]);
        assert!(matches!(
            decode_animation(body, 7),
            Err(Error::InvalidResponse("ugoira metadata"))
        ));
    }

    #[test]
    fn decodes_the_explicit_ai_generated_flag() {
        let body = json!({
            "id": 7,
            "userId": 3,
            "userName": "artist",
            "title": "title",
            "description": "description",
            "createDate": "2024-05-01T12:00:00+00:00",
            "xRestrict": 0,
            "aiType": 2,
            "illustType": 0,
            "pageCount": 1,
            "width": 10,
            "height": 10,
            "urls": {"original": "https://i.pximg.net/img-original/7_p0.png"},
            "tags": {"tags": [{"tag": "original"}]}
        });
        let detail: Detail = decode(body.clone(), "artwork detail").unwrap();
        assert_eq!(detail.ai_type, Some(2));

        let mut missing = body;
        missing.as_object_mut().unwrap().remove("aiType");
        let detail: Detail = decode(missing, "artwork detail").unwrap();
        assert_eq!(detail.ai_type, None, "an absent flag is not a signal");

        let null = json!({
            "id": 7,
            "userId": 3,
            "userName": "artist",
            "title": "title",
            "description": "description",
            "createDate": "2024-05-01T12:00:00+00:00",
            "xRestrict": 0,
            "aiType": null,
            "illustType": 0,
            "pageCount": 1,
            "width": 10,
            "height": 10,
            "urls": {"original": "https://i.pximg.net/img-original/7_p0.png"},
            "tags": {"tags": [{"tag": "original"}]}
        });
        let detail: Detail = decode(null, "artwork detail").unwrap();
        assert_eq!(detail.ai_type, None, "an explicit null is not a signal");
    }
}
