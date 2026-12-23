//! Form payloads posted by the admin UI.

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct LoginForm {
    #[serde(default)]
    pub csrf: String,
    pub token: String,
    #[serde(default)]
    pub next: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AppLoginForm {
    /// Raw `Telegram.WebApp.initData` query string.
    pub init_data: String,
}

/// Cursor pagination for job lists. The app uses 10–20 rows per page; the
/// desktop admin keeps its previous larger default.
#[derive(Debug, Default, Deserialize)]
pub struct JobPageQuery {
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PostFilter {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub nsfw: Option<String>,
    pub ai: Option<String>,
    /// `yes` = only posts already out, `all` = include them; absent = hide them.
    #[serde(default)]
    pub sent: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    /// `recommended` ranks unreviewed posts server-side; omitted/empty keeps
    /// the default newest-first grid.
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub setup: bool,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub page: Option<i64>,
    #[serde(default)]
    pub per_page: Option<String>,
    pub cursor: Option<String>,
    #[serde(default)]
    pub flash: Option<String>,
    pub next: Option<String>,
}

pub const POST_PAGE_SIZES: [i64; 3] = [24, 48, 96];

pub fn post_page_size(value: &str) -> Option<i64> {
    value
        .parse()
        .ok()
        .filter(|size| POST_PAGE_SIZES.contains(size))
}

/// Parse a comma-separated `tag` value in URL order: trimmed, unique, at most 8.
pub fn selected_tags(raw: Option<&str>) -> Vec<String> {
    let mut tags = Vec::new();
    for tag in raw.unwrap_or("").split(',') {
        let tag = tag.trim();
        if tag.is_empty() || tags.iter().any(|selected| selected == tag) {
            continue;
        }
        if tags.len() == 8 {
            break;
        }
        tags.push(tag.to_string());
    }
    tags
}

/// Ordering requested by the posts grid. The default keeps the historical
/// newest-first order; `recommended` ranks unreviewed posts by predicted
/// approval likelihood on the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PostSort {
    #[default]
    Newest,
    Recommended,
}

impl PostFilter {
    pub fn selected_tags(&self) -> Vec<String> {
        selected_tags(self.tag.as_deref())
    }

    /// Validate the optional `sort` query parameter.
    ///
    /// Only `recommended` is accepted as a non-default order. An unknown value
    /// is a request error rather than silently falling back to the default, so
    /// a typo never looks like a successful Recommended view.
    pub fn post_sort(&self) -> Result<PostSort, &'static str> {
        match self.sort.as_deref().map(str::trim) {
            None | Some("") => Ok(PostSort::Newest),
            Some("recommended") => Ok(PostSort::Recommended),
            Some(_) => Err("Unknown posts sort. Use sort=recommended or leave it empty."),
        }
    }

    /// Toggle one tag, or clear all tags when `tag` is `None`.
    pub fn tag_url(&self, tag: Option<&str>) -> String {
        let mut tags = self.selected_tags();
        match tag.map(str::trim).filter(|tag| !tag.is_empty()) {
            Some(tag) => {
                if let Some(position) = tags.iter().position(|selected| selected == tag) {
                    tags.remove(position);
                } else if tags.len() < 8 {
                    tags.push(tag.to_string());
                }
            }
            None => tags.clear(),
        }
        let mut query = self.filter_query(&tags);
        let query = query.finish();
        if query.is_empty() {
            "/posts".into()
        } else {
            format!("/posts?{query}")
        }
    }

    fn filter_query(&self, tags: &[String]) -> url::form_urlencoded::Serializer<'static, String> {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in [
            ("search", &self.search),
            ("state", &self.state),
            ("source", &self.source),
            ("nsfw", &self.nsfw),
            ("ai", &self.ai),
            ("sent", &self.sent),
            ("sort", &self.sort),
        ] {
            if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
                query.append_pair(key, value);
            }
        }
        if self.setup {
            query.append_pair("setup", "true");
        }
        if !tags.is_empty() {
            query.append_pair("tag", &tags.join(","));
        }
        query
    }

    pub fn page_url(&self, page: i64, per_page: i64) -> String {
        let mut query = self.filter_query(&self.selected_tags());
        query.append_pair("per_page", &per_page.to_string());
        query.append_pair("page", &page.to_string());
        format!("/posts?{}", query.finish())
    }
}

/// Raw form map: checkbox lists arrive as repeated keys (`sel_<id>`).
pub type FormMap = std::collections::HashMap<String, String>;

pub fn field<'a>(form: &'a FormMap, key: &str) -> Option<&'a str> {
    form.get(key).map(|value| value.as_str())
}

/// IDs selected in a list form (`sel_12=on`).
pub fn selected_ids(form: &FormMap) -> Vec<i64> {
    let mut ids: Vec<i64> = form
        .keys()
        .filter_map(|key| key.strip_prefix("sel_"))
        .filter_map(|raw| raw.parse::<i64>().ok())
        .collect();
    ids.sort_unstable();
    ids
}

