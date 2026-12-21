//! Incremental, local indexing of still artwork for duplicate review.
//!
//! Each still image gets a 64-bit perceptual hash (pHash) derived from the
//! low-frequency coefficients of its 32×32 DCT. The aspect ratio is stored
//! alongside it and checked before a candidate becomes a match suggestion.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::sync::LazyLock;

use image::{
    DynamicImage, ImageReader,
    codecs::{png::PngDecoder, webp::WebPDecoder},
    imageops::FilterType,
};

use crate::blob::BlobStore;
use crate::db::duplicates::{self, Fingerprint, PendingMedia};
use crate::error::Result;
use crate::state::AppState;

const BATCH_SIZE: i64 = 16;
const PHASH_SIDE: usize = 32;
const PHASH_GRID: usize = 8;

/// Orthonormal 1D DCT-II basis rows for the low frequencies pHash keeps.
static PHASH_BASIS: LazyLock<[[f64; PHASH_SIDE]; PHASH_GRID]> = LazyLock::new(|| {
    let scale0 = (1.0 / PHASH_SIDE as f64).sqrt();
    let scale = (2.0 / PHASH_SIDE as f64).sqrt();
    std::array::from_fn(|frequency| {
        let factor = if frequency == 0 { scale0 } else { scale };
        std::array::from_fn(|sample| {
            let angle = ((2 * sample + 1) as f64 * frequency as f64 * std::f64::consts::PI)
                / (2.0 * PHASH_SIDE as f64);
            factor * angle.cos()
        })
    })
});

pub async fn index_batch(state: &AppState) -> Result<()> {
    let Some(lock) = state.try_staging_lock("duplicates.lock").await? else {
        return Ok(());
    };
    let items = state
        .db
        .call(|conn| duplicates::pending(conn, BATCH_SIZE))
        .await?;
    if items.is_empty() {
        return Ok(());
    }
    let db = state.db.clone();
    let blobs = state.blobs.clone();
    // Keep decoding and the batch lock together, including if the worker is cancelled.
    tokio::task::spawn_blocking(move || {
        let _lock = lock;
        let mut cache = HashMap::new();
        let mut backed_off = HashSet::new();
        for item in &items {
            if item.fingerprinted {
                db.with(|conn| duplicates::finish(conn, item, item.fingerprint))?;
                continue;
            }
            if backed_off.contains(item.blob_hash.as_str()) {
                continue;
            }
            match cache
                .entry(item.blob_hash.as_str())
                .or_insert_with(|| read_fingerprint(&blobs, item))
            {
                Ok(fingerprint) => {
                    db.with(|conn| duplicates::finish(conn, item, *fingerprint))?;
                }
                Err(err) => {
                    if db.with(|conn| duplicates::record_failure(conn, item))? {
                        backed_off.insert(item.blob_hash.as_str());
                        tracing::debug!(
                            media = item.id,
                            "visual duplicate check will retry: {err}"
                        );
                    }
                }
            }
        }
        Ok(())
    })
    .await?
}

fn read_fingerprint(blobs: &BlobStore, item: &PendingMedia) -> Result<Option<Fingerprint>> {
    let original = blobs.path_for(&item.blob_hash, &item.ext);
    match item.ext.as_str() {
        "png" => {
            let decoder = PngDecoder::new(BufReader::new(File::open(&original)?))?;
            if decoder.is_apng()? {
                return Ok(None);
            }
        }
        "webp" => {
            let decoder = WebPDecoder::new(BufReader::new(File::open(&original)?))?;
            if decoder.has_animation() {
                return Ok(None);
            }
        }
        "jpg" | "jpeg" => {}
        _ => return Ok(None),
    }
    if let Ok(thumb) = image::open(blobs.thumb_path(&item.blob_hash)) {
        return Ok(Some(fingerprint(&thumb)));
    }
    let mut reader = ImageReader::open(&original)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Ok(Some(fingerprint(&reader.decode()?)))
}

