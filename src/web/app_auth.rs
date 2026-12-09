//! Telegram Mini App sign-in and the stateless credentials the mobile app uses.
//!
//! The app never relies on cookies: Telegram may open it in an iframe where
//! third-party cookies are partitioned or blocked. Instead the server validates
//! Telegram's `initData` once and seals a short-lived bearer token (and a media
//! ticket for `<img>` URLs, which cannot carry an Authorization header).

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hmac;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Telegram regenerates `initData` on launch; accept it for a day.
pub const INIT_DATA_MAX_AGE_SECS: i64 = 86_400;
/// Tolerate a little clock skew between Telegram and this host.
const CLOCK_SKEW_SECS: i64 = 60;
pub const SESSION_TTL_SECS: i64 = 12 * 60 * 60;
pub const MEDIA_TICKET_TTL_SECS: i64 = 12 * 60 * 60;
pub const THUMB_TICKET_TTL_SECS: i64 = 12 * 60 * 60;
/// One full-size catalogue file. The lifetime matches the app session, but the
/// serve-time eligibility check (delivery, state, NSFW rules) revokes a link
/// as soon as its post stops being browsable.
pub const BROWSE_MEDIA_TICKET_TTL_SECS: i64 = 12 * 60 * 60;

const SESSION_CONTEXT: &[u8] = b"nujijushi-app-session-v1";
const MEDIA_CONTEXT: &[u8] = b"nujijushi-app-media-v1";
const THUMB_CONTEXT: &[u8] = b"nujijushi-app-thumb-v1";
const BROWSE_MEDIA_CONTEXT: &[u8] = b"nujijushi-app-browse-media-v1";
const MAX_TOKEN_LEN: usize = 1024;

/// The parts of Telegram's user object the archive needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitUser {
    pub id: i64,
    pub username: Option<String>,
    pub first_name: Option<String>,
}

/// What the sealed session may do. Admin sessions can call the whole admin API
/// and receive a media ticket; guest sessions only reach `/api/v1/app/me`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRole {
    Admin,
    Guest,
}

impl AppRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Guest => "guest",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "admin" => Some(Self::Admin),
            "guest" => Some(Self::Guest),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppSession {
    pub user_id: i64,
    pub expires: i64,
    pub role: AppRole,
}

#[derive(Deserialize)]
struct TelegramUser {
    id: i64,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    first_name: Option<String>,
    #[serde(default)]
    is_bot: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct SessionPayload {
    v: u8,
    uid: i64,
    exp: i64,
    role: String,
}

#[derive(Serialize, Deserialize)]
struct MediaPayload {
    v: u8,
    exp: i64,
}

/// One catalogue file: the hash in the path is part of the signature, so a token
/// cannot be redirected to another blob, channel or viewer. Short keys keep
/// the URL inside Telegram's web-view limits.
#[derive(Serialize, Deserialize)]
struct BrowseMediaPayload {
    v: u8,
    exp: i64,
    #[serde(rename = "h")]
    hash: String,
    #[serde(rename = "c")]
    channel_id: i64,
    #[serde(rename = "n")]
    allow_nsfw: bool,
}

/// The verified scope of one catalogue media URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseMediaClaims {
    pub hash: String,
    pub channel_id: i64,
    pub allow_nsfw: bool,
}

/// Validate `Telegram.WebApp.initData` with the bot token.
///
/// The data-check-string contains every URL-decoded field except `hash`, sorted
/// by key. `signature` (when Telegram sends it) is an ordinary field for this
/// HMAC check; it is only special to the separate Ed25519 third-party scheme.
pub fn validate_init_data(raw: &str, bot_token: &str, now: i64) -> Result<InitUser> {
    let mut fields = BTreeMap::new();
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        if fields
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Err(Error::invalid("duplicate initData field"));
        }
    }

    let hash = fields
        .remove("hash")
        .ok_or_else(|| Error::invalid("missing initData hash"))?;
    let hash = decode_hex32(&hash).ok_or_else(|| Error::invalid("invalid initData hash"))?;

    let auth_date = fields
        .get("auth_date")
        .ok_or_else(|| Error::invalid("missing initData auth_date"))?
        .parse::<i64>()
        .map_err(|_| Error::invalid("invalid initData auth_date"))?;
    if auth_date > now + CLOCK_SKEW_SECS {
        return Err(Error::invalid("initData is from the future"));
    }
    if auth_date < now - INIT_DATA_MAX_AGE_SECS {
        return Err(Error::invalid("initData has expired"));
    }

    let data_check = fields
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n");
    let secret = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, b"WebAppData"),
        bot_token.as_bytes(),
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_ref());
    hmac::verify(&key, data_check.as_bytes(), &hash)
        .map_err(|_| Error::invalid("initData signature does not match"))?;

    let raw_user = fields
        .get("user")
        .ok_or_else(|| Error::invalid("missing initData user"))?;
    let user: TelegramUser =
        serde_json::from_str(raw_user).map_err(|_| Error::invalid("invalid initData user"))?;
    if user.id <= 0 || user.is_bot.unwrap_or(false) {
        return Err(Error::invalid("initData does not describe a human user"));
    }

    Ok(InitUser {
        id: user.id,
        username: user.username,
        first_name: user.first_name,
    })
}

