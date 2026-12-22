//! Deterministic cover ordering for outgoing galleries.
//!
//! The cover is the first media item of a post. These helpers only reorder
//! visible outgoing items; they never touch the database or the filesystem.
//! Still images come before videos, landscape/square before portrait, larger
//! pixel area before smaller, and equal candidates keep their original order.

use crate::model::MediaItem;

/// The facts cover selection needs for one visible outgoing item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverMedia {
    pub is_video: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl CoverMedia {
    pub fn still(width: u32, height: u32) -> Self {
        Self {
            is_video: false,
            width: Some(width),
            height: Some(height),
        }
    }

    pub fn video(width: u32, height: u32) -> Self {
        Self {
            is_video: true,
            width: Some(width),
            height: Some(height),
        }
    }

    /// 0 landscape, 1 square, 2 unknown, 3 portrait.
    fn orientation_rank(&self) -> u8 {
        match (self.width, self.height) {
            (Some(width), Some(height)) if width > height => 0,
            (Some(width), Some(height)) if width == height => 1,
            (Some(_), Some(_)) => 3,
            _ => 2,
        }
    }

    fn area(&self) -> u64 {
        match (self.width, self.height) {
            (Some(width), Some(height)) => u64::from(width) * u64::from(height),
            _ => 0,
        }
    }
}

impl From<&MediaItem> for CoverMedia {
    fn from(item: &MediaItem) -> Self {
        Self {
            is_video: item.is_video,
            width: item.width,
            height: item.height,
        }
    }
}

/// Return indices into `media` in cover order, best cover candidate first.
pub fn order(media: &[CoverMedia]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..media.len()).collect();
    indices.sort_by_key(|&index| {
        let item = &media[index];
        (
            item.is_video,
            item.orientation_rank(),
            std::cmp::Reverse(item.area()),
            index,
        )
    });
    indices
}

/// Cover order for a post's visible outgoing media list.
pub fn order_media(media: &[MediaItem]) -> Vec<usize> {
    let items: Vec<CoverMedia> = media.iter().map(CoverMedia::from).collect();
    order(&items)
}

/// The visible outgoing media reordered for publishing, cover first.
pub fn sort_media(media: &[MediaItem]) -> Vec<MediaItem> {
    order_media(media)
        .into_iter()
        .map(|index| media[index].clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn still(width: u32, height: u32) -> CoverMedia {
        CoverMedia::still(width, height)
    }

    fn video(width: u32, height: u32) -> CoverMedia {
        CoverMedia::video(width, height)
    }

    fn media_item(ordinal: i64, is_video: bool, width: u32, height: u32) -> MediaItem {
        MediaItem {
            id: ordinal + 100,
            post_id: 7,
            ordinal,
            blob_hash: format!("hash-{ordinal}"),
            ext: if is_video { "mp4".into() } else { "png".into() },
            mime: None,
            width: Some(width),
            height: Some(height),
            bytes: 100,
            is_video,
            poster_hash: None,
            sensitive: false,
            meta_json: None,
        }
    }

    #[test]
    fn empty_gallery_has_no_cover() {
        assert!(order(&[]).is_empty());
        assert!(order_media(&[]).is_empty());
        assert!(sort_media(&[]).is_empty());
    }

    #[test]
    fn landscape_and_square_beat_portrait() {
        let media = vec![still(800, 1200), still(1200, 800), still(1000, 1000)];
        assert_eq!(order(&media), vec![1, 2, 0]);
    }

    #[test]
    fn larger_dimensions_win_within_orientation() {
        let media = vec![
            still(800, 600),
            still(1600, 1200),
            still(1200, 900),
            still(600, 800),
            still(1200, 1600),
        ];
        assert_eq!(order(&media), vec![1, 2, 0, 4, 3]);
    }

    #[test]
    fn original_order_breaks_ties() {
        let media = vec![still(1000, 800), still(1000, 800), still(1000, 800)];
        assert_eq!(order(&media), vec![0, 1, 2]);
    }

    #[test]
    fn stills_always_beat_videos() {
        let media = vec![
            video(4000, 3000),
            still(300, 200),
            video(1920, 1080),
            still(800, 600),
        ];
        assert_eq!(order(&media), vec![3, 1, 0, 2]);
    }

    #[test]
    fn single_video_is_its_own_cover() {
        assert_eq!(order(&[video(1920, 1080)]), vec![0]);
    }

    #[test]
    fn videos_follow_the_same_preference_among_themselves() {
        let media = vec![
            video(720, 1280),
            video(1920, 1080),
            video(1080, 1080),
            video(1280, 720),
        ];
        assert_eq!(order(&media), vec![1, 3, 2, 0]);
    }

    #[test]
    fn unknown_dimensions_are_deterministic_and_before_portrait() {
        let unknown = CoverMedia {
            is_video: false,
            width: None,
            height: None,
        };
        let media = vec![unknown, still(600, 1000), still(1000, 600)];
        assert_eq!(order(&media), vec![2, 0, 1]);
        assert_eq!(order(&media), order(&media));
    }

    #[test]
    fn every_visible_index_appears_exactly_once() {
        let media = vec![
            still(100, 100),
            video(100, 100),
            still(50, 80),
            video(500, 300),
            still(300, 200),
        ];
        let before = order(&media);
        assert_eq!(before, order(&media));
        let mut sorted = before.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..media.len()).collect::<Vec<_>>());
    }

    #[test]
    fn media_items_are_reordered_without_mutating_the_input() {
        let media = vec![
            media_item(0, true, 1920, 1080),
            media_item(1, false, 600, 800),
            media_item(2, false, 1200, 800),
            media_item(3, false, 1200, 800),
        ];
        assert_eq!(order_media(&media), vec![2, 3, 1, 0]);
        let sorted = sort_media(&media);
        let ordinals: Vec<i64> = sorted.iter().map(|item| item.ordinal).collect();
        assert_eq!(ordinals, vec![2, 3, 1, 0]);
        let original: Vec<i64> = media.iter().map(|item| item.ordinal).collect();
        assert_eq!(original, vec![0, 1, 2, 3]);
    }
}
