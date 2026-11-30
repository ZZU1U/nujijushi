//! S3-compatible sink: AWS S3, Cloudflare R2, Backblaze B2, MinIO, …
//!
//! Objects go up as plain signed PUTs (AWS Signature Version 4), so the
//! export keeps the same `<root>/<source>/<artist>/<source_id>/NN.ext`
//! layout as the other file sinks and stays portable. The shared HTTP
//! client (and therefore the same proxy) is used as for WebDAV; redirects
//! are not followed because a SigV4 signature is bound to the host it was
//! computed for, so a redirected request would arrive unsigned.

use async_trait::async_trait;
use chrono::Utc;
use reqwest::{Client, StatusCode};
use ring::{digest, hmac};

use super::{MirrorPost, Sink};
use crate::config::S3SinkConfig;
use crate::error::{Error, Result};

/// SHA-256 of an empty body, used for GET and DELETE requests.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

pub struct S3Sink {
    client: Client,
    cfg: S3SinkConfig,
    root: String,
}

impl S3Sink {
    pub fn new(client: Client, cfg: S3SinkConfig, root: String) -> Self {
        Self { client, cfg, root }
    }

    /// The object key inside the bucket, prefixed by the shared `[storage] root`.
    fn key(&self, relative: &str) -> String {
        if self.root.is_empty() {
            relative.to_string()
        } else {
            format!("{}/{}", self.root, relative)
        }
    }

    fn external(&self, dir: &str) -> String {
        format!("s3://{}/{}", self.cfg.bucket, self.key(dir))
    }

    /// Where one object lives: the request URL, the `host` header SigV4 signs,
    /// and the percent-encoded canonical path. All three derive from the same
    /// strings so the signature always describes the request that is sent.
    fn target(&self, relative: &str) -> Target {
        let key = encode_path(&self.key(relative));
        let (host, path, scheme) = match &self.cfg.endpoint {
            Some(raw) => {
                // validated in `parse_storage`
                let parsed = url::Url::parse(raw).expect("validated endpoint");
                let base = parsed.path().trim_end_matches('/');
                let endpoint_host = host_of(&parsed);
                if self.cfg.path_style {
                    (
                        endpoint_host,
                        format!("{base}/{}/{key}", self.cfg.bucket),
                        parsed.scheme().to_string(),
                    )
                } else {
                    (
                        format!("{}.{}", self.cfg.bucket, endpoint_host),
                        format!("{base}/{key}"),
                        parsed.scheme().to_string(),
                    )
                }
            }
            None if self.cfg.path_style => (
                format!("s3.{}.amazonaws.com", self.cfg.region),
                format!("/{}/{key}", self.cfg.bucket),
                "https".to_string(),
            ),
            None => (
                format!("{}.s3.{}.amazonaws.com", self.cfg.bucket, self.cfg.region),
                format!("/{key}"),
                "https".to_string(),
            ),
        };
        Target {
            url: format!("{scheme}://{host}{path}"),
            host,
            path,
        }
    }

    async fn put_object(&self, relative: &str, body: Vec<u8>, content_type: &str) -> Result<()> {
        let payload_hash = sha256_hex(&body);
        let target = self.target(relative);
        let (date, auth) = self.authorization("PUT", &target, &payload_hash);
        let response = self
            .client
            .put(&target.url)
            .header("authorization", auth)
            .header("x-amz-content-sha256", &payload_hash)
            .header("x-amz-date", date)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .map_err(|err| Error::other(format!("PUT {}: {err}", target.url)))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(s3_error(status, &target.url, &body))
    }

