//! Local embedding sidecar client and optional indexing for semantic search.
//!
//! The sidecar contract is a loopback service on `127.0.0.1:<port>` (default
//! 8792): `GET /api/health`, `POST /api/embed/image` with raw image bytes, and
//! `POST /api/embed/text` with `{"text": "..."}`. Both embed endpoints return
//! `{"model": "...", "dimensions": N, "vector": [...]}` in the same L2-normalized
//! CLIP space. This module validates and defensively normalizes those vectors,
//! indexes saved-post still images in bounded batches under a staging lock, and
//! records per-blob backoff in `embedding_failures` when the sidecar fails.

use std::num::NonZeroU16;
use std::time::Duration;

use reqwest::{Client as HttpClient, Response, StatusCode};
use serde::Deserialize;

use crate::blob::BlobStore;
use crate::config::Config;
use crate::db::embeddings::{self as db, PendingBlob};
use crate::error::{Error, Result};
use crate::state::AppState;

/// The sidecar rejects image bodies above 20 MiB; the client checks first.
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// The sidecar rejects text request bodies above 64 KiB; the client checks first.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_MODEL_BYTES: usize = 255;
const MAX_DIMENSIONS: usize = 8192;
const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
const IMAGE_TIMEOUT: Duration = Duration::from_secs(60);
const TEXT_TIMEOUT: Duration = Duration::from_secs(15);
const BATCH_SIZE: i64 = 16;
const LOCK_NAME: &str = "embeddings.lock";
const RESPONSE_ERROR: &str = "The embedding sidecar returned an invalid response.";
const NOT_READY_ERROR: &str =
    "The embedding sidecar is not ready. Check the service log and configured port.";
const UNREACHABLE_ERROR: &str =
    "Cannot reach the embedding sidecar. Start it and check the configured port.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub model: String,
    pub dimensions: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Embedding {
    pub model: String,
    pub dimensions: usize,
    /// Unit-length vector in the sidecar's shared image/text space.
    pub vector: Vec<f32>,
}

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    health: Duration,
    image: Duration,
    text: Duration,
}

const DEFAULT_TIMEOUTS: Timeouts = Timeouts {
    health: HEALTH_TIMEOUT,
    image: IMAGE_TIMEOUT,
    text: TEXT_TIMEOUT,
};

/// Loopback-only HTTP client for the local embedding sidecar.
#[derive(Clone)]
pub struct Client {
    http: HttpClient,
    port: NonZeroU16,
    timeouts: Timeouts,
}

impl Client {
    pub fn new(port: NonZeroU16) -> Result<Self> {
        Ok(Self {
            http: crate::http::loopback_client()?,
            port,
            timeouts: DEFAULT_TIMEOUTS,
        })
    }

    /// Build a client only when `[embeddings] enabled = true`.
    pub fn from_config(cfg: &Config) -> Result<Option<Self>> {
        if !cfg.embeddings.enabled {
            return Ok(None);
        }
        Self::new(cfg.embeddings.port).map(Some)
    }

    fn endpoint(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/api/{path}", self.port)
    }

    /// Fetch the sidecar's model identity and embedding dimension.
    pub async fn health(&self) -> Result<ModelInfo> {
        let response = self
            .http
            .get(self.endpoint("health"))
            .timeout(self.timeouts.health)
            .send()
            .await
            .map_err(connection_error)?;
        if response.status() != StatusCode::OK {
            return Err(Error::other(NOT_READY_ERROR));
        }
        let body = read_response(response).await?;
        parse_health(&body)
    }