/// Deserialize an optional number from a field the browser may submit empty.
///
/// `<select><option value="">` and a cleared `<input type=number>` are sent as
/// `name=`, and serde's plain `Option<i64>` rejects the empty string — which
/// failed the *whole* form body ("cannot parse integer from empty string") and
/// turned e.g. "import these links, don't queue them" into an error page.
pub fn empty_as_none<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw {
        None => Ok(None),
        Some(text) if text.trim().is_empty() => Ok(None),
        Some(text) => text
            .trim()
            .parse::<T>()
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Deserialize)]
pub struct PostDetailQuery {
    pub flash: Option<String>,
    pub section: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PostDelete {
    #[serde(default)]
    pub csrf: String,
    pub imported_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
pub struct PostEdit {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub rating: Option<String>,
    /// auto | yes | no
    #[serde(default)]
    pub nsfw: Option<String>,
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub approval_points: Option<i64>,
    #[serde(default)]
    pub csrf: String,
}

#[derive(Debug, Deserialize)]
pub struct PostTagAction {
    #[serde(default)]
    pub csrf: String,
    pub tag_id: Option<i64>,
    pub tags: Option<String>,
    pub action: String,
}

#[derive(Debug, Deserialize)]
pub struct TemplatePreviewForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub template_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ChannelForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub alias: Option<String>,
    pub title: String,
    pub tg_id: String,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub interval_minutes: Option<i64>,
    #[serde(default)]
    pub active_from: Option<String>,
    #[serde(default)]
    pub active_to: Option<String>,
    #[serde(default)]
    pub tz: Option<String>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub daily_cap: Option<i64>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub jitter_secs: Option<i64>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub artist_cooldown: Option<i64>,
    #[serde(default)]
    pub shuffle_queue: Option<String>,
    #[serde(default)]
    pub adaptive_pacing: Option<String>,
    #[serde(default)]
    pub balance_queue: Option<String>,
    #[serde(default)]
    pub auto_cover: Option<String>,
    #[serde(default)]
    pub nsfw_policy: Option<String>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub min_media: Option<i64>,
    #[serde(default)]
    pub blocked_tags: Option<String>,
    #[serde(default)]
    pub required_tags: Option<String>,
    #[serde(default)]
    pub tag_style: Option<String>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub max_tags: Option<i64>,
    #[serde(default)]
    pub attribution: Option<String>,
    #[serde(default)]
    pub template_name: Option<String>,
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub silent: Option<String>,
    #[serde(default)]
    pub protect: Option<String>,
    #[serde(default)]
    pub include_source_tag: Option<String>,
    #[serde(default)]
    pub enabled: Option<String>,
}

impl ChannelForm {
    pub fn flag(value: &Option<String>) -> bool {
        matches!(value.as_deref(), Some("on" | "true" | "1" | "yes"))
    }
}

#[derive(Debug, Deserialize)]
pub struct ImportForm {
    #[serde(default)]
    pub csrf: String,
    /// One target per line (URL or path), also accepts pasted encoded line breaks.
    pub targets: String,
    #[serde(default)]
    pub reuse_active: bool,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub channel: Option<i64>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub priority: Option<i64>,
}

impl ImportForm {
    pub fn target_list(&self) -> Vec<String> {
        self.targets
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .flat_map(crate::source::split_pasted_links)
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect()
    }
}

#[derive(Debug, Deserialize)]
pub struct QueueAction {
    pub id: i64,
    /// skip | pin | unpin | reset | remove | delivered | not_delivered
    pub action: String,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub channel: Option<i64>,
    #[serde(default, deserialize_with = "empty_as_none")]
    pub message_id: Option<i32>,
    #[serde(default)]
    pub csrf: String,
}

#[derive(Debug, Deserialize)]
pub struct SimpleAction {
    pub action: String,
    #[serde(default)]
    pub csrf: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_values_are_trimmed_deduplicated_and_capped_at_eight() {
        assert!(selected_tags(None).is_empty());
        assert!(selected_tags(Some(" , ,")).is_empty());
        assert_eq!(
            selected_tags(Some("a, b , a,, c,d,e,f,g,h,i")),
            vec!["a", "b", "c", "d", "e", "f", "g", "h"]
        );
    }

    #[test]
    fn reads_selected_ids() {
        let mut form = FormMap::new();
        form.insert("sel_3".into(), "on".into());
        form.insert("sel_1".into(), "on".into());
        form.insert("action".into(), "approve".into());
        form.insert("sel_bad".into(), "on".into());
        assert_eq!(selected_ids(&form), vec![1, 3]);
    }