    /// Download one object. The caller verifies the content hash.
    pub async fn get_object(&self, relative: &str) -> Result<Vec<u8>> {
        let target = self.target(relative);
        let (date, auth) = self.authorization("GET", &target, EMPTY_SHA256);
        let response = self
            .client
            .get(&target.url)
            .header("authorization", auth)
            .header("x-amz-content-sha256", EMPTY_SHA256)
            .header("x-amz-date", date)
            .send()
            .await
            .map_err(|err| Error::other(format!("GET {}: {err}", target.url)))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response
                .bytes()
                .await
                .map_err(|err| {
                    Error::other(format!("GET {}: cannot read the body: {err}", target.url))
                })?
                .to_vec());
        }
        let body = response.text().await.unwrap_or_default();
        Err(s3_error(status, &target.url, &body))
    }

    /// Remove one object. Used by the probe cleanup and by the remote
    /// role cleanup command.
    pub async fn delete_object(&self, relative: &str) -> Result<()> {
        let target = self.target(relative);
        let (date, auth) = self.authorization("DELETE", &target, EMPTY_SHA256);
        let response = self
            .client
            .delete(&target.url)
            .header("authorization", auth)
            .header("x-amz-content-sha256", EMPTY_SHA256)
            .header("x-amz-date", date)
            .send()
            .await
            .map_err(|err| Error::other(format!("DELETE {}: {err}", target.url)))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(s3_error(status, &target.url, &body))
    }

    fn authorization(&self, method: &str, target: &Target, payload_hash: &str) -> (String, String) {
        let date = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let signer = Signer {
            region: &self.cfg.region,
            service: "s3",
            access_key: &self.cfg.access_key,
            secret_key: &self.cfg.secret_key,
        };
        let auth = signer.sign(method, &target.host, &target.path, &date, payload_hash, &[]);
        (date, auth)
    }
}

struct Target {
    url: String,
    host: String,
    path: String,
}

/// The `host[:port]` an S3 request is addressed to.
fn host_of(parsed: &url::Url) -> String {
    let host = parsed.host_str().unwrap_or_default();
    match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// Percent-encode an object key the way SigV4 canonical paths are encoded:
/// every byte but the unreserved characters and the `/` separators.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &byte in path.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[byte as usize >> 4] as char);
        out.push(DIGITS[byte as usize & 0x0f] as char);
    }
    out
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = digest::digest(&digest::SHA256, data);
    hex(digest.as_ref())
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, data).as_ref().to_vec()
}

/// AWS Signature Version 4 credentials for one S3 endpoint.
struct Signer<'a> {
    region: &'a str,
    service: &'a str,
    access_key: &'a str,
    secret_key: &'a str,
}

impl Signer<'_> {
    /// The `Authorization` header for one request.
    ///
    /// `path` is the percent-encoded URL path, `amz_date` is the basic-format
    /// ISO 8601 timestamp (`20130524T000000Z`) and `payload_hash` is the hex
    /// SHA-256 of the request body. `host`, `x-amz-content-sha256` and
    /// `x-amz-date` are always signed; `extra_headers` adds further ones (the
    /// documented example signs a `range` header). Every other header travels
    /// unsigned, which S3 accepts.
    fn sign(
        &self,
        method: &str,
        host: &str,
        path: &str,
        amz_date: &str,
        payload_hash: &str,
        extra_headers: &[(&str, &str)],
    ) -> String {
        let mut headers: Vec<(String, &str)> = vec![
            ("host".to_string(), host),
            ("x-amz-content-sha256".to_string(), payload_hash),
            ("x-amz-date".to_string(), amz_date),
        ];
        for (name, value) in extra_headers {
            headers.push((name.to_ascii_lowercase(), value));
        }
        headers.sort_by(|a, b| a.0.cmp(&b.0));
        let canonical_headers = headers
            .iter()
            .map(|(name, value)| format!("{name}:{value}\n"))
            .collect::<String>();
        let signed_headers = headers
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(";");
        // the empty line in the middle is the (empty) canonical query string;
        // the headers block already ends with '\n', so the format adds the second
        let canonical_request =
            format!("{method}\n{path}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
        let hashed_request = sha256_hex(canonical_request.as_bytes());
        let date_stamp = &amz_date[..8];
        let scope = format!("{date_stamp}/{}/{}/aws4_request", self.region, self.service);
        let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{hashed_request}");
        let key = hmac_sha256(
            format!("AWS4{}", self.secret_key).as_bytes(),
            date_stamp.as_bytes(),
        );
        let key = hmac_sha256(&key, self.region.as_bytes());
        let key = hmac_sha256(&key, self.service.as_bytes());
        let key = hmac_sha256(&key, b"aws4_request");
        let signature = hex(&hmac_sha256(&key, string_to_sign.as_bytes()));
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, \
             SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key
        )
    }
}