    /// Embed raw image bytes (must decode in the sidecar; ≤20 MiB).
    pub async fn embed_image(&self, bytes: &[u8]) -> Result<Embedding> {
        if bytes.is_empty() {
            return Err(Error::invalid("Image data is empty"));
        }
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(Error::invalid(
                "Image exceeds the 20 MiB embedding sidecar limit",
            ));
        }
        let response = self
            .http
            .post(self.endpoint("embed/image"))
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .timeout(self.timeouts.image)
            .body(bytes.to_vec())
            .send()
            .await
            .map_err(connection_error)?;
        self.parse_embedding_response(response).await
    }

    /// Embed a non-empty text query (JSON body ≤64 KiB).
    pub async fn embed_text(&self, text: &str) -> Result<Embedding> {
        if text.trim().is_empty() {
            return Err(Error::invalid("Search text must not be empty"));
        }
        let body = serde_json::to_vec(&serde_json::json!({ "text": text }))?;
        if body.len() > MAX_TEXT_BYTES {
            return Err(Error::invalid(
                "Search text exceeds the 64 KiB embedding sidecar limit",
            ));
        }
        let response = self
            .http
            .post(self.endpoint("embed/text"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(self.timeouts.text)
            .body(body)
            .send()
            .await
            .map_err(connection_error)?;
        self.parse_embedding_response(response).await
    }

    async fn parse_embedding_response(&self, response: Response) -> Result<Embedding> {
        let status = response.status();
        match status {
            StatusCode::OK => {
                let body = read_response(response).await?;
                parse_embedding(&body)
            }
            StatusCode::SERVICE_UNAVAILABLE => Err(Error::other(
                "The embedding sidecar is busy. Try again shortly.",
            )),
            StatusCode::BAD_REQUEST
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
            | StatusCode::UNPROCESSABLE_ENTITY => Err(Error::invalid(format!(
                "The embedding sidecar rejected the request (HTTP {}).",
                status.as_u16()
            ))),
            other => Err(Error::other(format!(
                "The embedding sidecar returned HTTP {}.",
                other.as_u16()
            ))),
        }
    }
}

/// Doctor/liveness helper for the configured loopback sidecar.
pub async fn health(port: NonZeroU16) -> Result<()> {
    Client::new(port)?.health().await.map(|_| ())
}

#[derive(Deserialize)]
struct RawHealth {
    status: String,
    model: String,
    dimensions: usize,
}

#[derive(Deserialize)]
struct RawEmbedding {
    model: String,
    dimensions: usize,
    vector: Vec<f32>,
}

fn validate_space(model: &str, dimensions: usize) -> Result<()> {
    if model.is_empty() || model.len() > MAX_MODEL_BYTES || model.chars().any(char::is_control) {
        return Err(Error::other(RESPONSE_ERROR));
    }
    if dimensions == 0 || dimensions > MAX_DIMENSIONS {
        return Err(Error::other(RESPONSE_ERROR));
    }
    Ok(())
}

fn parse_health(body: &[u8]) -> Result<ModelInfo> {
    let raw: RawHealth = serde_json::from_slice(body).map_err(|_| Error::other(RESPONSE_ERROR))?;
    if raw.status != "ok" {
        return Err(Error::other(NOT_READY_ERROR));
    }
    validate_space(&raw.model, raw.dimensions)?;
    Ok(ModelInfo {
        model: raw.model,
        dimensions: raw.dimensions,
    })
}

fn validate_embedding(raw: RawEmbedding) -> Result<Embedding> {
    validate_space(&raw.model, raw.dimensions)?;
    if raw.vector.len() != raw.dimensions || raw.vector.iter().any(|value| !value.is_finite()) {
        return Err(Error::other(RESPONSE_ERROR));
    }
    let norm = raw
        .vector
        .iter()
        .map(|value| {
            let value = f64::from(*value);
            value * value
        })
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return Err(Error::other(RESPONSE_ERROR));
    }
    // Defensively re-normalize even though the sidecar already returns unit
    // vectors, so a future sidecar bug cannot poison cosine search.
    let vector = raw
        .vector
        .into_iter()
        .map(|value| (f64::from(value) / norm) as f32)
        .collect();
    Ok(Embedding {
        model: raw.model,
        dimensions: raw.dimensions,
        vector,
    })
}

fn parse_embedding(body: &[u8]) -> Result<Embedding> {
    let raw: RawEmbedding =
        serde_json::from_slice(body).map_err(|_| Error::other(RESPONSE_ERROR))?;
    validate_embedding(raw)
}