pub fn mint_session(key: &[u8; 32], user_id: i64, role: AppRole, now: i64) -> Result<String> {
    let payload = SessionPayload {
        v: 1,
        uid: user_id,
        exp: now + SESSION_TTL_SECS,
        role: role.as_str().to_string(),
    };
    Ok(seal(key, SESSION_CONTEXT, &serde_json::to_vec(&payload)?))
}

pub fn verify_session(key: &[u8; 32], token: &str, now: i64) -> Option<AppSession> {
    let payload: SessionPayload =
        serde_json::from_slice(&open(key, SESSION_CONTEXT, token)?).ok()?;
    let role = AppRole::parse(&payload.role)?;
    (payload.v == 1 && payload.uid > 0 && payload.exp > now).then_some(AppSession {
        user_id: payload.uid,
        expires: payload.exp,
        role,
    })
}

pub fn mint_media_ticket(key: &[u8; 32], now: i64) -> Result<String> {
    let payload = MediaPayload {
        v: 1,
        exp: now + MEDIA_TICKET_TTL_SECS,
    };
    Ok(seal(key, MEDIA_CONTEXT, &serde_json::to_vec(&payload)?))
}

pub fn verify_media_ticket(key: &[u8; 32], token: &str, now: i64) -> bool {
    let Some(bytes) = open(key, MEDIA_CONTEXT, token) else {
        return false;
    };
    let Ok(payload) = serde_json::from_slice::<MediaPayload>(&bytes) else {
        return false;
    };
    payload.v == 1 && payload.exp > now
}

/// A thumbnail ticket for the in-app channel catalogue. Guests never receive
/// a media ticket: this grants `/thumb/{hash}` only, never full media.
pub fn mint_thumb_ticket(key: &[u8; 32], now: i64) -> Result<String> {
    let payload = MediaPayload {
        v: 1,
        exp: now + THUMB_TICKET_TTL_SECS,
    };
    Ok(seal(key, THUMB_CONTEXT, &serde_json::to_vec(&payload)?))
}

pub fn verify_thumb_ticket(key: &[u8; 32], token: &str, now: i64) -> bool {
    let Some(bytes) = open(key, THUMB_CONTEXT, token) else {
        return false;
    };
    let Ok(payload) = serde_json::from_slice::<MediaPayload>(&bytes) else {
        return false;
    };
    payload.v == 1 && payload.exp > now
}

pub fn mint_browse_media_ticket(
    key: &[u8; 32],
    hash: &str,
    channel_id: i64,
    allow_nsfw: bool,
    now: i64,
) -> Result<String> {
    let payload = BrowseMediaPayload {
        v: 1,
        exp: now + BROWSE_MEDIA_TICKET_TTL_SECS,
        hash: hash.to_string(),
        channel_id,
        allow_nsfw,
    };
    Ok(seal(
        key,
        BROWSE_MEDIA_CONTEXT,
        &serde_json::to_vec(&payload)?,
    ))
}

pub fn verify_browse_media_ticket(
    key: &[u8; 32],
    token: &str,
    now: i64,
) -> Option<BrowseMediaClaims> {
    let payload: BrowseMediaPayload =
        serde_json::from_slice(&open(key, BROWSE_MEDIA_CONTEXT, token)?).ok()?;
    let hash_ok = !payload.hash.is_empty()
        && payload.hash.len() <= 80
        && payload.hash.chars().all(|c| c.is_ascii_alphanumeric());
    (payload.v == 1 && payload.exp > now && payload.channel_id > 0 && hash_ok).then_some(
        BrowseMediaClaims {
            hash: payload.hash,
            channel_id: payload.channel_id,
            allow_nsfw: payload.allow_nsfw,
        },
    )
}

