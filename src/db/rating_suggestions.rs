//! Cached rating suggestions keyed by post fingerprint and model.

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::db::sql::{Connection, OptionalExtension, TransactionBehavior, params};
use crate::error::{Error, Result};
use crate::model::{Post, Rating};

use super::{fmt_ts, jobs, posts};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Scores {
    pub sfw: f64,
    pub questionable: f64,
    pub explicit: f64,
}

impl Scores {
    pub fn for_rating(self, label: Rating) -> f64 {
        match label {
            Rating::Sfw => self.sfw,
            Rating::Questionable => self.questionable,
            Rating::Explicit => self.explicit,
        }
    }

    pub fn valid(self) -> bool {
        [self.sfw, self.questionable, self.explicit]
            .into_iter()
            .all(|score| score.is_finite() && (0.0..=1.0).contains(&score))
    }
}

/// The latest stored suggestion for one post.
#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    pub label: Rating,
    pub score: f64,
    pub scores: Scores,
    pub model: String,
    /// 1-based positions of the analyzed images that support the label.
    pub images: Vec<i64>,
    pub stale: bool,
    pub created_at: Option<String>,
}

/// A validated result ready to be cached by a running job.
#[derive(Debug, Clone)]
pub struct Recommendation {
    pub label: Rating,
    pub score: f64,
    pub scores: Scores,
    pub model: String,
    pub images: Vec<i64>,
}

pub struct Input {
    pub post: Post,
    pub metadata: Option<String>,
    pub fingerprint: String,
}

pub fn input(conn: &Connection, post_id: i64) -> Result<Input> {
    let post = posts::get(conn, post_id)?;
    let (metadata, _) = posts::diagnostics(conn, post_id)?;
    let fingerprint = post_fingerprint(&post, metadata.as_deref());
    Ok(Input {
        post,
        metadata,
        fingerprint,
    })
}

/// Artwork or source metadata changes invalidate a cached suggestion.
fn post_fingerprint(post: &Post, metadata: Option<&str>) -> String {
    fn field(hash: &mut blake3::Hasher, value: &str) {
        hash.update(&(value.len() as u64).to_le_bytes());
        hash.update(value.as_bytes());
    }
    let mut hash = blake3::Hasher::new();
    field(&mut hash, metadata.unwrap_or_default());
    for media in &post.media {
        hash.update(&media.ordinal.to_le_bytes());
        hash.update(&[u8::from(media.is_video)]);
        field(&mut hash, &media.blob_hash);
        field(&mut hash, &media.ext);
        field(&mut hash, media.meta_json.as_deref().unwrap_or_default());
    }
    hash.finalize().to_hex().to_string()
}

pub fn enqueue(conn: &mut Connection, post_id: i64, kind: &str) -> Result<(i64, bool)> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let post = posts::get(&tx, post_id)?;
    if !post.media.iter().any(|item| !item.is_video) {
        return Err(Error::invalid("This post has no images to analyze"));
    }
    let payload = post_id.to_string();
    if let Some(id) = jobs::find_active(&tx, kind, &payload)? {
        return Ok((id, false));
    }
    let job_id = jobs::create(&tx, kind, &payload, 0)?;
    jobs::attach_post(&tx, job_id, post_id)?;
    tx.commit()?;
    Ok((job_id, true))
}

