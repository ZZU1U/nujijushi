//! Tag normalization, aliases and content rules.
use crate::db::artists;
use crate::db::sql::{Connection, OptionalExtension, in_list, params_from_iter};

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::model::{Author, TagRuleAction};

pub const AI_GENERATED: &str = "ai_generated";

/// Canonical archive tag form: lowercase, trimmed, spaces to `_`.
pub fn normalize(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .trim_start_matches('#')
        .to_lowercase()
        .chars()
        .map(|c| match c {
            ' ' | '-' | '\t' | '\n' => '_',
            c if c.is_alphanumeric()
                || c == '_'
                || c == '('
                || c == ')'
                || c == '!'
                || c == '?'
                || c == '\''
                || c == '.'
                || c == ':' =>
            {
                c
            }
            _ => '_',
        })
        .collect();

    let squeezed: String =
        cleaned
            .chars()
            .fold(String::with_capacity(cleaned.len()), |mut acc, c| {
                if c == '_' && acc.ends_with('_') {
                    return acc;
                }
                acc.push(c);
                acc
            });

    let trimmed = squeezed.trim_matches('_');
    if trimmed.is_empty() || trimmed.len() > 48 || trimmed.chars().all(|c| c == '_') {
        return None;
    }
    let canonical = match trimmed {
        "aigenerated" | "ai_generated_art" | "ai生成" | "ai生成作品" => AI_GENERATED,
        _ => trimmed,
    };
    Some(canonical.to_string())
}

/// Normalize a list: drop invalid, dedupe, preserve order.
pub fn normalize_all<I, S>(raw: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        if let Some(tag) = normalize(item.as_ref())
            && !out.contains(&tag)
        {
            out.push(tag);
        }
    }
    out
}

pub fn load_aliases(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare("SELECT from_tag, to_tag FROM tag_aliases")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut map = HashMap::new();
    for row in rows {
        let (from, to) = row?;
        map.insert(from, to);
    }
    Ok(map)
}

/// Apply aliases (one level, then re-normalize the target).
pub fn apply_aliases(tags: Vec<String>, aliases: &HashMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let mapped = if tag == AI_GENERATED {
            tag
        } else {
            aliases
                .get(&tag)
                .and_then(|to| normalize(to))
                .unwrap_or(tag)
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

pub fn set_alias(conn: &Connection, from: &str, to: &str) -> Result<()> {
    let from = normalize(from).unwrap_or_else(|| from.trim().to_lowercase());
    let to = normalize(to).unwrap_or_else(|| to.trim().to_lowercase());
    if from == AI_GENERATED {
        return Err(crate::error::Error::invalid(
            "ai_generated is a reserved tag",
        ));
    }
    conn.execute(
        "INSERT INTO tag_aliases (from_tag, to_tag) VALUES (?1, ?2)
         ON CONFLICT (from_tag) DO UPDATE SET to_tag = excluded.to_tag",
        crate::params![from, to],
    )?;
    Ok(())
}

pub fn set_rule(conn: &Connection, tag: &str, action: TagRuleAction) -> Result<()> {
    let tag = normalize(tag).unwrap_or_else(|| tag.trim().to_lowercase());
    conn.execute(
        "INSERT INTO tag_rules (tag, action) VALUES (?1, ?2)
         ON CONFLICT (tag) DO UPDATE SET action = excluded.action",
        crate::params![tag, action.as_str()],
    )?;
    Ok(())
}

pub fn remove_rule(conn: &Connection, tag: &str) -> Result<bool> {
    let tag = normalize(tag).unwrap_or_else(|| tag.trim().to_lowercase());
    Ok(conn.execute("DELETE FROM tag_rules WHERE tag = ?1", [tag])? > 0)
}

pub struct TagRules {
    pub block: Vec<String>,
    pub nsfw: Vec<String>,
}

impl TagRules {
    pub fn load(conn: &Connection) -> Result<Self> {
        let mut stmt = conn.prepare("SELECT tag, action FROM tag_rules")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut block = Vec::new();
        let mut nsfw = Vec::new();
        for row in rows {
            let (tag, action) = row?;
            match TagRuleAction::parse(&action) {
                TagRuleAction::Block => block.push(tag),
                TagRuleAction::Nsfw => nsfw.push(tag),
            }
        }
        Ok(Self { block, nsfw })
    }

    pub fn hits_nsfw(&self, tags: &[String]) -> bool {
        tags.iter().any(|t| self.nsfw.iter().any(|r| r == t))
    }

    pub fn blocked_hit<'a>(&self, tags: &'a [String]) -> Option<&'a String> {
        tags.iter().find(|t| self.block.iter().any(|r| r == *t))
    }
}