    #[test]
    fn splits_import_targets() {
        let form = ImportForm {
            csrf: String::new(),
            targets: "https://x/1\n\n # comment\nhttps://x/2%0Ahttps://x/3  \n".into(),
            reuse_active: false,
            channel: None,
            priority: None,
        };
        assert_eq!(
            form.target_list(),
            vec!["https://x/1", "https://x/2", "https://x/3"]
        );
    }

    #[test]
    fn checkbox_flags() {
        assert!(ChannelForm::flag(&Some("on".into())));
        assert!(!ChannelForm::flag(&None));
        assert!(!ChannelForm::flag(&Some("false".into())));
    }

    fn import_form(body: serde_json::Value) -> Result<ImportForm, serde_json::Error> {
        serde_json::from_value(body)
    }

    #[test]
    fn an_empty_select_or_number_input_is_none() {
        // the exact shape the import page posts when "don't queue" is chosen
        let form = import_form(serde_json::json!({
            "csrf": "tok",
            "targets": "https://x.com/a/status/1\nhttps://x.com/b/status/2",
            "channel": "",
            "priority": "  ",
        }))
        .unwrap();
        assert_eq!(form.channel, None);
        assert_eq!(form.priority, None);
        assert_eq!(form.target_list().len(), 2);
    }

    #[test]
    fn a_filled_number_is_parsed_and_junk_is_an_error() {
        let form = import_form(serde_json::json!({
            "csrf": "tok",
            "targets": "https://x.com/a/status/1",
            "channel": "3",
        }))
        .unwrap();
        assert_eq!(form.channel, Some(3));

        let bad = import_form(serde_json::json!({
            "csrf": "tok",
            "targets": "https://x.com/a/status/1",
            "channel": "abc",
        }));
        assert!(bad.is_err(), "junk must still be rejected");
    }

    #[test]
    fn cleared_channel_numbers_are_none_too() {
        // every numeric field of the channel form tolerates an empty submission
        let form: ChannelForm = serde_json::from_value(serde_json::json!({
            "title": "Night",
            "tg_id": "@night",
            "interval_minutes": "",
            "daily_cap": "",
            "jitter_secs": "",
            "artist_cooldown": "",
            "min_media": "",
            "max_tags": "12",
        }))
        .unwrap();
        assert_eq!(form.interval_minutes, None);
        assert_eq!(form.daily_cap, None);
        assert_eq!(form.jitter_secs, None);
        assert_eq!(form.artist_cooldown, None);
        assert_eq!(form.min_media, None);
        assert_eq!(form.max_tags, Some(12));
    }

    #[test]
    fn channel_automation_flags_default_to_none_and_round_trip() {
        let defaults: ChannelForm = serde_json::from_value(serde_json::json!({
            "title": "Night",
            "tg_id": "@night",
        }))
        .unwrap();
        assert_eq!(defaults.balance_queue, None);
        assert_eq!(defaults.auto_cover, None);
        assert!(!ChannelForm::flag(&defaults.balance_queue));
        assert!(!ChannelForm::flag(&defaults.auto_cover));

        let form: ChannelForm = serde_json::from_value(serde_json::json!({
            "title": "Night",
            "tg_id": "@night",
            "balance_queue": "true",
            "auto_cover": "on",
        }))
        .unwrap();
        assert!(ChannelForm::flag(&form.balance_queue));
        assert!(ChannelForm::flag(&form.auto_cover));
        let off: ChannelForm = serde_json::from_value(serde_json::json!({
            "title": "Night",
            "tg_id": "@night",
            "balance_queue": "false",
            "auto_cover": "false",
        }))
        .unwrap();
        assert!(!ChannelForm::flag(&off.balance_queue));
        assert!(!ChannelForm::flag(&off.auto_cover));
    }

    #[test]
    fn posts_sort_accepts_only_recommended_and_preserves_it_in_urls() {
        let default: PostFilter = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(default.post_sort(), Ok(PostSort::Newest));
        assert_eq!(default.tag_url(Some("sky")), "/posts?tag=sky");

        let empty: PostFilter = serde_json::from_value(serde_json::json!({ "sort": "" })).unwrap();
        assert_eq!(empty.post_sort(), Ok(PostSort::Newest));

        let recommended: PostFilter = serde_json::from_value(serde_json::json!({
            "sort": "recommended",
            "search": "cat",
        }))
        .unwrap();
        assert_eq!(recommended.post_sort(), Ok(PostSort::Recommended));
        let url = recommended.tag_url(Some("sky"));
        assert!(url.contains("sort=recommended"), "{url}");
        assert!(url.contains("search=cat"), "{url}");
        assert!(url.contains("tag=sky"), "{url}");

        let unknown: PostFilter =
            serde_json::from_value(serde_json::json!({ "sort": "oldest" })).unwrap();
        assert!(unknown.post_sort().is_err());
    }
}
