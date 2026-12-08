//! Downscaled copies of photos, for networks whose servers don't make them (XMPP, where files
//! are often end-to-end encrypted anyway). The file is whatever someone sent, so decoding is
//! bounded before it starts: the file's size, the picture's sides and pixels, and the memory
//! the decoder may take. Only JPEG, PNG, GIF (first frame) and WebP are decoded; other photos
//! (HEIC from iPhones) are handed over whole when small, as before, for the platform to show.

use std::{
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder};

use crate::error::{Result, XeniaError};

/// The longest sides thumbnails are made with, so each photo is scaled a few times at most.
const SIZES: [u32; 4] = [160, 320, 640, 1280];
/// The largest file decoded for a thumbnail.
pub(crate) const MAX_SOURCE_BYTES: u64 = 40 * 1024 * 1024;
/// The longest side decoded.
const MAX_SIDE: u32 = 12_000;
/// The most pixels decoded (a 48 MP camera fits).
const MAX_PIXELS: u64 = 50_000_000;
/// The most memory one decode may take.
const MAX_ALLOC: u64 = 256 * 1024 * 1024;
/// A photo in a format not decoded here is handed over whole up to this size.
const MAX_PASSTHROUGH_BYTES: u64 = 20 * 1024 * 1024;
const JPEG_QUALITY: u8 = 82;

/// The longest side of a thumbnail: the smallest of `SIZES` that covers what was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Size(u32);

impl Size {
    pub(crate) fn bucket(width_px: u32, height_px: u32) -> Self {
        let wanted = width_px.max(height_px).max(1);
        Self(SIZES.iter().copied().find(|s| *s >= wanted).unwrap_or(SIZES[SIZES.len() - 1]))
    }
}

/// Where the thumbnail of a downloaded file is kept, beside it.
pub(crate) fn cached_path(source: &Path, size: Size) -> PathBuf {
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    source.with_file_name(format!("{name}.thumb{}", size.0))
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

fn failed(error: impl std::fmt::Display) -> XeniaError {
    XeniaError::generic(format!("couldn't make a thumbnail: {error}"))
}

/// Makes the thumbnail of the photo at `source` (blocking), saves it at `cached` and returns
/// it: JPEG, or PNG when the photo has transparency.
pub(crate) fn make(source: &Path, mime: Option<&str>, size: Size, cached: &Path) -> Result<Vec<u8>> {
    let length = std::fs::metadata(source)?.len();
    let reader = ImageReader::new(BufReader::new(File::open(source)?)).with_guessed_format()?;
    let decodable =
        matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Gif | ImageFormat::WebP));
    if !decodable {
        // Not decoded here: only an image the platform knows, and only when small.
        let is_image = mime.is_some_and(|m| m.starts_with("image/"));
        if !is_image || length > MAX_PASSTHROUGH_BYTES {
            return Err(XeniaError::TooLarge);
        }
        return Ok(std::fs::read(source)?);
    }
    if length > MAX_SOURCE_BYTES {
        return Err(XeniaError::TooLarge);
    }
    let mut reader = reader;
    reader.limits(limits());
    let mut decoder = reader.into_decoder().map_err(failed)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(XeniaError::TooLarge);
    }
    let orientation = decoder.orientation().map_err(failed)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(failed)?;
    picture.apply_orientation(orientation);
    let small =
        if picture.width().max(picture.height()) > size.0 { picture.thumbnail(size.0, size.0) } else { picture };
    let bytes = encode(&small)?;
    if let Err(error) = save(cached, &bytes) {
        tracing::debug!("Couldn't keep a thumbnail: {error}");
    }
    Ok(bytes)
}

fn encode(picture: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if picture.color().has_alpha() {
        picture.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Png).map_err(failed)?;
    } else {
        let rgb = picture.to_rgb8();
        JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&rgb).map_err(failed)?;
    }
    Ok(out)
}

/// Written whole or not at all, so a half-written thumbnail is never read back.
fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension("partial");
    let mut file = BufWriter::new(File::create(&partial)?);
    file.write_all(bytes)?;
    file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, picture: &DynamicImage, format: ImageFormat) -> PathBuf {
        let path = dir.join(name);
        picture.save_with_format(&path, format).expect("saves");
        path
    }

    #[test]
    fn sizes_come_in_a_few_buckets() {
        assert_eq!(Size::bucket(100, 40), Size(160));
        assert_eq!(Size::bucket(0, 0), Size(160));
        assert_eq!(Size::bucket(300, 321), Size(640));
        assert_eq!(Size::bucket(4000, 3000), Size(1280));
    }

    #[test]
    fn a_photo_is_scaled_down_keeping_its_shape_and_cached() {
        let dir = tempfile::tempdir().expect("dir");
        let photo = DynamicImage::new_rgb8(2000, 1000);
        let source = write(dir.path(), "photo", &photo, ImageFormat::Png);
        let cached = cached_path(&source, Size(320));
        let bytes = make(&source, Some("image/png"), Size(320), &cached).expect("thumbnail");
        let thumb = image::load_from_memory(&bytes).expect("decodes");
        assert_eq!((thumb.width(), thumb.height()), (320, 160));
        assert_eq!(std::fs::read(&cached).expect("cached"), bytes);
        assert_eq!(image::guess_format(&bytes).expect("format"), ImageFormat::Jpeg, "no alpha: JPEG");
    }

    #[test]
    fn transparency_stays_and_small_photos_keep_their_size() {
        let dir = tempfile::tempdir().expect("dir");
        let source = write(dir.path(), "sticker", &DynamicImage::new_rgba8(100, 50), ImageFormat::Png);
        let bytes = make(&source, None, Size(640), &cached_path(&source, Size(640))).expect("thumbnail");
        assert_eq!(image::guess_format(&bytes).expect("format"), ImageFormat::Png);
        let thumb = image::load_from_memory(&bytes).expect("decodes");
        assert_eq!((thumb.width(), thumb.height()), (100, 50));
    }

    #[test]
    fn a_decompression_bomb_is_refused_before_decoding() {
        // A valid PNG header claiming 100000 x 100000 pixels, with almost no data.
        let dir = tempfile::tempdir().expect("dir");
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&100_000u32.to_be_bytes());
        ihdr.extend_from_slice(&100_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(&ihdr);
        png.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        let source = dir.path().join("bomb");
        std::fs::write(&source, &png).expect("writes");
        let made = make(&source, Some("image/png"), Size(320), &cached_path(&source, Size(320)));
        assert!(made.is_err(), "{made:?}");
        assert!(!cached_path(&source, Size(320)).exists());
    }

    #[test]
    fn other_formats_pass_through_only_when_small_images() {
        let dir = tempfile::tempdir().expect("dir");
        let heic = dir.path().join("photo.heic");
        std::fs::write(&heic, b"\0\0\0\x18ftypheic not decoded here").expect("writes");
        let bytes = make(&heic, Some("image/heic"), Size(320), &cached_path(&heic, Size(320))).expect("whole");
        assert!(bytes.starts_with(b"\0\0\0\x18ftyp"));
        assert!(make(&heic, Some("application/octet-stream"), Size(320), &cached_path(&heic, Size(320))).is_err());
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
}
