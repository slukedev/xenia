//! What Settings asks of the core beyond the store's own state: blocked people, Matrix keywords,
//! storage, and the profile photo.

use std::sync::Arc;

use xenia_core::{AccountId, MatrixAccount, Messenger, Person, XeniaError};

use super::{AppStore, Reply};

/// The longest side a profile photo is sent at.
pub const PROFILE_PHOTO_SIDE: u32 = 512;
/// A picked image larger than this many pixels a side is refused before it's decoded.
const MAX_SOURCE_SIDE: u32 = 16_384;
/// The most a picked image may take decoded.
const MAX_SOURCE_ALLOC: u64 = 256 * 1024 * 1024;

fn matrix(messenger: &Arc<Messenger>, account: AccountId) -> Result<Arc<MatrixAccount>, XeniaError> {
    messenger.matrix(account).ok_or(XeniaError::Unsupported)
}

impl AppStore {
    // MARK: Blocked people

    /// The people `account` blocked, asked of the server.
    pub fn blocked_people(&self, account: AccountId) -> Reply<Vec<Person>> {
        self.call_for(account.clone(), move |m| async move { m.blocked_people(account).await })
    }

    pub fn unblock(&self, account: AccountId, user_id: String) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move { m.unblock(account, user_id).await })
    }

    // MARK: Keywords (Matrix)

    /// Words that notify like a mention, from the account's push rules, sorted.
    pub fn notification_keywords(&self, account: AccountId) -> Reply<Vec<String>> {
        self.call_for(account.clone(), move |m| async move { matrix(&m, account)?.notification_keywords().await })
    }

    pub fn add_notification_keyword(&self, account: AccountId, word: String) -> Reply<()> {
        self.call_for(
            account.clone(),
            move |m| async move { matrix(&m, account)?.add_notification_keyword(word).await },
        )
    }

    pub fn remove_notification_keyword(&self, account: AccountId, word: String) -> Reply<()> {
        self.call_for(
            account.clone(),
            move |m| async move { matrix(&m, account)?.remove_notification_keyword(word).await },
        )
    }

    // MARK: Storage

    /// The bytes downloaded photos and files take, every account together.
    pub fn storage_usage(&self) -> Reply<u64> {
        self.request(|m| async move { m.storage_usage().await.media_bytes })
    }

    /// Removes every account's downloaded photos and files; messages stay.
    pub fn clear_media_cache(&self) -> Reply<()> {
        self.call(|m| async move { m.clear_media_cache().await })
    }

    // MARK: Profile photo

    /// Crops `image` (any format the app decodes) to a centered square of at most 512 pixels,
    /// off the UI thread, and makes it the account's photo.
    pub fn set_profile_photo(&self, account: AccountId, image: Vec<u8>) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move {
            let jpeg = tokio::task::spawn_blocking(move || square_jpeg(&image, PROFILE_PHOTO_SIDE))
                .await
                .ok()
                .flatten()
                .ok_or_else(|| XeniaError::PhotoNotAccepted { message: "unreadable".to_owned() })?;
            m.set_avatar(account, jpeg, "image/jpeg".to_owned()).await
        })
    }

    pub fn remove_profile_photo(&self, account: AccountId) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move { m.remove_avatar(account).await })
    }
}

/// `bytes` as a JPEG, center-cropped to a square of at most `side` pixels; `None` for anything
/// that doesn't decode within bounds.
pub fn square_jpeg(bytes: &[u8], side: u32) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_SOURCE_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let edge = decoded.width().min(decoded.height());
    if edge == 0 {
        return None;
    }
    let target = side.min(edge).max(1);
    let square = decoded.resize_to_fill(target, target, image::imageops::FilterType::CatmullRom).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&square).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let picture = image::RgbaImage::from_pixel(width, height, image::Rgba([200, 40, 40, 255]));
        picture.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap_or_default();
        bytes
    }

    #[test]
    fn a_wide_photo_becomes_a_square_jpeg_no_larger_than_asked() {
        let jpeg = square_jpeg(&png(1200, 600), 512).unwrap_or_default();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "a JPEG");
        assert_eq!(image::load_from_memory(&jpeg).map(|i| (i.width(), i.height())).ok(), Some((512, 512)));
    }

    #[test]
    fn a_small_photo_is_not_scaled_up() {
        let jpeg = square_jpeg(&png(90, 300), 512).unwrap_or_default();
        assert_eq!(image::load_from_memory(&jpeg).map(|i| (i.width(), i.height())).ok(), Some((90, 90)));
    }

    #[test]
    fn junk_is_refused() {
        assert!(square_jpeg(b"not a picture", 512).is_none());
    }
}