fn upsert_tag(conn: &Connection, name: &str) -> Result<i64> {
    conn.execute(
        "INSERT INTO tags (name, display) VALUES (?1, ?1) ON CONFLICT (name) DO NOTHING",
        [name],
    )?;
    let id = conn
        .query_row("SELECT id FROM tags WHERE name = ?1", [name], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or_else(|| crate::error::Error::other(format!("tag row missing: {name}")))?;
    Ok(id)
}

fn link(conn: &Connection, post_id: i64, name: &str, origin: &str) -> Result<()> {
    let tag_id = upsert_tag(conn, name)?;
    conn.execute(
        "INSERT INTO post_tags (post_id, tag_id, origin) VALUES (?1, ?2, ?3)
         ON CONFLICT (post_id, tag_id, origin) DO NOTHING",
        crate::params![post_id, tag_id, origin],
    )?;
    Ok(())
}

pub(super) fn refresh_source(conn: &Connection, post_id: i64, tags: &[String]) -> Result<()> {
    let names = apply_aliases(normalize_all(tags), &load_aliases(conn)?);
    conn.execute(
        "DELETE FROM post_tags WHERE post_id = ?1 AND origin = 'source'",
        [post_id],
    )?;
    for name in &names {
        link(conn, post_id, name, "source")?;
    }
    Ok(())
}

pub fn add_manual(conn: &Connection, post_id: i64, raw: &[String]) -> Result<()> {
    let aliases = load_aliases(conn)?;
    for name in apply_aliases(normalize_all(raw), &aliases) {
        link(conn, post_id, &name, "manual")?;
    }
    Ok(())
}

pub(crate) fn add_post_tags(conn: &mut Connection, post_id: i64, raw: &str) -> Result<()> {
    let tags = parse_tag_input(raw)?;
    if tags.is_empty() {
        return Err(crate::error::Error::invalid("Enter at least one tag"));
    }
    super::transaction(conn, |conn| {
        super::posts::get(conn, post_id)?;
        add_manual(conn, post_id, &tags)
    })
}

fn parse_tag_input(raw: &str) -> Result<Vec<String>> {
    let tags: Vec<_> = raw
        .split([',', '\n'])
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect();
    if tags.iter().any(|tag| normalize(tag).is_none()) {
        return Err(crate::error::Error::invalid(
            "Enter valid tags of up to 48 bytes",
        ));
    }
    Ok(tags)
}

/// A placeholder author can be shared by unrelated posts from the same source.
pub(crate) use artists::is_identified as is_taggable_artist;

pub(crate) fn for_artist(conn: &Connection, author_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT t.name FROM artist_tag_links a JOIN tags t ON t.id = a.tag_id
         WHERE a.author_id = ?1 ORDER BY t.name",
    )?;
    let rows = stmt.query_map([author_id], |row| row.get(0))?;
    rows.collect()
}