async fn read_response(mut response: Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(connection_error)? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(Error::other(
                "The embedding sidecar response exceeded the size limit.",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn connection_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout("The embedding sidecar did not respond. Check the service log.".into())
    } else {
        Error::other(UNREACHABLE_ERROR)
    }
}

enum PreparedImage {
    Image(Vec<u8>),
    Skipped(&'static str),
}

/// Index up to a bounded batch of saved-post still images that are missing the
/// sidecar's current model embedding. Returns the number of vectors stored.
///
/// Disabled configuration is a no-op. A staging lock like duplicate indexing
/// keeps batches from different workers from overlapping. Animated and video
/// media are never sent to the sidecar; animated blobs are recorded as skipped
/// for the current model, while ordinary failures back off in
/// `embedding_failures`.
pub async fn index_batch(state: &AppState) -> Result<usize> {
    if !state.cfg.embeddings.enabled {
        return Ok(0);
    }
    let Some(_lock) = state.try_staging_lock(LOCK_NAME).await? else {
        return Ok(0);
    };
    let client = Client::new(state.cfg.embeddings.port)?;
    let info = client.health().await?;
    let pending = {
        let model = info.model.clone();
        let dimensions = info.dimensions;
        state
            .db
            .call(move |conn| db::pending(conn, &model, dimensions, BATCH_SIZE))
            .await?
    };
    if pending.is_empty() {
        return Ok(0);
    }

    let mut stored = 0;
    for item in pending {
        let blobs = state.blobs.clone();
        let pending_item = item.clone();
        let prepared =
            tokio::task::spawn_blocking(move || prepare_image(&blobs, &pending_item)).await?;
        match prepared {
            Ok(PreparedImage::Skipped(reason)) => {
                let db_handle = state.db.clone();
                let hash = item.blob_hash;
                let model = info.model.clone();
                db_handle
                    .call(move |conn| db::mark_skipped(conn, &hash, &model, reason))
                    .await?;
            }
            Ok(PreparedImage::Image(bytes)) => match client.embed_image(&bytes).await {
                Ok(embedding)
                    if embedding.model == info.model && embedding.dimensions == info.dimensions =>
                {
                    let db_handle = state.db.clone();
                    let hash = item.blob_hash;
                    let model = info.model.clone();
                    let dimensions = info.dimensions;
                    let vector = embedding.vector;
                    db_handle
                        .call(move |conn| db::store(conn, &hash, &model, dimensions, &vector))
                        .await?;
                    stored += 1;
                }
                Ok(_) => {
                    let db_handle = state.db.clone();
                    let hash = item.blob_hash;
                    let model = info.model.clone();
                    let message =
                        "The embedding sidecar changed model or dimensions during the batch.";
                    db_handle
                        .call(move |conn| db::record_failure(conn, &hash, &model, message))
                        .await?;
                }
                Err(error) => {
                    let db_handle = state.db.clone();
                    let hash = item.blob_hash;
                    let model = info.model.clone();
                    let message = error.to_string();
                    db_handle
                        .call(move |conn| db::record_failure(conn, &hash, &model, &message))
                        .await?;
                }
            },
            Err(error) => {
                let db_handle = state.db.clone();
                let hash = item.blob_hash;
                let model = info.model.clone();
                let message = error.to_string();
                db_handle
                    .call(move |conn| db::record_failure(conn, &hash, &model, &message))
                    .await?;
            }
        }
    }
    Ok(stored)
}

fn prepare_image(blobs: &BlobStore, item: &PendingBlob) -> Result<PreparedImage> {
    if original_is_animated(blobs, item)? {
        return Ok(PreparedImage::Skipped("animated image"));
    }
    Ok(PreparedImage::Image(read_image_bytes(blobs, item)?))
}

/// Detect animated GIF, APNG and animated WebP from the original blob before
/// choosing the (always still) thumbnail payload. Non-animation extensions are
/// cheap no-ops.
fn original_is_animated(blobs: &BlobStore, item: &PendingBlob) -> Result<bool> {
    use std::fs::File;
    use std::io::BufReader;

    use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
    use image::{AnimationDecoder, ImageDecoder};

    let ext = item.ext.to_ascii_lowercase();
    if !matches!(ext.as_str(), "gif" | "png" | "webp") {
        return Ok(false);
    }
    let path = blobs.path_for(&item.blob_hash, &item.ext);
    if !path.is_file() {
        return Ok(false);
    }
    let reader = BufReader::new(File::open(&path)?);
    match ext.as_str() {
        "png" => {
            let decoder = PngDecoder::new(reader)?;
            Ok(decoder.is_apng()?)
        }
        "webp" => Ok(WebPDecoder::new(reader)?.has_animation()),
        "gif" => {
            let mut decoder = GifDecoder::new(reader)?;
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(128 * 1024 * 1024);
            decoder.set_limits(limits)?;
            Ok(decoder.into_frames().nth(1).is_some())
        }
        _ => Ok(false),
    }
}

/// Prefer the archive's still thumbnail when present and readable, otherwise
/// use the original blob. Both paths are capped at the sidecar's 20 MiB limit.
fn read_image_bytes(blobs: &BlobStore, item: &PendingBlob) -> Result<Vec<u8>> {
    let thumb = blobs.thumb_path(&item.blob_hash);
    if let Ok(metadata) = std::fs::metadata(&thumb)
        && metadata.is_file()
        && metadata.len() > 0
        && metadata.len() <= MAX_IMAGE_BYTES as u64
        && let Ok(bytes) = std::fs::read(&thumb)
        && !bytes.is_empty()
    {
        return Ok(bytes);
    }

    let original = blobs.path_for(&item.blob_hash, &item.ext);
    let metadata = std::fs::metadata(&original)?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(Error::invalid(format!(
            "embedded image {} is empty or not a file",
            item.blob_hash
        )));
    }
    if metadata.len() > MAX_IMAGE_BYTES as u64 {
        return Err(Error::invalid(format!(
            "embedded image {} exceeds the 20 MiB sidecar limit and has no thumbnail",
            item.blob_hash
        )));
    }
    let bytes = std::fs::read(&original)?;
    if bytes.is_empty() {
        return Err(Error::invalid(format!(
            "embedded image {} is empty",
            item.blob_hash
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use axum::{
        Json, Router,
        body::Bytes,
        extract::State,
        response::{IntoResponse, Response as AxumResponse},
        routing::{get, post},
    };
    use chrono::{Duration as ChronoDuration, Utc};
    use image::{Frame, RgbaImage, codecs::gif::GifEncoder};
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;
    use crate::db::embeddings::{self as stored, Status};

    #[derive(Default)]
    struct MockState {
        model: String,
        dimensions: usize,
        image_vectors: HashMap<Vec<u8>, Vec<f32>>,
        text_vectors: HashMap<String, Vec<f32>>,
        image_error: Option<StatusCode>,
        health_body: Option<String>,
        image_response_model: Option<String>,
        image_response_dimensions: Option<usize>,
        image_calls: Vec<Vec<u8>>,
        text_calls: Vec<String>,
    }

    impl MockState {
        fn new(model: &str, dimensions: usize) -> Self {
            Self {
                model: model.to_string(),
                dimensions,
                ..Self::default()
            }
        }
    }

    struct MockSidecar {
        state: Arc<Mutex<MockState>>,
        port: NonZeroU16,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for MockSidecar {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn default_vector(dimensions: usize) -> Vec<f32> {
        let mut vector = vec![0.0; dimensions];
        if let Some(first) = vector.first_mut() {
            *first = 1.0;
        }
        vector
    }

    async fn mock_health(State(state): State<Arc<Mutex<MockState>>>) -> AxumResponse {
        let state = state.lock().unwrap();
        if let Some(body) = &state.health_body {
            return (StatusCode::OK, body.clone()).into_response();
        }
        (
            StatusCode::OK,
            Json(json!({
                "status": "ok",
                "model": state.model,
                "dimensions": state.dimensions,
            })),
        )
            .into_response()
    }

    async fn mock_image(State(state): State<Arc<Mutex<MockState>>>, body: Bytes) -> AxumResponse {
        let mut state = state.lock().unwrap();
        state.image_calls.push(body.to_vec());
        if let Some(status) = state.image_error {
            return (status, "mock image error".to_string()).into_response();
        }
        let dimensions = state.image_response_dimensions.unwrap_or(state.dimensions);
        let model = state
            .image_response_model
            .clone()
            .unwrap_or_else(|| state.model.clone());
        let vector = state
            .image_vectors
            .get(body.as_ref())
            .cloned()
            .unwrap_or_else(|| default_vector(dimensions));
        (
            StatusCode::OK,
            Json(json!({
                "model": model,
                "dimensions": dimensions,
                "vector": vector,
            })),
        )
            .into_response()
    }

    async fn mock_text(
        State(state): State<Arc<Mutex<MockState>>>,
        Json(payload): Json<serde_json::Value>,
    ) -> AxumResponse {
        let text = payload
            .get("text")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        {
            state.lock().unwrap().text_calls.push(text.clone());
        }
        match text.as_str() {
            "fail" => {
                return (StatusCode::BAD_REQUEST, "mock rejection".to_string()).into_response();
            }
            "slow" => tokio::time::sleep(Duration::from_millis(200)).await,
            "bad-json" => return (StatusCode::OK, "{".to_string()).into_response(),
            "oversized" => {
                return (StatusCode::OK, " ".repeat(MAX_RESPONSE_BYTES + 100)).into_response();
            }
            _ => {}
        }
        let state = state.lock().unwrap();
        let mut model = state.model.clone();
        let mut dimensions = state.dimensions;
        let mut vector = state
            .text_vectors
            .get(&text)
            .cloned()
            .unwrap_or_else(|| default_vector(dimensions));
        match text.as_str() {
            "wrong-vector" => vector = vec![1.0],
            "empty-model" => model.clear(),
            "dims-zero" => {
                dimensions = 0;
                vector.clear();
            }
            "wrong-dims" => {
                dimensions += 1;
                vector = default_vector(dimensions);
            }
            "zero-vector" => vector = vec![0.0; dimensions],
            _ => {}
        }
        (
            StatusCode::OK,
            Json(json!({
                "model": model,
                "dimensions": dimensions,
                "vector": vector,
            })),
        )
            .into_response()
    }

    impl MockSidecar {
        async fn start(model: &str, dimensions: usize) -> Self {
            let state = Arc::new(Mutex::new(MockState::new(model, dimensions)));
            let router = Router::new()
                .route("/api/health", get(mock_health))
                .route("/api/embed/image", post(mock_image))
                .route("/api/embed/text", post(mock_text))
                .with_state(state.clone());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
            let task = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            Self { state, port, task }
        }

        fn set_model(&self, model: &str, dimensions: usize) {
            let mut state = self.state.lock().unwrap();
            state.model = model.to_string();
            state.dimensions = dimensions;
        }

        fn set_image_vector(&self, bytes: &[u8], vector: &[f32]) {
            self.state
                .lock()
                .unwrap()
                .image_vectors
                .insert(bytes.to_vec(), vector.to_vec());
        }

        fn set_text_vector(&self, text: &str, vector: &[f32]) {
            self.state
                .lock()
                .unwrap()
                .text_vectors
                .insert(text.to_string(), vector.to_vec());
        }

        fn image_calls(&self) -> Vec<Vec<u8>> {
            self.state.lock().unwrap().image_calls.clone()
        }

        fn clear_calls(&self) {
            let mut state = self.state.lock().unwrap();
            state.image_calls.clear();
            state.text_calls.clear();
        }
    }

    struct TestState {
        state: AppState,
        _home: tempfile::TempDir,
    }

    async fn test_state(port: Option<NonZeroU16>) -> TestState {
        let home = tempfile::tempdir().unwrap();
        let mut cfg = Config::load_from_home(home.path().join("home")).unwrap();
        if let Some(port) = port {
            cfg.embeddings.enabled = true;
            cfg.embeddings.port = port;
        }
        let state = AppState::open(cfg, None).unwrap();
        TestState { state, _home: home }
    }

    fn write_blob(state: &AppState, hash: &str, ext: &str, bytes: &[u8], thumb: Option<&[u8]>) {
        let path = state.blobs.path_for(hash, ext);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        if let Some(thumb) = thumb {
            let thumb_path = state.blobs.thumb_path(hash);
            std::fs::create_dir_all(thumb_path.parent().unwrap()).unwrap();
            std::fs::write(thumb_path, thumb).unwrap();
        }
    }

    fn animated_gif(frame_count: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let frames = (0..frame_count).map(|_| Frame::new(RgbaImage::new(8, 8)));
        GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
        bytes
    }

    fn image_calls_are(mock: &MockSidecar, expected: &[&[u8]]) {
        let calls = mock.image_calls();
        assert_eq!(calls.len(), expected.len(), "unexpected image call count");
        for (index, (actual, expected)) in calls.iter().zip(expected).enumerate() {
            assert_eq!(actual.as_slice(), *expected, "image call {index} differs");
        }
    }

    #[tokio::test]
    async fn client_validates_health_embeddings_normalizes_and_caps_responses() {
        let mock = MockSidecar::start("model-a", 2).await;
        let client = Client::new(mock.port).unwrap();
        assert_eq!(
            client.health().await.unwrap(),
            ModelInfo {
                model: "model-a".into(),
                dimensions: 2,
            }
        );

        mock.set_image_vector(b"img", &[3.0, 4.0]);
        mock.set_text_vector("fox", &[0.0, 2.0]);
        let image = client.embed_image(b"img").await.unwrap();
        assert_eq!(image.model, "model-a");
        assert_eq!(image.dimensions, 2);
        assert!((image.vector[0] - 0.6).abs() < 1e-6);
        assert!((image.vector[1] - 0.8).abs() < 1e-6);
        assert!(
            (image
                .vector
                .iter()
                .map(|value| f64::from(*value).powi(2))
                .sum::<f64>()
                .sqrt()
                - 1.0)
                .abs()
                < 1e-6
        );
        let text = client.embed_text("fox").await.unwrap();
        assert_eq!(text.vector, vec![0.0, 1.0]);
        {
            let state = mock.state.lock().unwrap();
            assert_eq!(state.image_calls, vec![b"img".to_vec()]);
            assert_eq!(state.text_calls, vec!["fox".to_string()]);
        }

        // Local input checks never reach the sidecar.
        assert!(client.embed_image(b"").await.is_err());
        assert!(client.embed_text("   ").await.is_err());
        assert!(
            client
                .embed_text(&"a".repeat(MAX_TEXT_BYTES))
                .await
                .is_err()
        );
        assert!(
            client
                .embed_image(&vec![0_u8; MAX_IMAGE_BYTES + 1])
                .await
                .is_err()
        );
        assert_eq!(mock.image_calls().len(), 1);

        // Invalid response shapes, dimensions, model names and finite values.
        for text in [
            "wrong-vector",
            "empty-model",
            "zero-vector",
            "dims-zero",
            "bad-json",
        ] {
            let error = client.embed_text(text).await.unwrap_err();
            assert!(
                error.to_string().contains("invalid response")
                    || error.to_string().contains("not ready"),
                "{text}: {error}"
            );
        }
        let rejected = client.embed_text("fail").await.unwrap_err();
        assert!(rejected.to_string().contains("rejected"));
        assert!(!rejected.to_string().contains("mock rejection"));
        mock.state.lock().unwrap().image_error = Some(StatusCode::SERVICE_UNAVAILABLE);
        let busy = client.embed_image(b"img").await.unwrap_err();
        assert!(busy.to_string().contains("busy"));
        mock.state.lock().unwrap().image_error = None;

        let oversized = client.embed_text("oversized").await.unwrap_err();
        assert!(oversized.to_string().contains("size limit"));

        assert!(
            validate_embedding(RawEmbedding {
                model: "m".into(),
                dimensions: 2,
                vector: vec![f32::NAN, 0.0],
            })
            .is_err()
        );
        assert!(
            validate_embedding(RawEmbedding {
                model: "m".into(),
                dimensions: 2,
                vector: vec![f32::INFINITY, 0.0],
            })
            .is_err()
        );

        // Health response validation.
        for body in [
            r#"{"status":"starting","model":"m","dimensions":2}"#,
            r#"{"status":"ok","model":"","dimensions":2}"#,
            r#"{"status":"ok","model":"m","dimensions":0}"#,
            r#"{"status":"ok","model":"m","dimensions":2,"extra":true}"#,
            "{",
        ] {
            mock.state.lock().unwrap().health_body = Some(body.to_string());
            let result = client.health().await;
            if body.contains("extra") {
                assert_eq!(
                    result.unwrap(),
                    ModelInfo {
                        model: "m".into(),
                        dimensions: 2,
                    }
                );
            } else {
                assert!(result.is_err(), "{body} should be rejected");
            }
        }
        mock.state.lock().unwrap().health_body = None;
        assert!(client.health().await.is_ok());

        // Custom short timeout returns Error::Timeout without hanging.
        let fast = Client {
            http: crate::http::loopback_client().unwrap(),
            port: mock.port,
            timeouts: Timeouts {
                health: Duration::from_millis(100),
                image: Duration::from_millis(100),
                text: Duration::from_millis(30),
            },
        };
        let timed_out = fast.embed_text("slow").await.unwrap_err();
        assert!(matches!(timed_out, Error::Timeout(_)), "{timed_out}");

        // from_config respects the enabled switch.
        let home = tempfile::tempdir().unwrap();
        let mut cfg = Config::load_from_home(home.path().join("home")).unwrap();
        assert!(Client::from_config(&cfg).unwrap().is_none());
        cfg.embeddings.enabled = true;
        cfg.embeddings.port = mock.port;
        assert_eq!(
            Client::from_config(&cfg)
                .unwrap()
                .unwrap()
                .health()
                .await
                .unwrap()
                .model,
            "model-a"
        );

        // An unused loopback port produces the friendly unreachable error.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let free_port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
        drop(listener);
        let unreachable = Client::new(free_port)
            .unwrap()
            .embed_text("hello")
            .await
            .unwrap_err();
        assert!(unreachable.to_string().contains("Cannot reach"));
    }

    #[tokio::test]
    async fn index_batch_embeds_still_images_prefers_thumbnails_and_skips_videos_and_animations() {
        let mock = MockSidecar::start("model-a", 3).await;
        let animated = animated_gif(2);
        let still_gif = animated_gif(1);
        mock.set_image_vector(b"red-thumb", &[2.0, 0.0, 0.0]);
        mock.set_image_vector(b"red-original", &[0.0, 0.0, 1.0]);
        mock.set_image_vector(b"orange-original", &[0.8, 0.6, 0.0]);
        mock.set_image_vector(b"blue-original", &[0.0, 0.0, 1.0]);
        mock.set_image_vector(&still_gif, &[0.0, 1.0, 0.0]);
        mock.set_image_vector(&animated, &[1.0, 0.0, 0.0]);
        mock.set_image_vector(b"anim-thumb", &[0.0, 1.0, 0.0]);
        mock.set_text_vector("warm", &[0.8, 0.6, 0.0]);
        mock.set_text_vector("red", &[1.0, 0.0, 0.0]);

        let test = test_state(Some(mock.port)).await;
        let state = &test.state;
        write_blob(state, "red", "jpg", b"red-original", Some(b"red-thumb"));
        write_blob(state, "orange", "jpg", b"orange-original", None);
        write_blob(state, "blue", "jpg", b"blue-original", None);
        write_blob(state, "video", "mp4", b"video-bytes", None);
        write_blob(state, "anim", "gif", &animated, Some(b"anim-thumb"));
        write_blob(state, "still-gif", "gif", &still_gif, None);
        write_blob(state, "source-only", "jpg", b"source-only", None);
        state
            .db
            .with(|conn| stored::seed_index_test_fixture(conn))
            .unwrap();

        assert_eq!(index_batch(state).await.unwrap(), 4);
        image_calls_are(
            &mock,
            &[
                b"blue-original",
                b"orange-original",
                b"red-thumb",
                still_gif.as_slice(),
            ],
        );
        let mock_after_first = mock.image_calls();
        // A second pass has nothing new; skipped animated media stays excluded.
        assert_eq!(index_batch(state).await.unwrap(), 0);
        assert_eq!(mock.image_calls(), mock_after_first);

        let status = state
            .db
            .with(|conn| stored::status(conn, "model-a", 3))
            .unwrap();
        assert_eq!(
            status,
            Status {
                total: 5,
                embedded: 4,
                pending: 0,
                failed: 0,
                skipped: 1,
            }
        );
        let red = state
            .db
            .with(|conn| stored::load(conn, "red", "model-a", 3))
            .unwrap()
            .unwrap();
        assert_eq!(red, vec![1.0, 0.0, 0.0]);
        let skipped = state
            .db
            .with(|conn| stored::failure(conn, "anim", "model-a"))
            .unwrap()
            .unwrap();
        assert_eq!(skipped.next_attempt_at, None);
        assert_eq!(skipped.last_error.as_deref(), Some("animated image"));

        let warm = client_text(&mock.port, "warm").await;
        let hits = state
            .db
            .with(|conn| stored::search(conn, &warm.model, warm.dimensions, &warm.vector, None, 10))
            .unwrap();
        assert_eq!(
            hits.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
            [2, 1, 6, 3]
        );
        assert!((hits[0].score - 1.0).abs() < 1e-5);
        assert!((hits[1].score - 0.8).abs() < 1e-5);
        let excluded = state
            .db
            .with(|conn| {
                stored::search(conn, &warm.model, warm.dimensions, &warm.vector, Some(2), 2)
            })
            .unwrap();
        assert_eq!(
            excluded.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
            [1, 6]
        );
        let red_text = client_text(&mock.port, "red").await;
        let red_hits = state
            .db
            .with(|conn| {
                stored::search(
                    conn,
                    &red_text.model,
                    red_text.dimensions,
                    &red_text.vector,
                    None,
                    10,
                )
            })
            .unwrap();
        assert_eq!(
            red_hits.iter().map(|hit| hit.post_id).collect::<Vec<_>>(),
            [1, 2, 3, 6]
        );
        assert_eq!(mock.image_calls(), mock_after_first);
    }

    async fn client_text(port: &NonZeroU16, text: &str) -> Embedding {
        Client::new(*port).unwrap().embed_text(text).await.unwrap()
    }

    #[tokio::test]
    async fn failure_backoff_prevents_immediate_retry_and_retry_then_succeeds() {
        let mock = MockSidecar::start("model-a", 2).await;
        mock.set_image_vector(b"bad", &[1.0, 0.0]);
        mock.state.lock().unwrap().image_error = Some(StatusCode::SERVICE_UNAVAILABLE);
        let test = test_state(Some(mock.port)).await;
        let state = &test.state;
        write_blob(state, "bad", "jpg", b"bad", None);
        state
            .db
            .with(|conn| stored::seed_single_blob_fixture(conn, "bad", "jpg", 3))
            .unwrap();

        assert_eq!(index_batch(state).await.unwrap(), 0);
        assert_eq!(mock.image_calls().len(), 1);
        let failure = state
            .db
            .with(|conn| stored::failure(conn, "bad", "model-a"))
            .unwrap()
            .unwrap();
        assert_eq!(failure.attempts, 1);
        assert!(
            failure
                .last_error
                .as_deref()
                .is_some_and(|text| text.contains("busy"))
        );
        let due = failure.next_attempt_at.unwrap();
        assert!(due > Utc::now());

        // Inside the backoff window the blob is neither claimed nor sent again.
        assert_eq!(index_batch(state).await.unwrap(), 0);
        assert_eq!(mock.image_calls().len(), 1);
        let later = Utc::now() + ChronoDuration::minutes(5);
        let pending_later = state
            .db
            .with(|conn| stored::pending_with_clock(conn, "model-a", 2, later, 10))
            .unwrap();
        assert_eq!(
            pending_later
                .iter()
                .map(|item| item.blob_hash.as_str())
                .collect::<Vec<_>>(),
            ["bad"]
        );
        let not_yet = state
            .db
            .with(|conn| stored::pending_with_clock(conn, "model-a", 2, Utc::now(), 10))
            .unwrap();
        assert!(not_yet.is_empty());

        // Clearing the sidecar error and making failures due retries successfully.
        mock.state.lock().unwrap().image_error = None;
        assert_eq!(
            state
                .db
                .with(|conn| stored::retry_failed(conn, "model-a"))
                .unwrap(),
            1
        );
        assert_eq!(index_batch(state).await.unwrap(), 1);
        assert_eq!(mock.image_calls().len(), 2);
        assert_eq!(
            state
                .db
                .with(|conn| stored::failure(conn, "bad", "model-a"))
                .unwrap(),
            None
        );
        assert_eq!(
            state
                .db
                .with(|conn| stored::load(conn, "bad", "model-a", 2))
                .unwrap(),
            Some(vec![1.0, 0.0])
        );
    }

    #[tokio::test]
    async fn model_or_dimension_change_reembeds_without_mixing_spaces() {
        let mock = MockSidecar::start("model-a", 2).await;
        mock.set_image_vector(b"one-bytes", &[1.0, 0.0]);
        mock.set_image_vector(b"two-bytes", &[0.8, 0.6]);
        let test = test_state(Some(mock.port)).await;
        let state = &test.state;
        write_blob(state, "one", "jpg", b"one-bytes", None);
        write_blob(state, "two", "jpg", b"two-bytes", None);
        state
            .db
            .with(|conn| stored::seed_two_blob_fixture(conn, "one", "two"))
            .unwrap();
        let post_ids = |state: &AppState, model: &str, dims: usize, query: &[f32]| {
            state
                .db
                .with(|conn| stored::search(conn, model, dims, query, None, 10))
                .map(|hits| hits.into_iter().map(|hit| hit.post_id).collect::<Vec<_>>())
                .unwrap()
        };

        assert_eq!(index_batch(state).await.unwrap(), 2);
        assert_eq!(post_ids(state, "model-a", 2, &[1.0, 0.0]), [1, 2]);
        assert_eq!(mock.image_calls().len(), 2);

        // New model and dimension: every blob is pending again for the new space.
        mock.set_model("model-b", 3);
        mock.clear_calls();
        mock.set_image_vector(b"one-bytes", &[0.0, 0.0, 1.0]);
        mock.set_image_vector(b"two-bytes", &[0.0, 1.0, 0.0]);
        assert_eq!(index_batch(state).await.unwrap(), 2);
        assert_eq!(mock.image_calls().len(), 2);
        assert_eq!(post_ids(state, "model-b", 3, &[0.0, 1.0, 0.0]), [2, 1]);
        // Old model rows remain only in their own space.
        assert_eq!(post_ids(state, "model-a", 2, &[1.0, 0.0]), [1, 2]);
        assert!(
            state
                .db
                .with(|conn| stored::search(conn, "model-b", 2, &[1.0, 0.0], None, 10))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            state
                .db
                .with(|conn| stored::load(conn, "one", "model-b", 3))
                .unwrap(),
            Some(vec![0.0, 0.0, 1.0])
        );

        // Same model name with a changed dimension re-embeds and replaces its row.
        mock.set_model("model-b", 4);
        mock.clear_calls();
        mock.set_image_vector(b"one-bytes", &[0.0, 0.0, 0.0, 1.0]);
        mock.set_image_vector(b"two-bytes", &[0.0, 1.0, 0.0, 0.0]);
        assert_eq!(index_batch(state).await.unwrap(), 2);
        assert_eq!(post_ids(state, "model-b", 4, &[0.0, 0.0, 0.0, 1.0]), [1, 2]);
        assert!(
            state
                .db
                .with(|conn| stored::search(conn, "model-b", 3, &[0.0, 1.0, 0.0], None, 10))
                .unwrap()
                .is_empty()
        );
        assert_eq!(post_ids(state, "model-a", 2, &[1.0, 0.0]), [1, 2]);
        let status = state
            .db
            .with(|conn| stored::status(conn, "model-b", 4))
            .unwrap();
        assert_eq!(
            status,
            Status {
                total: 2,
                embedded: 2,
                pending: 0,
                failed: 0,
                skipped: 0,
            }
        );

        // A response whose model differs from health is not stored; it backs off.
        mock.set_model("model-c", 2);
        mock.clear_calls();
        mock.set_image_vector(b"one-bytes", &[1.0, 0.0]);
        mock.set_image_vector(b"two-bytes", &[1.0, 0.0]);
        mock.state.lock().unwrap().image_response_model = Some("unexpected-model".into());
        assert_eq!(index_batch(state).await.unwrap(), 0);
        let failed = state
            .db
            .with(|conn| stored::failure(conn, "one", "model-c"))
            .unwrap()
            .unwrap();
        assert_eq!(failed.attempts, 1);
        assert!(
            failed
                .last_error
                .as_deref()
                .is_some_and(|text| text.contains("changed model"))
        );
        assert_eq!(
            state
                .db
                .with(|conn| stored::load(conn, "one", "model-c", 2))
                .unwrap(),
            None
        );

        // A response with the right model but a different dimension is treated
        // the same way and never enters the expected space.
        {
            let mut mock_state = mock.state.lock().unwrap();
            mock_state.image_response_model = None;
            mock_state.image_response_dimensions = Some(3);
        }
        mock.set_image_vector(b"one-bytes", &[1.0, 0.0, 0.0]);
        mock.set_image_vector(b"two-bytes", &[1.0, 0.0, 0.0]);
        assert_eq!(
            state
                .db
                .with(|conn| stored::retry_failed(conn, "model-c"))
                .unwrap(),
            2
        );
        assert_eq!(index_batch(state).await.unwrap(), 0);
        let failed = state
            .db
            .with(|conn| stored::failure(conn, "one", "model-c"))
            .unwrap()
            .unwrap();
        assert_eq!(failed.attempts, 2);
        assert!(
            failed
                .last_error
                .as_deref()
                .is_some_and(|text| text.contains("model or dimensions"))
        );
        assert_eq!(
            state
                .db
                .with(|conn| stored::load(conn, "one", "model-c", 2))
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn disabled_health_failure_and_lock_are_safe_noops() {
        let mock = MockSidecar::start("model-a", 2).await;

        // Disabled configuration does not touch the sidecar or database work.
        let disabled = test_state(None).await;
        write_blob(&disabled.state, "unused", "jpg", b"unused", None);
        assert_eq!(index_batch(&disabled.state).await.unwrap(), 0);
        assert!(mock.image_calls().is_empty());

        // Enabled but unhealthy returns an error without recording failures.
        let enabled = test_state(Some(mock.port)).await;
        write_blob(&enabled.state, "blob", "jpg", b"blob", None);
        enabled
            .state
            .db
            .with(|conn| stored::seed_single_blob_fixture(conn, "blob", "jpg", 4))
            .unwrap();
        mock.state.lock().unwrap().health_body = Some(r#"{"status":"loading"}"#.into());
        assert!(index_batch(&enabled.state).await.is_err());
        assert!(mock.image_calls().is_empty());
        assert_eq!(
            enabled
                .state
                .db
                .with(|conn| stored::failure(conn, "blob", "model-a"))
                .unwrap(),
            None
        );
        mock.state.lock().unwrap().health_body = None;

        // Holding the staging lock makes a concurrent pass skip without calling.
        let lock = enabled
            .state
            .try_staging_lock("embeddings.lock")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(index_batch(&enabled.state).await.unwrap(), 0);
        assert!(mock.image_calls().is_empty());
        drop(lock);
        assert_eq!(index_batch(&enabled.state).await.unwrap(), 1);
        assert_eq!(mock.image_calls().len(), 1);
    }
}
