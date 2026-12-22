//! Media planning: which files go into which Telegram message.

pub mod compress;
pub mod cover;
pub mod grouping;
pub mod merge;
pub mod video;
pub mod video_compress;

pub use grouping::{MessageGroup, MessageShape, plan_messages};