pub(crate) fn replace_artist_tags(conn: &mut Connection, post_id: i64, raw: &str) -> Result<()> {
    artists::locked_mutation(conn, |conn| {
        let missing = || Error::invalid("This post has no identified artist");
        let author_id = conn
            .query_row(
                "SELECT author_id FROM posts WHERE id = ?1",
                [post_id],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten()
            .ok_or_else(missing)?;
        let artist = artists::get(conn, author_id).map_err(|err| match err {
            Error::NotFound(_) => missing(),
            other => other,
        })?;
        replace_artist_tags_in(conn, &artist, raw)
    })
}

pub(crate) fn replace_artist_tags_for_author(
    conn: &mut Connection,
    author_id: i64,
    raw: &str,
) -> Result<()> {
    artists::locked_mutation(conn, |conn| {
        replace_artist_tags_in(conn, &artists::get(conn, author_id)?, raw)
    })
}

/// Linking only changes what we read. An explicit edit replaces every member's
/// own list under the membership lock, so the edit survives a later unlink.
fn replace_artist_tags_in(conn: &Connection, artist: &Author, raw: &str) -> Result<()> {
    let tags = parse_tag_input(raw)?;
    let mut aliases = load_aliases(conn)?;
    for name in for_artist(conn, artist.id)? {
        aliases.remove(&name);
    }
    let names = apply_aliases(normalize_all(tags), &aliases);
    let accounts = artists::accounts(conn, artist)?;
    let ids = accounts.iter().map(|account| account.id);
    let members = in_list(1, accounts.len());
    conn.execute(
        &format!("DELETE FROM artist_tags WHERE author_id IN {members}"),
        params_from_iter(ids.clone()),
    )?;
    let insert = format!(
        "INSERT INTO artist_tags (author_id, tag_id) SELECT id, ?{} FROM authors WHERE id IN {members}",
        accounts.len() + 1
    );
    for name in names {
        let tag_id = upsert_tag(conn, &name)?;
        conn.execute(&insert, params_from_iter(ids.clone().chain([tag_id])))?;
    }
    Ok(())
}

pub fn replace_manual(conn: &mut Connection, post_id: i64, raw: &[String]) -> Result<()> {
    super::transaction(conn, |conn| replace_manual_in(conn, post_id, raw))
}

pub(crate) fn replace_manual_in(conn: &Connection, post_id: i64, raw: &[String]) -> Result<()> {
    let existing = provenance(conn, post_id)?;
    let mut aliases = load_aliases(conn)?;
    // The form includes stored names. Remap only names newly entered by the operator.
    for tag in existing.iter().filter(|tag| tag.manual) {
        aliases.remove(&tag.name);
    }
    let names = apply_aliases(normalize_all(raw), &aliases);
    for tag in existing.iter().filter(|tag| tag.manual) {
        if !names.contains(&tag.name) {
            conn.execute(
                "DELETE FROM post_tags WHERE post_id = ?1 AND tag_id = ?2 AND origin = 'manual'",
                crate::params![post_id, tag.id],
            )?;
        }
    }
    for name in &names {
        link(conn, post_id, name, "manual")?;
    }
    Ok(())
}

pub fn suppress_source(conn: &Connection, post_id: i64, tag_id: i64) -> Result<bool> {
    Ok(conn.execute(
        "INSERT INTO post_tag_removals (post_id, tag_id)
         SELECT post_id, tag_id FROM post_tags
         WHERE post_id = ?1 AND tag_id = ?2 AND origin = 'source'
         ON CONFLICT (post_id, tag_id) DO NOTHING",
        crate::params![post_id, tag_id],
    )? > 0)
}

pub fn restore_source(conn: &Connection, post_id: i64, tag_id: i64) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM post_tag_removals WHERE post_id = ?1 AND tag_id = ?2",
        crate::params![post_id, tag_id],
    )? > 0)
}

pub fn remove(conn: &Connection, post_id: i64, raw: &[String]) -> Result<()> {
    let aliases = load_aliases(conn)?;
    let active = provenance(conn, post_id)?;
    for name in normalize_all(raw) {
        let canonical = (name != AI_GENERATED)
            .then(|| aliases.get(&name).and_then(|to| normalize(to)))
            .flatten();
        let tag = active.iter().find(|tag| tag.name == name).or_else(|| {
            let canonical = canonical.as_deref()?;
            active.iter().find(|tag| tag.name == canonical)
        });
        if let Some(tag) = tag {
            remove_by_id(conn, post_id, tag.id)?;
        }
    }
    Ok(())
}

