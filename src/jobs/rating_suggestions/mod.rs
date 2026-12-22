//! Background rating-suggestion jobs and the local rating detector client.

mod detector;

use std::num::NonZeroU16;
use std::time::Duration;

use self::detector::{Detector, Prediction};
use crate::db::{jobs, rating_suggestions as db};
use crate::error::{Error, Result};
use crate::model::{MediaItem, Rating};
use crate::state::AppState;

const IMAGE_LIMIT: usize = 12;
const IMAGE_DEADLINE: Duration = Duration::from_secs(25);
const INFERENCE_DEADLINE: Duration = Duration::from_secs(120);

pub async fn health(port: NonZeroU16) -> Result<()> {
    Detector::new(port)?.health().await
}

#[derive(Debug, Clone)]
struct ImagePrediction {
    position: i64,
    prediction: Prediction,
}

fn severity(label: Rating) -> u8 {
    match label {
        Rating::Sfw => 0,
        Rating::Questionable => 1,
        Rating::Explicit => 2,
    }
}

fn confidence(prediction: &Prediction) -> f64 {
    prediction.scores.for_rating(prediction.label)
}

/// Pick the highest-severity label across analyzed images, breaking ties by
/// the confidence for that label (then by the earlier image position). The
/// winning image supplies the scores; evidence images are the positions that
/// produced the same winning label.
fn aggregate(results: &[ImagePrediction]) -> Option<db::Recommendation> {
    let best = results.iter().max_by(|a, b| {
        severity(a.prediction.label)
            .cmp(&severity(b.prediction.label))
            .then_with(|| confidence(&a.prediction).total_cmp(&confidence(&b.prediction)))
            .then_with(|| b.position.cmp(&a.position))
    })?;
    let label = best.prediction.label;
    let mut images: Vec<i64> = results
        .iter()
        .filter(|item| item.prediction.label == label)
        .map(|item| item.position)
        .collect();
    images.sort_unstable();
    images.dedup();
    Some(db::Recommendation {
        label,
        score: confidence(&best.prediction),
        scores: best.prediction.scores,
        model: best.prediction.model.clone(),
        images,
    })
}

struct Scan {
    results: Vec<ImagePrediction>,
    scanned: usize,
    skipped: usize,
}

async fn scan(state: &AppState, media: &[MediaItem], job_id: i64) -> Result<Scan> {
    let detector = Detector::new(state.cfg.rating_suggestions.port)?;
    let media = media
        .iter()
        .enumerate()
        .filter(|(_, media)| !media.is_video)
        .take(IMAGE_LIMIT)
        .collect::<Vec<_>>();
    let total = media.len() as i64;
    state
        .db
        .call(move |conn| jobs::progress(conn, job_id, 0, total))
        .await?;
    let mut results = Vec::new();
    let (mut scanned, mut skipped) = (0usize, 0usize);
    for (index, (position, item)) in media.into_iter().enumerate() {
        let image = position as i64 + 1;
        let path = state.blobs.path_for(&item.blob_hash, &item.ext);
        let data =
            if item.bytes >= 0 && (item.bytes as u64) <= super::tag_suggestions::MAX_IMAGE_BYTES {
                super::tag_suggestions::read_image(&path).await
            } else {
                None
            };
        if let Some(bytes) = data
            && let Some(prediction) = detector.classify(bytes, IMAGE_DEADLINE).await?
        {
            scanned += 1;
            results.push(ImagePrediction {
                position: image,
                prediction,
            });
        } else {
            skipped += 1;
        }
        state
            .db
            .call(move |conn| jobs::progress(conn, job_id, index as i64 + 1, total))
            .await?;
    }
    Ok(Scan {
        results,
        scanned,
        skipped,
    })
}