pub fn latest_job(conn: &Connection, post_id: i64, kind: &str) -> Result<Option<jobs::Job>> {
    let payload = post_id.to_string();
    let id = conn
        .query_row(
            "SELECT id FROM jobs WHERE kind = ?1 AND payload = ?2 ORDER BY id DESC LIMIT 1",
            params![kind, payload],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    match id {
        Some(id) => jobs::get(conn, id),
        None => Ok(None),
    }
}

pub fn latest(conn: &Connection, post: &Post) -> Result<Option<Suggestion>> {
    let stored = conn
        .query_row(
            "SELECT fingerprint, label, score, scores, model, images, created_at
             FROM post_rating_suggestions WHERE post_id = ?1",
            [post.id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()?;
    let Some((saved_fingerprint, label, score, scores, model, images, created_at)) = stored else {
        return Ok(None);
    };
    let Some(label) = label.as_deref().and_then(Rating::try_parse) else {
        return Ok(None);
    };
    let Some(scores) = scores
        .and_then(|raw| serde_json::from_str::<Scores>(&raw).ok())
        .filter(|scores| scores.valid())
    else {
        return Ok(None);
    };
    let score = score
        .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
        .unwrap_or_else(|| scores.for_rating(label));
    let images = serde_json::from_str::<Vec<i64>>(&images).unwrap_or_default();
    let (metadata, _) = posts::diagnostics(conn, post.id)?;
    let current = post_fingerprint(post, metadata.as_deref());
    Ok(Some(Suggestion {
        label,
        score,
        scores,
        model: model.unwrap_or_default(),
        images,
        stale: saved_fingerprint.as_deref() != Some(current.as_str()),
        created_at,
    }))
}

/// Save the result of a finished analysis and mark the job done atomically.
/// The post must still match the fingerprint the job started with.
pub fn finish(
    conn: &mut Connection,
    post_id: i64,
    job_id: i64,
    fingerprint: &str,
    recommendation: &Recommendation,
    scanned: usize,
    skipped: usize,
) -> Result<String> {
    if !recommendation.scores.valid()
        || !recommendation.score.is_finite()
        || !(0.0..=1.0).contains(&recommendation.score)
    {
        return Err(Error::other("Rating detector returned invalid scores"));
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if jobs::get(&tx, job_id)?.is_none_or(|job| job.state != "running")
        || input(&tx, post_id)?.fingerprint != fingerprint
    {
        return Err(Error::invalid(
            "Post changed during analysis. Run the rating check again.",
        ));
    }
    tx.execute(
        "DELETE FROM post_rating_suggestions WHERE post_id = ?1",
        [post_id],
    )?;
    let scores = serde_json::to_string(&recommendation.scores)?;
    let images = serde_json::to_string(&recommendation.images)?;
    tx.execute(
        "INSERT INTO post_rating_suggestions
             (post_id, fingerprint, label, score, scores, model, images, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            post_id,
            fingerprint,
            recommendation.label.as_str(),
            recommendation.score,
            scores,
            recommendation.model,
            images,
            fmt_ts(Utc::now())
        ],
    )?;
    let summary = format!(
        "Suggested {} · {scanned} analyzed · {skipped} skipped",
        recommendation.label.as_str()
    );
    let total = (scanned + skipped) as i64;
    jobs::progress(&tx, job_id, total, total)?;
    jobs::set_state(&tx, job_id, "done", Some(&summary))?;
    tx.commit()?;
    Ok(summary)
}

/// Apply a fresh suggestion to the post through the regular rating update path
/// and clear it. A stale suggestion is refused rather than applied by mistake.
pub fn apply(conn: &mut Connection, post_id: i64) -> Result<Rating> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let post = posts::get(&tx, post_id)?;
    let suggestion = latest(&tx, &post)?.ok_or_else(|| {
        Error::invalid("There is no rating suggestion to apply. Run the rating check first.")
    })?;
    if suggestion.stale {
        return Err(Error::invalid(
            "This rating suggestion is stale. Run the rating check again.",
        ));
    }
    posts::set_rating(&tx, post_id, suggestion.label)?;
    tx.execute(
        "DELETE FROM post_rating_suggestions WHERE post_id = ?1",
        [post_id],
    )?;
    tx.commit()?;
    Ok(suggestion.label)
}

/// Clear the stored suggestion. Dismissing never changes the post's rating.
pub fn dismiss(conn: &Connection, post_id: i64) -> Result<()> {
    let removed = conn.execute(
        "DELETE FROM post_rating_suggestions WHERE post_id = ?1",
        [post_id],
    )?;
    if removed == 0 {
        return Err(Error::invalid("There is no rating suggestion to dismiss."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::db::posts::NewMedia;
    use crate::source::NormalizedPost;

    fn seeded_post(conn: &mut Connection, source_id: &str, animated_hash: &str) -> Result<i64> {
        let post = NormalizedPost::new("local", source_id);
        let media = [("still", "png", false), (animated_hash, "gif", false)]
            .into_iter()
            .map(|(hash, ext, is_video)| NewMedia {
                blob_hash: hash.to_string(),
                ext: ext.to_string(),
                mime: None,
                width: Some(16),
                height: Some(16),
                bytes: 4,
                is_video,
                poster_hash: None,
                sensitive: false,
                meta_json: None,
            })
            .collect::<Vec<_>>();
        Ok(posts::upsert(conn, &post, &media)?.0)
    }

    fn recommendation(label: Rating) -> Recommendation {
        let scores = match label {
            Rating::Sfw => Scores {
                sfw: 0.9,
                questionable: 0.08,
                explicit: 0.02,
            },
            Rating::Questionable => Scores {
                sfw: 0.2,
                questionable: 0.7,
                explicit: 0.1,
            },
            Rating::Explicit => Scores {
                sfw: 0.05,
                questionable: 0.15,
                explicit: 0.8,
            },
        };
        Recommendation {
            label,
            score: scores.for_rating(label),
            scores,
            model: "model@1".into(),
            images: vec![1],
        }
    }

    #[test]
    fn caches_suggestion_marks_it_stale_after_changes_and_applies_it() -> Result<()> {
        let db = Db::open_in_memory()?;
        db.with(|conn| {
            let post_id = seeded_post(conn, "rating-cache", "still")?;
            let started = input(conn, post_id)?;
            let (job_id, queued) = enqueue(conn, post_id, "suggest_rating")?;
            assert!(queued);
            let (duplicate, second_queued) = enqueue(conn, post_id, "suggest_rating")?;
            assert_eq!(duplicate, job_id);
            assert!(!second_queued);
            jobs::set_state(conn, job_id, "running", None)?;
            let summary = finish(
                conn,
                post_id,
                job_id,
                &started.fingerprint,
                &recommendation(Rating::Explicit),
                1,
                1,
            )?;
            assert!(summary.contains("explicit"));
            assert!(summary.contains("1 analyzed"));
            assert_eq!(jobs::get(conn, job_id)?.unwrap().state, "done");

            let post = posts::get(conn, post_id)?;
            let cached = latest(conn, &post)?.unwrap();
            assert_eq!(cached.label, Rating::Explicit);
            assert!((cached.score - 0.8).abs() < 1e-9);
            assert_eq!(cached.scores.explicit, 0.8);
            assert_eq!(cached.model, "model@1");
            assert_eq!(cached.images, [1]);
            assert!(!cached.stale);
            let job = latest_job(conn, post_id, "suggest_rating")?.unwrap();
            assert_eq!(job.id, job_id);

            // Applying a stale suggestion is refused, and dismiss clears it.
            let mut changed = NormalizedPost::new("local", "rating-cache");
            changed.raw_json = Some(r#"{"title":"changed"}"#.into());
            posts::upsert(conn, &changed, &[])?;
            let stale_post = posts::get(conn, post_id)?;
            assert!(latest(conn, &stale_post)?.unwrap().stale);
            let refused = apply(conn, post_id).unwrap_err().to_string();
            assert!(refused.contains("stale"), "{refused}");
            assert_eq!(posts::get(conn, post_id)?.rating, Rating::Sfw);
            dismiss(conn, post_id)?;
            assert!(latest(conn, &posts::get(conn, post_id)?)?.is_none());
            assert!(dismiss(conn, post_id).is_err());

            // A fresh suggestion applies the label and clears the row.
            let fresh = input(conn, post_id)?;
            let (job_id, _) = enqueue(conn, post_id, "suggest_rating")?;
            jobs::set_state(conn, job_id, "running", None)?;
            finish(
                conn,
                post_id,
                job_id,
                &fresh.fingerprint,
                &recommendation(Rating::Questionable),
                1,
                0,
            )?;
            let applied = apply(conn, post_id)?;
            assert_eq!(applied, Rating::Questionable);
            let updated = posts::get(conn, post_id)?;
            assert_eq!(updated.rating, Rating::Questionable);
            assert_eq!(updated.nsfw_override, None);
            assert_eq!(updated.state, crate::model::PostState::New);
            assert!(latest(conn, &updated)?.is_none());
            Ok(())
        })
    }

    #[test]
    fn rejects_video_only_posts_and_changed_artwork() -> Result<()> {
        let db = Db::open_in_memory()?;
        db.with(|conn| {
            let video_only = NormalizedPost::new("local", "video-only");
            let media = [NewMedia {
                blob_hash: "video-blob".into(),
                ext: "mp4".into(),
                mime: None,
                width: None,
                height: None,
                bytes: 10,
                is_video: true,
                poster_hash: None,
                sensitive: false,
                meta_json: None,
            }];
            let (video_id, _) = posts::upsert(conn, &video_only, &media)?;
            let error = enqueue(conn, video_id, "suggest_rating")
                .unwrap_err()
                .to_string();
            assert!(error.contains("no images"), "{error}");

            let post_id = seeded_post(conn, "rating-media", "still")?;
            let started = input(conn, post_id)?;
            let (job_id, _) = enqueue(conn, post_id, "suggest_rating")?;
            jobs::set_state(conn, job_id, "running", None)?;
            // Replace the artwork while the job is running: save must fail.
            let mut changed = NormalizedPost::new("local", "rating-media");
            changed.raw_json = started.metadata.clone();
            let media = [NewMedia {
                blob_hash: "different".into(),
                ext: "png".into(),
                mime: None,
                width: Some(16),
                height: Some(16),
                bytes: 4,
                is_video: false,
                poster_hash: None,
                sensitive: false,
                meta_json: None,
            }];
            posts::upsert(conn, &changed, &media)?;
            let error = finish(
                conn,
                post_id,
                job_id,
                &started.fingerprint,
                &recommendation(Rating::Explicit),
                1,
                0,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("changed"), "{error}");
            assert!(latest(conn, &posts::get(conn, post_id)?)?.is_none());
            assert_eq!(jobs::get(conn, job_id)?.unwrap().state, "running");
            Ok(())
        })
    }
}