pub(crate) fn remove_by_id(conn: &Connection, post_id: i64, tag_id: i64) -> Result<()> {
    suppress_source(conn, post_id, tag_id)?;
    conn.execute(
        "DELETE FROM post_tags WHERE post_id = ?1 AND tag_id = ?2 AND origin = 'manual'",
        crate::params![post_id, tag_id],
    )?;
    Ok(())
}

pub(crate) fn clear_post_tags(conn: &mut Connection, post_id: i64) -> Result<()> {
    super::transaction(conn, |conn| {
        super::posts::get(conn, post_id)?;
        conn.execute(
            "INSERT INTO post_tag_removals (post_id, tag_id)
             SELECT post_id, tag_id FROM post_tags WHERE post_id = ?1 AND origin = 'source'
             ON CONFLICT (post_id, tag_id) DO NOTHING",
            [post_id],
        )?;
        conn.execute(
            "DELETE FROM post_tags WHERE post_id = ?1 AND origin = 'manual'",
            [post_id],
        )?;
        Ok(())
    })
}

#[derive(Debug, serde::Serialize)]
pub struct TagProvenance {
    pub id: i64,
    pub name: String,
    pub source: bool,
    pub manual: bool,
    pub artist: bool,
}

pub fn provenance(conn: &Connection, post_id: i64) -> Result<Vec<TagProvenance>> {
    let mut stmt = conn.prepare(
        "SELECT pt.tag_id, t.name, pt.source, pt.manual, pt.artist
         FROM active_post_tags pt JOIN tags t ON t.id = pt.tag_id
         WHERE pt.post_id = ?1 ORDER BY pt.position, pt.tag_id",
    )?;
    let rows = stmt.query_map([post_id], |row| {
        Ok(TagProvenance {
            id: row.get(0)?,
            name: row.get(1)?,
            source: row.get(2)?,
            manual: row.get(3)?,
            artist: row.get(4)?,
        })
    })?;
    rows.collect::<std::result::Result<_, _>>()
}

#[derive(Debug, serde::Serialize)]
pub struct TagRemoval {
    pub id: i64,
    pub name: String,
}

pub fn removals(conn: &Connection, post_id: i64) -> Result<Vec<TagRemoval>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name FROM post_tag_removals r JOIN tags t ON t.id = r.tag_id
         WHERE r.post_id = ?1 ORDER BY t.name",
    )?;
    let rows = stmt.query_map([post_id], |row| {
        Ok(TagRemoval {
            id: row.get(0)?,
            name: row.get(1)?,
        })
    })?;
    rows.collect::<std::result::Result<_, _>>()
}

pub fn for_post(conn: &Connection, post_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT t.name FROM active_post_tags pt JOIN tags t ON t.id = pt.tag_id
         WHERE pt.post_id = ?1 ORDER BY pt.position, pt.tag_id",
    )?;
    let rows = stmt.query_map([post_id], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn card_tags(conn: &Connection, ids: &[i64]) -> Result<Vec<(i64, String)>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let slots = vec!["?"; ids.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "WITH visible AS (
            SELECT post_id, tag_id, MIN(position) AS position FROM visible_post_tag_links
            WHERE post_id IN ({slots}) GROUP BY post_id, tag_id
         ), ranked AS (
            SELECT v.post_id, t.name, t.name = '{AI_GENERATED}' AS important,
                   ROW_NUMBER() OVER (
                       PARTITION BY v.post_id, t.name = '{AI_GENERATED}' ORDER BY v.position, v.tag_id
                    ) AS tag_rank
            FROM visible v JOIN tags t ON t.id = v.tag_id
         )
          SELECT post_id, name FROM ranked
          WHERE tag_rank <= 3 ORDER BY post_id, important DESC, tag_rank"
    ))?;
    stmt.query_map(params_from_iter(ids), |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()
}

