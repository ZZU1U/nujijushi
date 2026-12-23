//! nujijushi: a local artwork archive with a scheduled Telegram channel publisher.

pub mod approval;
pub mod approval_model;
pub mod blob;
pub mod bot;
pub mod cli;
pub mod config;
pub mod db;
pub mod duplicates;
pub mod embeddings;
pub mod error;
pub mod http;
pub mod jobs;
pub mod media;
pub mod metrics;
pub mod model;
pub mod nsfw;
pub mod queue;
pub mod render;
pub mod source;
pub mod state;
pub mod storage;
pub mod text;
pub mod tg;
pub mod web;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