fn fingerprint(image: &DynamicImage) -> Fingerprint {
    let aspect = f64::from(image.width()) / f64::from(image.height());
    let pixels = image
        .resize_exact(PHASH_SIDE as u32, PHASH_SIDE as u32, FilterType::Lanczos3)
        .to_luma8();
    let basis = &*PHASH_BASIS;
    // Transform rows to the eight low horizontal frequencies, then columns to
    // the eight low vertical ones. Only those 8×8 coefficients are needed.
    let mut rows = [[0.0_f64; PHASH_GRID]; PHASH_SIDE];
    for (y, row) in rows.iter_mut().enumerate() {
        for (u, coefficient) in row.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (x, sample) in basis[u].iter().enumerate() {
                sum += f64::from(pixels.get_pixel(x as u32, y as u32)[0]) * sample;
            }
            *coefficient = sum;
        }
    }
    let mut coefficients = [0.0_f64; PHASH_GRID * PHASH_GRID];
    for v in 0..PHASH_GRID {
        for (u, coefficient) in coefficients[v * PHASH_GRID..(v + 1) * PHASH_GRID]
            .iter_mut()
            .enumerate()
        {
            let mut sum = 0.0;
            for (y, row) in rows.iter().enumerate() {
                sum += row[u] * basis[v][y];
            }
            *coefficient = sum;
        }
    }
    let mut ordered = coefficients;
    ordered.sort_by(f64::total_cmp);
    let median =
        (ordered[PHASH_GRID * PHASH_GRID / 2 - 1] + ordered[PHASH_GRID * PHASH_GRID / 2]) / 2.0;
    let mut hash = 0u64;
    for coefficient in coefficients {
        hash <<= 1;
        hash |= u64::from(coefficient > median);
    }
    Fingerprint {
        hash: hash as i64,
        aspect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage, imageops};
    use std::io::Cursor;

    fn textured_artwork() -> RgbImage {
        RgbImage::from_fn(180, 144, |x, y| {
            let (x, y) = (f64::from(x), f64::from(y));
            let red = 125.0
                + 70.0 * (x / 13.0).sin()
                + 35.0 * (y / 11.0).cos()
                + 15.0 * ((x + y) / 7.0).sin();
            let green = 120.0
                + 60.0 * (x / 17.0 + 1.0).sin()
                + 40.0 * (y / 7.0).cos()
                + 20.0 * ((x - y) / 9.0).sin();
            let blue = 130.0
                + 50.0 * (x / 9.0 + 2.0).sin()
                + 45.0 * (y / 13.0).cos()
                + 25.0 * ((x + 2.0 * y) / 11.0).sin();
            Rgb([red as u8, green as u8, blue as u8])
        })
    }

    fn distance(first: Fingerprint, second: Fingerprint) -> u32 {
        ((first.hash ^ second.hash) as u64).count_ones()
    }

    fn encode(image: &RgbImage, format: ImageFormat) -> DynamicImage {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image.clone())
            .write_to(&mut bytes, format)
            .unwrap();
        image::load_from_memory(bytes.get_ref()).unwrap()
    }

    #[test]
    fn phash_matches_resized_and_recompressed_artwork() {
        let original = DynamicImage::ImageRgb8(textured_artwork());
        let resized = DynamicImage::ImageRgb8(imageops::resize(
            &textured_artwork(),
            270,
            216,
            FilterType::Triangle,
        ));
        let jpeg = encode(&textured_artwork(), ImageFormat::Jpeg);
        let flipped = DynamicImage::ImageRgb8(imageops::flip_horizontal(&textured_artwork()));
        let other = DynamicImage::ImageRgb8(RgbImage::from_fn(180, 144, |x, y| {
            let shade = if (x / 15 + y / 18) % 2 == 0 { 210 } else { 40 };
            Rgb([shade, shade, shade])
        }));
        let baseline = fingerprint(&original);
        for (name, candidate) in [("resized", resized), ("jpeg", jpeg)] {
            let candidate = fingerprint(&candidate);
            assert!(
                distance(baseline, candidate) <= duplicates::MAX_HAMMING_DISTANCE,
                "{name} copy must remain a near-duplicate candidate"
            );
        }
        for (name, candidate) in [("flipped", flipped), ("other", other)] {
            let candidate = fingerprint(&candidate);
            assert!(
                distance(baseline, candidate) > duplicates::MAX_HAMMING_DISTANCE,
                "{name} artwork must not look like a near-duplicate"
            );
        }
    }
}