fn seal(key: &[u8; 32], context: &[u8], payload: &[u8]) -> String {
    let encoded = URL_SAFE_NO_PAD.encode(payload);
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, key),
        &signing_input(context, encoded.as_bytes()),
    );
    format!("{encoded}.{}", URL_SAFE_NO_PAD.encode(tag.as_ref()))
}

fn open(key: &[u8; 32], context: &[u8], token: &str) -> Option<Vec<u8>> {
    if token.len() > MAX_TOKEN_LEN {
        return None;
    }
    let (encoded, signature) = token.split_once('.')?;
    if encoded.is_empty() || signature.is_empty() {
        return None;
    }
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    hmac::verify(
        &hmac::Key::new(hmac::HMAC_SHA256, key),
        &signing_input(context, encoded.as_bytes()),
        &signature,
    )
    .ok()?;
    URL_SAFE_NO_PAD.decode(encoded).ok()
}

fn signing_input(context: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut input = Vec::with_capacity(context.len() + 1 + payload.len());
    input.extend_from_slice(context);
    input.push(0);
    input.extend_from_slice(payload);
    input
}

fn decode_hex32(value: &str) -> Option<[u8; 32]> {
    let bytes = value.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        out[index] = (high << 4) | low;
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOT_TOKEN: &str = "1:test-bot-token";
    const KEY: [u8; 32] = [7; 32];

    fn signed_init_data(user_id: i64, auth_date: i64) -> String {
        signed_init_data_with(user_id, auth_date, None)
    }

    fn signed_init_data_with(user_id: i64, auth_date: i64, signature: Option<&str>) -> String {
        let user = format!(
            r#"{{"id":{user_id},"first_name":"Test","username":"tester","language_code":"en"}}"#
        );
        let mut fields = BTreeMap::new();
        fields.insert("auth_date".to_string(), auth_date.to_string());
        fields.insert("query_id".to_string(), "AAHtest".to_string());
        fields.insert("user".to_string(), user);
        if let Some(signature) = signature {
            fields.insert("signature".to_string(), signature.to_string());
        }
        let data_check = fields
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("\n");
        let secret = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, b"WebAppData"),
            BOT_TOKEN.as_bytes(),
        );
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_ref());
        let tag = hmac::sign(&key, data_check.as_bytes());
        let mut encoded = url::form_urlencoded::Serializer::new(String::new());
        for (field, value) in &fields {
            encoded.append_pair(field, value);
        }
        encoded.append_pair(
            "hash",
            &tag.as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        );
        encoded.finish()
    }

    #[test]
    fn accepts_a_valid_init_data_and_its_signature_field() {
        let now = 1_700_000_000;
        let raw = signed_init_data(42, now - 5);
        let user = validate_init_data(&raw, BOT_TOKEN, now).unwrap();
        assert_eq!(user.id, 42);
        assert_eq!(user.username.as_deref(), Some("tester"));

        let raw = signed_init_data_with(42, now - 5, Some("abc"));
        assert_eq!(validate_init_data(&raw, BOT_TOKEN, now).unwrap().id, 42);
    }

    #[test]
    fn rejects_tampered_or_foreign_data() {
        let now = 1_700_000_000;
        let raw = signed_init_data(42, now - 5);
        let tampered = raw.replace("tester", "someone");
        assert!(validate_init_data(&tampered, BOT_TOKEN, now).is_err());
        assert!(validate_init_data(&raw, "2:other", now).is_err());
    }

    #[test]
    fn rejects_stale_future_and_incomplete_data() {
        let now = 1_700_000_000;
        assert!(
            validate_init_data(
                &signed_init_data(1, now - INIT_DATA_MAX_AGE_SECS - 1),
                BOT_TOKEN,
                now
            )
            .is_err()
        );
        assert!(
            validate_init_data(
                &signed_init_data(1, now + CLOCK_SKEW_SECS + 1),
                BOT_TOKEN,
                now
            )
            .is_err()
        );
        assert!(validate_init_data("auth_date=1&user=%7B%7D", BOT_TOKEN, now).is_err());
        assert!(validate_init_data("hash=zz", BOT_TOKEN, now).is_err());
    }

    #[test]
    fn sessions_are_sealed_and_expire() {
        let now = 1_700_000_000;
        let token = mint_session(&KEY, 42, AppRole::Admin, now).unwrap();
        let session = verify_session(&KEY, &token, now + 10).unwrap();
        assert_eq!(session.user_id, 42);
        assert_eq!(session.role, AppRole::Admin);
        let guest = mint_session(&KEY, 42, AppRole::Guest, now).unwrap();
        assert_eq!(
            verify_session(&KEY, &guest, now).unwrap().role,
            AppRole::Guest
        );
        assert!(verify_session(&KEY, &token, now + SESSION_TTL_SECS + 1).is_none());
        assert!(verify_session(&[8; 32], &token, now).is_none());
        assert!(verify_session(&KEY, &format!("{token}x"), now).is_none());
        assert!(verify_session(&KEY, "", now).is_none());
    }

    #[test]
    fn media_tickets_are_separate_from_sessions() {
        let now = 1_700_000_000;
        let ticket = mint_media_ticket(&KEY, now).unwrap();
        assert!(verify_media_ticket(&KEY, &ticket, now + 10));
        assert!(!verify_media_ticket(
            &KEY,
            &ticket,
            now + MEDIA_TICKET_TTL_SECS + 1
        ));
        assert!(!verify_media_ticket(&[8; 32], &ticket, now));
        let session = mint_session(&KEY, 42, AppRole::Admin, now).unwrap();
        assert!(!verify_media_ticket(&KEY, &session, now));
    }

    #[test]
    fn thumb_tickets_are_separate_from_media_tickets() {
        let now = 1_700_000_000;
        let ticket = mint_thumb_ticket(&KEY, now).unwrap();
        assert!(verify_thumb_ticket(&KEY, &ticket, now + 10));
        assert!(!verify_thumb_ticket(
            &KEY,
            &ticket,
            now + THUMB_TICKET_TTL_SECS + 1
        ));
        assert!(!verify_thumb_ticket(&[8; 32], &ticket, now));
        let media = mint_media_ticket(&KEY, now).unwrap();
        assert!(!verify_thumb_ticket(&KEY, &media, now));
        assert!(!verify_media_ticket(&KEY, &ticket, now));
    }

    #[test]
    fn browse_media_tickets_bind_one_hash_channel_and_nsfw_scope() {
        let now = 1_700_000_000;
        let hash = "a".repeat(64);
        let ticket = mint_browse_media_ticket(&KEY, &hash, 7, true, now).unwrap();
        assert_eq!(
            verify_browse_media_ticket(&KEY, &ticket, now + 10),
            Some(BrowseMediaClaims {
                hash: hash.clone(),
                channel_id: 7,
                allow_nsfw: true,
            })
        );
        assert!(
            verify_browse_media_ticket(&KEY, &ticket, now + BROWSE_MEDIA_TICKET_TTL_SECS + 1)
                .is_none()
        );
        assert!(verify_browse_media_ticket(&[8; 32], &ticket, now).is_none());
        assert!(verify_browse_media_ticket(&KEY, &format!("{ticket}x"), now).is_none());
        // A ticket for another context never verifies here.
        let session = mint_session(&KEY, 42, AppRole::Admin, now).unwrap();
        let thumb = mint_thumb_ticket(&KEY, now).unwrap();
        let media = mint_media_ticket(&KEY, now).unwrap();
        for other in [&session, &thumb, &media] {
            assert!(verify_browse_media_ticket(&KEY, other, now).is_none());
        }
        // The same minted token is not accepted by the older ticket kinds.
        assert!(!verify_media_ticket(&KEY, &ticket, now));
        assert!(!verify_thumb_ticket(&KEY, &ticket, now));
    }

    #[test]
    fn browse_media_ticket_rejects_a_bad_scope() {
        let now = 1_700_000_000;
        let valid = "a".repeat(64);
        for (hash, channel) in [("", 7), ("not/a/hash", 7), (valid.as_str(), 0)] {
            let token = mint_browse_media_ticket(&KEY, hash, channel, false, now).unwrap();
            assert!(
                verify_browse_media_ticket(&KEY, &token, now).is_none(),
                "hash {hash:?} channel {channel} should not verify"
            );
        }
    }

    #[test]
    fn hex_decoding_is_strict() {
        assert_eq!(decode_hex32(&"00".repeat(32)), Some([0; 32]));
        assert_eq!(decode_hex32(&"ff".repeat(32)), Some([255; 32]));
        assert!(decode_hex32(&"0".repeat(63)).is_none());
        assert!(decode_hex32(&"zz".repeat(32)).is_none());
    }
}
