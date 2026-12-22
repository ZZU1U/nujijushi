//! Rating detector sidecar HTTP API. Image bytes are sent as raw request bodies.

use std::num::NonZeroU16;
use std::time::Duration;

use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;

use crate::db::rating_suggestions::Scores;
use crate::error::{Error, Result};
use crate::model::Rating;

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const RESPONSE_ERROR: &str = "Rating detector returned an invalid response";

pub(super) struct Detector {
    client: Client,
    port: NonZeroU16,
}

#[derive(Debug, Clone)]
pub(super) struct Prediction {
    pub label: Rating,
    pub scores: Scores,
    pub model: String,
}

#[derive(Deserialize)]
struct ClassifyResponse {
    label: String,
    scores: Scores,
    model: String,
}

impl Detector {
    pub fn new(port: NonZeroU16) -> Result<Self> {
        Ok(Self {
            client: crate::http::loopback_client()?,
            port,
        })
    }

    fn endpoint(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/api/{path}", self.port)
    }

    pub async fn health(&self) -> Result<()> {
        #[derive(Deserialize)]
        struct Health {
            status: String,
        }

        let response = self
            .client
            .get(self.endpoint("health"))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map_err(connection_error)?;
        if response.status() == StatusCode::OK
            && serde_json::from_slice::<Health>(&read_response(response).await?)
                .is_ok_and(|health| health.status == "ok")
        {
            return Ok(());
        }
        Err(Error::other(
            "Rating detector is not ready. Check the service log and configured port.",
        ))
    }

    pub async fn classify(&self, bytes: Vec<u8>, deadline: Duration) -> Result<Option<Prediction>> {
        let response = self
            .client
            .post(self.endpoint("classify"))
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .timeout(deadline)
            .body(bytes)
            .send()
            .await
            .map_err(connection_error)?;
        match response.status() {
            StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
            | StatusCode::UNPROCESSABLE_ENTITY => Ok(None),
            StatusCode::OK => parse(&read_response(response).await?).map(Some),
            other => Err(Error::other(format!(
                "Rating detector returned {other}. Check the service log."
            ))),
        }
    }
}

async fn read_response(mut response: Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(connection_error)? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(Error::other(
                "Rating detector response exceeded the size limit",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn connection_error(err: reqwest::Error) -> Error {
    if err.is_timeout() {
        Error::Timeout("Rating detector did not respond. Check the service log.".into())
    } else {
        Error::other("Rating detector is unreachable. Start it and check the configured port.")
    }
}

fn parse(body: &[u8]) -> Result<Prediction> {
    let response: ClassifyResponse =
        serde_json::from_slice(body).map_err(|_| Error::other(RESPONSE_ERROR))?;
    let label = Rating::try_parse(&response.label).ok_or_else(|| Error::other(RESPONSE_ERROR))?;
    if !response.scores.valid() {
        return Err(Error::other(RESPONSE_ERROR));
    }
    let total = response.scores.sfw + response.scores.questionable + response.scores.explicit;
    if !total.is_finite() || (total - 1.0).abs() > 0.05 {
        return Err(Error::other(RESPONSE_ERROR));
    }
    if response.model.trim().is_empty()
        || response.model.len() > 255
        || response.model.chars().any(char::is_control)
    {
        return Err(Error::other(RESPONSE_ERROR));
    }
    Ok(Prediction {
        label,
        scores: response.scores,
        model: response.model,
    })
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Bytes,
        response::IntoResponse,
        routing::{get, post},
    };

    use super::*;

    #[tokio::test]
    async fn loopback_classification_handles_unreadable_invalid_unreachable_and_slow_responses() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
        let router = Router::new()
            .route(
                "/api/health",
                get(|| async { r#"{"status":"ok","model":"mock@v1"}"# }),
            )
            .route(
                "/api/classify",
                post(|body: Bytes| async move {
                    match body.as_ref() {
                        b"no image" => StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
                        b"too large" => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                        b"malformed" => {
                            r#"{"label":"bogus","scores":{"sfw":0.5,"questionable":0.5,"explicit":0},"model":"mock@v1"}"#
                                .into_response()
                        }
                        b"bad scores" => {
                            r#"{"label":"sfw","scores":{"sfw":0.9,"questionable":0.9,"explicit":0.9},"model":"mock@v1"}"#
                                .into_response()
                        }
                        b"slow" => {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            r#"{"label":"sfw","scores":{"sfw":1,"questionable":0,"explicit":0},"model":"mock@v1"}"#
                                .into_response()
                        }
                        _ => r#"{"label":"explicit","scores":{"sfw":0.05,"questionable":0.15,"explicit":0.8},"model":"mock@v1"}"#
                            .into_response(),
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let detector = Detector::new(port).unwrap();
        detector.health().await.unwrap();
        let classify =
            |body: &'static [u8]| detector.classify(body.to_vec(), Duration::from_secs(2));
        let prediction = classify(b"image").await.unwrap().unwrap();
        assert_eq!(prediction.label, Rating::Explicit);
        assert_eq!(prediction.model, "mock@v1");
        assert!((prediction.scores.explicit - 0.8).abs() < 1e-9);
        assert!(classify(b"no image").await.unwrap().is_none());
        assert!(classify(b"too large").await.unwrap().is_none());
        let error = classify(b"malformed").await.unwrap_err().to_string();
        assert!(error.contains("invalid response"), "{error}");
        assert!(classify(b"bad scores").await.is_err());
        assert!(matches!(
            detector
                .classify(b"slow".to_vec(), Duration::from_millis(25))
                .await,
            Err(Error::Timeout(_)),
        ));
        server.abort();
        let _ = server.await;
        let error = detector.health().await.unwrap_err().to_string();
        assert!(error.contains("unreachable"), "{error}");
        assert!(error.contains("Start it"), "{error}");
    }
}