/// One `<Tag>…</Tag>` value out of an S3 XML error body.
fn xml_tag(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = body.find(&open)? + open.len();
    let end = start + body[start..].find(&close)?;
    Some(body[start..end].to_string())
}

/// A readable error for one failed S3 response.
fn s3_error(status: StatusCode, url: &str, body: &str) -> Error {
    let code = xml_tag(body, "Code");
    let message = xml_tag(body, "Message");
    let hint = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            " (check the access key, secret key and bucket policy)"
        }
        StatusCode::NOT_FOUND => " (check the bucket name and endpoint)",
        StatusCode::MOVED_PERMANENTLY => {
            " (the endpoint answered with a redirect - check the region)"
        }
        _ => "",
    };
    let detail = match (code, message) {
        (Some(code), Some(message)) => format!(": {code} - {message}"),
        (Some(code), None) => format!(": {code}"),
        _ => String::new(),
    };
    Error::other(format!("S3 returned {status} for {url}{detail}{hint}"))
}

#[async_trait]
impl Sink for S3Sink {
    fn name(&self) -> &'static str {
        "s3"
    }

    fn describe(&self) -> String {
        let prefix = if self.root.is_empty() {
            String::new()
        } else {
            format!("{}/", self.root)
        };
        format!("upload to s3://{}/{}", self.cfg.bucket, prefix)
    }

    async fn put(&self, item: &MirrorPost) -> Result<String> {
        for file in &item.files {
            if file.missing {
                // the local copy was reclaimed; the bucket still has it
                tracing::debug!(key = %file.relative, "local blob missing, s3 copy kept");
                continue;
            }
            let bytes = tokio::fs::read(&file.path)
                .await
                .map_err(|err| Error::other(format!("reading {}: {err}", file.path.display())))?;
            let ext = file.relative.rsplit('.').next().unwrap_or("");
            let content_type = crate::blob::mime_for(ext).unwrap_or("application/octet-stream");
            self.put_object(&file.relative, bytes, content_type).await?;
        }
        self.put_object(
            &item.meta_name(),
            item.meta.clone().into_bytes(),
            "application/json",
        )
        .await?;
        Ok(self.external(&item.dir))
    }

    /// The bucket keeps a full copy, so a pruned local blob can be restored
    /// from it.
    fn restorable(&self) -> bool {
        true
    }

    async fn fetch(&self, relative: &str) -> Result<Vec<u8>> {
        self.get_object(relative).await
    }

    async fn delete(&self, relative: &str) -> Result<()> {
        self.delete_object(relative).await
    }

    async fn check(&self) -> Result<String> {
        let probe = ".nujijushi-write-test";
        self.put_object(probe, Vec::new(), "application/octet-stream")
            .await?;
        // A missing s3:DeleteObject only leaves one empty object behind; it
        // does not mean uploads would fail, so the probe cleanup is best effort.
        if let Err(err) = self.delete_object(probe).await {
            tracing::warn!("cannot remove the S3 write test: {err}");
        }
        Ok(format!("s3://{} is writable", self.cfg.bucket))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tests_support::*;
    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode};
    use axum::response::IntoResponse;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Recorded {
        requests: Vec<(String, String, Option<String>, usize)>,
        objects: HashMap<String, Vec<u8>>,
    }

    async fn handler(
        State(record): State<Arc<Mutex<Recorded>>>,
        method: Method,
        uri: axum::http::Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> axum::response::Response {
        let auth = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let key = uri.path().to_string();
        let mut record = record.lock().unwrap();
        record
            .requests
            .push((method.to_string(), key.clone(), auth, body.len()));
        match method.as_str() {
            "PUT" => {
                record.objects.insert(key, body.to_vec());
                StatusCode::OK.into_response()
            }
            "GET" => match record.objects.get(&key) {
                Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
                None => error_response(
                    StatusCode::NOT_FOUND,
                    "NoSuchKey",
                    "The specified key does not exist.",
                ),
            },
            "DELETE" => {
                record.objects.remove(&key);
                StatusCode::NO_CONTENT.into_response()
            }
            _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        }
    }

    fn error_response(status: StatusCode, code: &str, message: &str) -> axum::response::Response {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <Error><Code>{code}</Code><Message>{message}</Message></Error>"
        );
        (status, body).into_response()
    }

    async fn spawn() -> (String, Arc<Mutex<Recorded>>) {
        let record = Arc::new(Mutex::new(Recorded::default()));
        let app: Router = Router::new().fallback(handler).with_state(record.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), record)
    }

    fn sink(endpoint: Option<&str>, bucket: &str, path_style: bool) -> S3Sink {
        let cfg = crate::config::Config::load_from_home("/tmp/nujijushi-s3-test".into()).unwrap();
        let client = crate::http::client(&cfg).unwrap();
        S3Sink::new(
            client,
            S3SinkConfig {
                endpoint: endpoint.map(str::to_string),
                region: "us-east-1".into(),
                bucket: bucket.into(),
                access_key: "AKIAIOSFODNN7EXAMPLE".into(),
                secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
                path_style,
            },
            "nujijushi".into(),
        )
    }

    #[test]
    fn signs_the_aws_documented_get_object() {
        // https://docs.aws.amazon.com/AmazonS3/latest/API/sig-v4-header-based-auth.html
        let signer = Signer {
            region: "us-east-1",
            service: "s3",
            access_key: "AKIAIOSFODNN7EXAMPLE",
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        };
        let auth = signer.sign(
            "GET",
            "examplebucket.s3.amazonaws.com",
            "/test.txt",
            "20130524T000000Z",
            EMPTY_SHA256,
            &[("range", "bytes=0-9")],
        );
        assert!(
            auth.ends_with(
                "Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
            ),
            "got: {auth}"
        );
        assert!(
            auth.contains("SignedHeaders=host;range;x-amz-content-sha256;x-amz-date"),
            "got: {auth}"
        );
        assert!(
            auth.starts_with(
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request"
            ),
            "got: {auth}"
        );
    }

    #[test]
    fn builds_every_addressing_style() {
        // AWS virtual-hosted (the default without an endpoint)
        let aws = sink(None, "examplebucket", false);
        let target = aws.target("pixiv/nightjar/123456/00.png");
        assert_eq!(
            target.url,
            "https://examplebucket.s3.us-east-1.amazonaws.com/nujijushi/pixiv/nightjar/123456/00.png"
        );
        assert_eq!(target.host, "examplebucket.s3.us-east-1.amazonaws.com");
        assert_eq!(target.path, "/nujijushi/pixiv/nightjar/123456/00.png");

        // AWS path-style
        let aws = sink(None, "examplebucket", true);
        let target = aws.target("a b.png");
        assert_eq!(
            target.url,
            "https://s3.us-east-1.amazonaws.com/examplebucket/nujijushi/a%20b.png"
        );
        assert_eq!(target.host, "s3.us-east-1.amazonaws.com");
        assert_eq!(target.path, "/examplebucket/nujijushi/a%20b.png");

        // custom endpoint, path-style (the default there)
        let minio = sink(Some("http://127.0.0.1:9000"), "art", true);
        let target = minio.target("00.png");
        assert_eq!(target.url, "http://127.0.0.1:9000/art/nujijushi/00.png");
        assert_eq!(target.host, "127.0.0.1:9000");

        // custom endpoint, virtual-hosted
        let r2 = sink(Some("https://acct.r2.cloudflarestorage.com"), "art", false);
        let target = r2.target("00.png");
        assert_eq!(
            target.url,
            "https://art.acct.r2.cloudflarestorage.com/nujijushi/00.png"
        );
        assert_eq!(target.host, "art.acct.r2.cloudflarestorage.com");
    }

    #[tokio::test]
    async fn uploads_files_and_metadata() {
        let (endpoint, record) = spawn().await;
        let s3 = sink(Some(&endpoint), "art", true);
        let dir = tempfile::tempdir().unwrap();
        let item = sample_mirror(&dir);

        let external = s3.put(&item).await.unwrap();
        assert_eq!(
            external,
            format!("s3://art/nujijushi/pixiv/nightjar/123456")
        );

        let objects = record.lock().unwrap().objects.clone();
        let prefix = "/art/nujijushi/pixiv/nightjar/123456/";
        assert_eq!(
            objects.len(),
            4,
            "two media files + one archived original + post.json"
        );
        assert_eq!(objects[&format!("{prefix}00.png")], b"png-bytes".to_vec());
        assert_eq!(objects[&format!("{prefix}01.mp4")], b"mp4-bytes".to_vec());
        assert!(!objects[&format!("{prefix}post.json")].is_empty());

        // every request carried a SigV4 authorization for this bucket
        let requests = record.lock().unwrap().requests.clone();
        assert!(requests.len() >= 3);
        assert!(requests.iter().all(|(method, _, auth, _)| {
            method == "PUT"
                && auth
                    .as_deref()
                    .map(|value| {
                        value.starts_with("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/")
                    })
                    .unwrap_or(false)
        }));
    }

    #[tokio::test]
    async fn round_trips_objects() {
        let (endpoint, record) = spawn().await;
        let s3 = sink(Some(&endpoint), "art", true);
        s3.put_object("some/00.png", b"png-bytes".to_vec(), "image/png")
            .await
            .unwrap();

        let fetched = s3.get_object("some/00.png").await.unwrap();
        assert_eq!(fetched, b"png-bytes".to_vec());

        s3.delete_object("some/00.png").await.unwrap();
        assert!(record.lock().unwrap().objects.is_empty());
        assert!(s3.get_object("some/00.png").await.is_err());
    }

    #[tokio::test]
    async fn reports_bad_credentials() {
        let _record = Arc::new(Mutex::new(Recorded::default()));
        let app: Router = Router::new().fallback(move || async {
            error_response(StatusCode::FORBIDDEN, "AccessDenied", "Access Denied")
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let s3 = sink(Some(&format!("http://{addr}")), "art", true);
        let error = s3
            .put_object("00.png", b"x".to_vec(), "image/png")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("AccessDenied"), "got: {error}");
        assert!(error.contains("access key"), "got: {error}");
    }

    #[tokio::test]
    async fn check_writes_and_removes_a_probe() {
        let (endpoint, record) = spawn().await;
        let s3 = sink(Some(&endpoint), "art", true);
        let report = s3.check().await.unwrap();
        assert!(report.contains("writable"), "got: {report}");
        let objects = record.lock().unwrap().objects.clone();
        assert!(objects.is_empty(), "the probe was removed: {objects:?}");
    }

    #[test]
    fn canonical_paths_encode_reserved_characters() {
        assert_eq!(encode_path("a b/c+d"), "a%20b/c%2Bd");
        assert_eq!(encode_path("ünïcode"), "%C3%BCn%C3%AFcode");
        assert_eq!(encode_path("plain/00.png"), "plain/00.png");
    }
}