pub(super) async fn run(state: &AppState, post_id: i64, job_id: i64) -> Result<super::JobReport> {
    if !state.cfg.rating_suggestions.enabled {
        return Err(Error::invalid("Rating suggestions are disabled"));
    }
    let input = state.db.call(move |conn| db::input(conn, post_id)).await?;
    let Scan {
        results,
        scanned,
        skipped,
    } = tokio::time::timeout(INFERENCE_DEADLINE, scan(state, &input.post.media, job_id))
        .await
        .map_err(|_| Error::Timeout("Rating detector analysis exceeded 120 seconds".into()))??;
    let Some(recommendation) = aggregate(&results) else {
        return Err(Error::invalid("No readable still images found to check"));
    };
    let message = state
        .db
        .call(move |conn| {
            db::finish(
                conn,
                post_id,
                job_id,
                &input.fingerprint,
                &recommendation,
                scanned,
                skipped,
            )
        })
        .await?;
    Ok(super::JobReport::Done {
        message,
        post_id: Some(post_id),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{Router, body::Bytes, http::StatusCode, response::IntoResponse, routing::post};
    use image::{Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};

    use super::*;
    use crate::db::posts::{self, NewMedia};
    use crate::db::rating_suggestions as cache;
    use crate::jobs::worker::JobWorker;
    use crate::model::PostState;
    use crate::source::NormalizedPost;

    fn prediction(
        label: Rating,
        sfw: f64,
        questionable: f64,
        explicit: f64,
        model: &str,
    ) -> Prediction {
        Prediction {
            label,
            scores: db::Scores {
                sfw,
                questionable,
                explicit,
            },
            model: model.into(),
        }
    }

    fn animated_gif(frames: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let frames =
            (0..frames).map(|_| Frame::new(RgbaImage::from_pixel(4, 4, Rgba([10, 20, 30, 255]))));
        GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
        bytes
    }

    fn blob(state: &AppState, hash: &str, ext: &str, bytes: &[u8]) -> NewMedia {
        let path = state.blobs.path_for(hash, ext);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        NewMedia {
            blob_hash: hash.into(),
            ext: ext.into(),
            mime: None,
            width: None,
            height: None,
            bytes: bytes.len() as i64,
            is_video: false,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    }

    #[test]
    fn aggregate_prefers_severity_then_confidence_and_collects_matching_evidence() {
        let results = vec![
            ImagePrediction {
                position: 1,
                prediction: prediction(Rating::Sfw, 0.95, 0.04, 0.01, "m@1"),
            },
            ImagePrediction {
                position: 2,
                prediction: prediction(Rating::Questionable, 0.2, 0.7, 0.1, "m@1"),
            },
            ImagePrediction {
                position: 3,
                prediction: prediction(Rating::Explicit, 0.1, 0.2, 0.7, "m@1"),
            },
            ImagePrediction {
                position: 4,
                prediction: prediction(Rating::Explicit, 0.02, 0.08, 0.9, "m@2"),
            },
        ];
        let result = aggregate(&results).unwrap();
        assert_eq!(result.label, Rating::Explicit);
        assert!((result.score - 0.9).abs() < 1e-9);
        assert_eq!(result.model, "m@2");
        assert_eq!(result.images, [3, 4]);

        let sfw = aggregate(&results[..1]).unwrap();
        assert_eq!(sfw.label, Rating::Sfw);
        assert!((sfw.score - 0.95).abs() < 1e-9);
        assert_eq!(sfw.images, [1]);

        // Same severity and confidence: the earlier position is authoritative.
        let tied = vec![
            ImagePrediction {
                position: 5,
                prediction: prediction(Rating::Questionable, 0.2, 0.6, 0.2, "early"),
            },
            ImagePrediction {
                position: 6,
                prediction: prediction(Rating::Questionable, 0.2, 0.6, 0.2, "late"),
            },
        ];
        let tied = aggregate(&tied).unwrap();
        assert_eq!(tied.model, "early");
        assert_eq!(tied.images, [5, 6]);
        assert!(aggregate(&[]).is_none());
    }

    #[tokio::test]
    async fn job_analyzes_stills_caches_result_and_handles_stale_and_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let mode = Arc::new(Mutex::new("normal"));
        let handler = {
            let seen = seen.clone();
            let mode = mode.clone();
            move |body: Bytes| {
                let seen = seen.clone();
                let mode = mode.clone();
                async move {
                    seen.lock().unwrap().push(body.to_vec());
                    if *mode.lock().unwrap() == "reject" {
                        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
                    }
                    match body.as_ref() {
                        b"still-one" => axum::Json(serde_json::json!({
                            "label": "questionable",
                            "scores": {"sfw": 0.2, "questionable": 0.6, "explicit": 0.2},
                            "model": "mock@v1"
                        }))
                        .into_response(),
                        b"still-two" => axum::Json(serde_json::json!({
                            "label": "explicit",
                            "scores": {"sfw": 0.1, "questionable": 0.2, "explicit": 0.7},
                            "model": "mock@v1"
                        }))
                        .into_response(),
                        other => panic!("unexpected image bytes: {other:?}"),
                    }
                }
            }
        };
        let server = tokio::spawn(async move {
            let router = Router::new().route("/api/classify", post(handler));
            axum::serve(listener, router).await.unwrap();
        });

        let directory = tempfile::tempdir().unwrap();
        let mut cfg =
            crate::config::Config::load_from_home(directory.path().to_path_buf()).unwrap();
        cfg.rating_suggestions.enabled = true;
        cfg.rating_suggestions.port = NonZeroU16::new(port).unwrap();
        let state = AppState::open(cfg, None).unwrap();

        let still_one = b"still-one".to_vec();
        let still_two = b"still-two".to_vec();
        let animated = animated_gif(2);
        let media = vec![
            blob(&state, "ratingstill01", "png", &still_one),
            NewMedia {
                blob_hash: "ratingvideo01".into(),
                ext: "mp4".into(),
                mime: None,
                width: None,
                height: None,
                bytes: 5,
                is_video: true,
                poster_hash: None,
                sensitive: false,
                meta_json: None,
            },
            blob(&state, "ratinganim01", "gif", &animated),
            blob(&state, "ratingstill02", "png", &still_two),
        ];
        let post = NormalizedPost::new("local", "rating-job");
        let post_id = state
            .db
            .call(move |conn| Ok(posts::upsert(conn, &post, &media)?.0))
            .await
            .unwrap();

        let (job_id, queued) = crate::jobs::create_rating_suggestions_job(&state, post_id)
            .await
            .unwrap();
        assert!(queued);
        let (duplicate, second_queued) =
            crate::jobs::create_rating_suggestions_job(&state, post_id)
                .await
                .unwrap();
        assert_eq!(duplicate, job_id);
        assert!(!second_queued);
        assert_eq!(JobWorker::new(state.clone()).drain().await.unwrap(), 1);
        let job = state
            .db
            .call(move |conn| jobs::get(conn, job_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.state, "done", "{:?}", job.message);
        let message = job.message.unwrap();
        assert!(message.contains("Suggested explicit"), "{message}");
        assert!(message.contains("2 analyzed"), "{message}");
        assert!(message.contains("1 skipped"), "{message}");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![still_one.clone(), still_two.clone()],
            "only readable still images reach the detector"
        );

        let stored = state
            .db
            .with(|conn| {
                Ok((
                    posts::get(conn, post_id)?,
                    cache::latest(conn, &posts::get(conn, post_id)?)?,
                ))
            })
            .unwrap();
        assert_eq!(
            stored.0.rating,
            Rating::Sfw,
            "suggestion does not change rating"
        );
        assert_eq!(
            stored.0.state,
            PostState::New,
            "suggestion does not review the post"
        );
        assert_eq!(stored.0.nsfw_override, None);
        let suggestion = stored.1.unwrap();
        assert_eq!(suggestion.label, Rating::Explicit);
        assert!((suggestion.score - 0.7).abs() < 1e-9);
        assert!((suggestion.scores.explicit - 0.7).abs() < 1e-9);
        assert_eq!(suggestion.model, "mock@v1");
        assert_eq!(suggestion.images, [4]);
        assert!(!suggestion.stale);

        // Source metadata changes make the cached suggestion stale.
        let mut changed = NormalizedPost::new("local", "rating-job");
        changed.raw_json = Some(r#"{"title":"updated"}"#.into());
        state
            .db
            .with(|conn| {
                posts::upsert(conn, &changed, &[])?;
                Ok(())
            })
            .unwrap();
        state
            .db
            .with(|conn| {
                let post = posts::get(conn, post_id)?;
                assert!(cache::latest(conn, &post)?.unwrap().stale);
                let error = cache::apply(conn, post_id).unwrap_err().to_string();
                assert!(error.contains("stale"), "{error}");
                assert_eq!(posts::get(conn, post_id)?.rating, Rating::Sfw);
                cache::dismiss(conn, post_id)?;
                assert!(cache::latest(conn, &post)?.is_none());
                Ok(())
            })
            .unwrap();

        // The detector rejecting every image fails the job without changing the post.
        *mode.lock().unwrap() = "reject";
        let (rejected_job, _) = crate::jobs::create_rating_suggestions_job(&state, post_id)
            .await
            .unwrap();
        assert_eq!(JobWorker::new(state.clone()).drain().await.unwrap(), 1);
        let rejected = state
            .db
            .call(move |conn| jobs::get(conn, rejected_job))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rejected.state, "failed");
        assert!(
            rejected
                .message
                .as_deref()
                .is_some_and(|text| text.contains("No readable still images")),
            "{:?}",
            rejected.message
        );
        state
            .db
            .with(|conn| {
                assert!(cache::latest(conn, &posts::get(conn, post_id)?)?.is_none());
                Ok(())
            })
            .unwrap();

        // A fresh run caches a new suggestion, then an unreachable detector fails
        // a later run while leaving that cached suggestion intact.
        *mode.lock().unwrap() = "normal";
        let (fresh_job, _) = crate::jobs::create_rating_suggestions_job(&state, post_id)
            .await
            .unwrap();
        assert_eq!(JobWorker::new(state.clone()).drain().await.unwrap(), 1);
        assert_eq!(
            state
                .db
                .call(move |conn| jobs::get(conn, fresh_job))
                .await
                .unwrap()
                .unwrap()
                .state,
            "done"
        );
        server.abort();
        let _ = server.await;
        let (failed_job, _) = crate::jobs::create_rating_suggestions_job(&state, post_id)
            .await
            .unwrap();
        assert_eq!(JobWorker::new(state.clone()).drain().await.unwrap(), 1);
        let failed = state
            .db
            .call(move |conn| jobs::get(conn, failed_job))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(failed.state, "failed");
        assert!(
            failed
                .message
                .as_deref()
                .is_some_and(|text| text.contains("unreachable")),
            "{:?}",
            failed.message
        );
        state
            .db
            .with(|conn| {
                let post = posts::get(conn, post_id)?;
                let cached = cache::latest(conn, &post)?.unwrap();
                assert_eq!(cached.label, Rating::Explicit);
                Ok(())
            })
            .unwrap();
    }
}