pub fn visible_count(conn: &Connection, name: &str) -> Result<i64> {
    conn.query_row(
        "SELECT COUNT(DISTINCT pt.post_id) FROM tags t JOIN visible_post_tag_links pt
         ON pt.tag_id = t.id WHERE t.name = ?1",
        [name],
        |row| row.get(0),
    )
}

pub fn most_used(conn: &Connection, limit: i64) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT t.name, counts.n
         FROM (SELECT tag_id, COUNT(DISTINCT post_id) AS n
               FROM visible_post_tag_links GROUP BY tag_id) counts
         JOIN tags t ON t.id = counts.tag_id
         ORDER BY counts.n DESC, t.name LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(crate) fn autocomplete(
    conn: &Connection,
    raw: &str,
    exclude_post: Option<i64>,
) -> Result<Vec<(String, i64)>> {
    let Some(prefix) = normalize(raw) else {
        return Ok(Vec::new());
    };
    // Use the name index and match punctuation literally, including underscores.
    let upper_bound = format!("{prefix}\u{10ffff}");
    let mut stmt = conn.prepare(
        "SELECT t.name, COUNT(DISTINCT pt.post_id) AS uses
         FROM tags t JOIN visible_post_tag_links pt ON pt.tag_id = t.id
         WHERE t.name >= ?1 AND t.name < ?2
         GROUP BY t.id
         HAVING COUNT(CASE WHEN pt.post_id = ?3 THEN 1 END) = 0
         ORDER BY uses DESC, t.name
         LIMIT 8",
    )?;
    stmt.query_map(crate::params![prefix, upper_bound, exclude_post], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect::<Result<_>>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_to_hashtag_safe() {
        assert_eq!(normalize("#Digital Art").as_deref(), Some("digital_art"));
        assert_eq!(normalize("  Blue   Sky ").as_deref(), Some("blue_sky"));
        assert_eq!(normalize("loli"), Some("loli".to_string()));
        assert_eq!(normalize("   "), None);
        assert_eq!(normalize("#"), None);
        assert_eq!(normalize(&"x".repeat(60)), None);
        assert_eq!(normalize("a/b"), Some("a_b".to_string()));
    }

    #[test]
    fn dedupes_and_drops_bad() {
        let tags = normalize_all(["Art", "#art", "", "  ", "two words"]);
        assert_eq!(tags, vec!["art", "two_words"]);
    }

    #[test]
    fn alias_mapping() {
        let mut aliases = HashMap::new();
        aliases.insert("artwork".to_string(), "art".to_string());
        aliases.insert("twt".to_string(), "twitter".to_string());
        let mapped = apply_aliases(vec!["artwork".into(), "art".into(), "twt".into()], &aliases);
        assert_eq!(mapped, vec!["art", "twitter"]);
    }

    #[test]
    fn explicit_ai_spellings_are_reserved_and_not_remapped() {
        let tags = normalize_all(["AI-generated", "#AIGenerated", "AI生成作品", "AI art"]);
        assert_eq!(tags, [AI_GENERATED, "ai_art"]);
        let aliases = HashMap::from([(AI_GENERATED.into(), "other".into())]);
        assert_eq!(apply_aliases(tags, &aliases), [AI_GENERATED, "ai_art"]);
    }

    fn artist_post(conn: &mut Connection, work: &str, artist: &str) -> Result<(i64, i64)> {
        use crate::db::posts;
        use crate::source::{NormalizedPost, PostAuthor};

        let mut post = NormalizedPost::new("pixiv", work);
        post.author = Some(PostAuthor {
            source_id: artist.into(),
            name: None,
            handle: None,
            url: None,
        });
        let (id, _) = posts::upsert(conn, &post, &[])?;
        Ok((id, posts::get(conn, id)?.author.unwrap().id))
    }

    #[test]
    fn linking_reads_the_union_and_unlinking_restores_each_list() -> Result<()> {
        crate::db::Db::open_in_memory()?.with(|conn| {
            let (post, artist) = artist_post(conn, "first", "artist")?;
            let manual = artists::create_manual(conn, "Manual")?;
            refresh_source(conn, post, &["sky".into()])?;
            add_manual(conn, post, &["sky".into()])?;
            replace_artist_tags(conn, post, "sky,landscape")?;
            replace_artist_tags_for_author(conn, manual, "sky, AI-generated")?;

            artists::link_account(conn, manual, artist)?;
            for account in [artist, manual] {
                assert_eq!(for_artist(conn, account)?, [AI_GENERATED, "landscape", "sky"]);
            }
            let (later, _) = artist_post(conn, "later", "artist")?;
            assert_eq!(for_post(conn, later)?, ["sky", "landscape", AI_GENERATED]);
            assert_eq!(visible_count(conn, "sky")?, 2);
            let tags = provenance(conn, post)?;
            assert_eq!(tags.len(), 3);
            assert_eq!(tags[0].name, "sky");
            assert!(tags[0].source && tags[0].manual && tags[0].artist);
            assert!(suppress_source(conn, post, tags[0].id)?);
            let sky = &provenance(conn, post)?[0];
            assert!(!sky.source && sky.manual && sky.artist);
            let inherited: i64 = conn.query_row(
                "SELECT COUNT(*) FROM visible_post_tag_links WHERE post_id = ?1 AND origin = 'artist'",
                [post],
                |row| row.get(0),
            )?;
            assert_eq!(inherited, 3, "shared tags have only one inherited link");

            artists::unlink_account(conn, manual, artist)?;
            assert_eq!(for_artist(conn, manual)?, [AI_GENERATED, "sky"]);
            assert_eq!(for_artist(conn, artist)?, ["landscape", "sky"]);
            assert_eq!(visible_count(conn, AI_GENERATED)?, 0);
            Ok(())
        })
    }

    #[test]
    fn artist_and_post_edits_replace_all_members_atomically() -> Result<()> {
        crate::db::Db::open_in_memory()?.with(|conn| {
            let (first, artist) = artist_post(conn, "first", "one")?;
            let (second, other) = artist_post(conn, "second", "two")?;
            let manual = artists::create_manual(conn, "Manual")?;
            replace_artist_tags(conn, first, "sky")?;
            artists::link_account(conn, artist, other)?;
            artists::link_account(conn, artist, manual)?;
            set_alias(conn, "sky", "clouds")?;
            replace_artist_tags_for_author(conn, manual, "sky, art, art")?;
            artists::unlink_account(conn, artist, manual)?;
            assert_eq!(for_artist(conn, manual)?, ["art", "sky"]);
            assert_eq!(for_post(conn, second)?, ["sky", "art"]);

            // A failed insertion must roll back both the deletes and any earlier inserts.
            conn.execute_batch(
                "CREATE TEMP TRIGGER reject_artist_tag BEFORE INSERT ON artist_tags
                 WHEN NEW.tag_id = (SELECT id FROM tags WHERE name = 'fail')
                 BEGIN SELECT RAISE(ABORT, 'rejected tag'); END;",
            )?;
            assert!(replace_artist_tags(conn, second, "new,fail").is_err());
            assert_eq!(for_artist(conn, artist)?, ["art", "sky"]);
            replace_artist_tags(conn, second, "AI-generated")?;
            artists::unlink_account(conn, artist, other)?;
            assert_eq!(for_post(conn, first)?, [AI_GENERATED]);
            assert_eq!(for_post(conn, second)?, [AI_GENERATED]);
            assert_eq!(for_artist(conn, manual)?, ["art", "sky"]);
            artists::link_account(conn, other, manual)?;
            replace_artist_tags_for_author(conn, other, "")?;
            assert!(for_artist(conn, manual)?.is_empty());
            assert!(for_post(conn, second)?.is_empty());
            assert_eq!(for_post(conn, first)?, [AI_GENERATED]);
            Ok(())
        })
    }

    #[test]
    fn shared_tag_edits_reject_placeholder_accounts() -> Result<()> {
        crate::db::Db::open_in_memory()?.with(|conn| {
            let (post, anonymous) = artist_post(conn, "first", "unknown")?;
            assert!(replace_artist_tags(conn, post, "hidden").is_err());
            assert!(replace_artist_tags_for_author(conn, anonymous, "hidden").is_err());
            assert!(for_post(conn, post)?.is_empty());
            assert!(!is_taggable_artist("telegram_forward", "hidden:sender"));
            Ok(())
        })
    }

    #[test]
    fn source_removal_survives_refresh_and_is_scoped_to_one_post() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|conn| {
            set_alias(conn, "#Fine Art", "illustration")?;
            set_alias(conn, "illustration", "art")?;
            let mut first = crate::source::NormalizedPost::new("pixiv", "42");
            first.tags = vec!["Fine Art".into(), "original".into()];
            let (post_id, _) = super::super::posts::upsert(conn, &first, &[])?;
            let mut second = first.clone();
            second.source_id = "43".into();
            let (other_id, _) = super::super::posts::upsert(conn, &second, &[])?;

            add_manual(conn, post_id, &["Fine Art".into(), "favorite".into()])?;
            let tags = provenance(conn, post_id)?;
            assert_eq!(tags.len(), 3);
            assert_eq!(tags[0].name, "illustration");
            assert!(tags[0].source && tags[0].manual);
            assert!(most_used(conn, 10)?.contains(&("illustration".into(), 2)));
            let tag_id = tags[0].id;

            // Saving the existing manual field does not apply a second alias hop.
            replace_manual(conn, post_id, &["illustration".into(), "favorite".into()])?;
            assert!(provenance(conn, post_id)?[0].manual);
            assert!(suppress_source(conn, post_id, tag_id)?);
            assert!(most_used(conn, 10)?.contains(&("illustration".into(), 2)));
            let filter = super::super::posts::PostFilter {
                tags: vec!["illustration".into()],
                ..Default::default()
            };
            assert_eq!(super::super::posts::cards(conn, &filter)?.len(), 2);
            assert_eq!(super::super::posts::count_cards(conn, &filter)?, 2);
            remove(conn, post_id, &["#fine art".into()])?;
            first.tags.push("new tag".into());
            assert_eq!(
                super::super::posts::upsert(conn, &first, &[])?,
                (post_id, false)
            );
            assert_eq!(
                for_post(conn, post_id)?,
                ["favorite", "original", "new_tag"]
            );
            assert_eq!(for_post(conn, other_id)?, ["illustration", "original"]);
            assert_eq!(removals(conn, post_id)?[0].name, "illustration");
            assert!(most_used(conn, 10)?.contains(&("illustration".into(), 1)));
            assert_eq!(super::super::posts::count_cards(conn, &filter)?, 1);

            // Undo restores a current source tag, but never resurrects one the source has dropped.
            assert!(restore_source(conn, post_id, tag_id)?);
            assert!(for_post(conn, post_id)?.contains(&"illustration".into()));
            assert!(suppress_source(conn, post_id, tag_id)?);
            first.tags.remove(0);
            super::super::posts::upsert(conn, &first, &[])?;
            assert_eq!(removals(conn, post_id)?.len(), 1);
            assert!(restore_source(conn, post_id, tag_id)?);
            assert!(!for_post(conn, post_id)?.contains(&"illustration".into()));
            first.tags.push("Fine Art".into());
            super::super::posts::upsert(conn, &first, &[])?;
            assert!(for_post(conn, post_id)?.contains(&"illustration".into()));
            Ok(())
        })
        .unwrap();
    }
}
