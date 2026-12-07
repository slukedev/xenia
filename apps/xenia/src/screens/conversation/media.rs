//! Photos, videos, stickers, voice messages and files in the timeline, and the viewer. Bytes come
//! from the core on the engine thread and are decoded on a worker thread, within bounds, into
//! pixels kept in memory; nothing decrypted is written by this module.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use xenia_core::{AccountId, MediaInfo, MessageContent, XeniaError};

use super::prep::MessageItem;
use crate::engine::{ActionError, AppStore};
use crate::theme::{RadiusRole, Role, TextRole, Typeset, color, corner, platform, tone};
use crate::ui::{
    Backdrop, ButtonVariant, Icon, IconSize, button, icon, icon_button, icon_points, lifted, show_toast, spinner,
};

const MAX_SIDE: u32 = 12_000;
const MAX_PIXELS: u64 = 50_000_000;
const MAX_ALLOC: u64 = 256 * 1024 * 1024;
const CACHE_ENTRIES: usize = 160;

/// Decoded pixels: width, height, straight RGBA.
pub type Pixels = (u32, u32, Vec<u8>);

/// Decodes `bytes` and scales it to fit `max_px` on its longer side. Runs on a worker thread.
pub fn decode(bytes: &[u8], max_px: u32) -> Option<Pixels> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let (w, h) = reader.into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > MAX_PIXELS || w == 0 || h == 0 {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let fitted = if w.max(h) > max_px { decoded.thumbnail(max_px, max_px) } else { decoded };
    let rgba = fitted.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((w, h, rgba.into_raw()))
}

/// What a photo's place shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Picture {
    Loading,
    Ready(ImageSrc),
    /// Sent by someone who isn't a contact: shown once tapped.
    Held,
    Failed,
}

thread_local! {
    static CACHE: RefCell<(HashMap<String, ImageSrc>, VecDeque<String>)> = RefCell::new(Default::default());
}

fn cached(key: &str) -> Option<ImageSrc> {
    CACHE.with(|c| c.borrow().0.get(key).cloned())
}

fn remember(key: String, src: ImageSrc) {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let (map, order) = &mut *c;
        if map.insert(key.clone(), src).is_none() {
            order.push_back(key);
        }
        while order.len() > CACHE_ENTRIES {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
            }
        }
    });
}

/// Pixels made up for the preview and tests' `fixture:` sources: a soft gradient in two theme
/// colors, so no file or network is touched.
fn fixture_pixels(w: u32, h: u32) -> Pixels {
    let a = color(Role::Primary).light;
    let b = color(Role::Success).light;
    let (ra, ga, ba) = rgb(a);
    let (rb, gb, bb) = rgb(b);
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let t = (x + y) as f32 / (w + h) as f32;
            let mix = |p: f32, q: f32| ((p + (q - p) * t) * 255.0) as u8;
            out.extend_from_slice(&[mix(ra, rb), mix(ga, gb), mix(ba, bb), 255]);
        }
    }
    (w, h, out)
}

fn rgb(c: Hsla) -> (f32, f32, f32) {
    let c = c.to_rgb();
    (c.r, c.g, c.b)
}

/// Loads `source` scaled to `w_px` by `h_px` into `into`. `force` shows a photo from a stranger.
pub fn load_picture(account: AccountId, source: String, w_px: u32, h_px: u32, force: bool, into: Signal<Picture>) {
    let key = format!("{source}@{w_px}");
    if let Some(src) = cached(&key) {
        into.set(Picture::Ready(src));
        return;
    }
    into.set(Picture::Loading);
    if source.starts_with("fixture:") {
        let (w, h, px) = fixture_pixels(w_px.min(480), h_px.min(480));
        let src = ImageSrc::rgba(w, h, px);
        remember(key, src.clone());
        into.set(Picture::Ready(src));
        return;
    }
    let store = crate::engine::app_store();
    let reply = store
        .call_for(account.clone(), move |m| async move { m.load_thumbnail(account, source, w_px, h_px, force).await });
    spawn(async move {
        let bytes = match reply.await {
            Ok(bytes) => bytes,
            Err(ActionError::Core(XeniaError::FromStranger)) => {
                into.set(Picture::Held);
                return;
            }
            Err(_) => {
                into.set(Picture::Failed);
                return;
            }
        };
        let max = w_px.max(h_px);
        match blocking(move || decode(&bytes, max)).await {
            Ok(Some((w, h, px))) => {
                let src = ImageSrc::rgba(w, h, px);
                remember(key, src.clone());
                into.set(Picture::Ready(src));
            }
            _ => into.set(Picture::Failed),
        }
    });
}

/// An avatar's picture, loaded once per address and size.
pub fn avatar_picture(account: AccountId, url: Option<String>, points: f32) -> Signal<Option<ImageSrc>> {
    let shown = signal(None);
    let Some(url) = url else { return shown };
    let size_px = (points * 3.0) as u32;
    let key = format!("avatar:{url}@{size_px}");
    if let Some(src) = cached(&key) {
        shown.set(Some(src));
        return shown;
    }
    let store = crate::engine::app_store();
    let reply = store.call_for(account.clone(), move |m| async move { m.load_avatar(account, url, size_px).await });
    spawn(async move {
        let Ok(bytes) = reply.await else { return };
        if let Ok(Some((w, h, px))) = blocking(move || decode(&bytes, size_px)).await {
            let src = ImageSrc::rgba(w, h, px);
            remember(key, src.clone());
            shown.set(Some(src));
        }
    });
    shown
}

/// The size a photo shows at in the timeline, keeping its shape within sensible bounds.
pub fn fitted_size(width: u32, height: u32) -> (f32, f32) {
    let max_w = if untracked(platform).is_mobile() { 240.0 } else { 300.0 };
    let ratio = if width == 0 || height == 0 { 4.0 / 3.0 } else { width as f32 / height as f32 };
    let ratio = ratio.clamp(0.5, 2.4);
    let w = max_w;
    let h = (w / ratio).min(max_w * 1.3);
    (w, h)
}

/// What the viewer shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewing {
    pub account: AccountId,
    pub source: String,
    pub filename: String,
    pub video: bool,
}

/// A photo, video, GIF or sticker inside a bare bubble.
pub fn visual(account: AccountId, media: &MediaInfo, badge: Option<String>, on_open: Rc<dyn Fn()>) -> AnyElement {
    let (w, h) = fitted_size(media.width, media.height);
    let picture = signal(Picture::Loading);
    let source = media.thumbnail.clone().unwrap_or_else(|| media.source.clone());
    let scale = 2.0;
    let (w_px, h_px) = ((w * scale) as u32, (h * scale) as u32);
    load_picture(account.clone(), source.clone(), w_px, h_px, false, picture);
    let video = badge.is_some();
    let force_source = source.clone();
    view()
        .w(px(w))
        .h(px(h))
        .rounded(corner(RadiusRole::Bubble))
        .overflow_hidden()
        .bg(tone(Role::Skeleton))
        .items_center()
        .justify_center()
        .on_press(move || match picture.get() {
            Picture::Held => load_picture(account.clone(), force_source.clone(), w_px, h_px, true, picture),
            Picture::Ready(_) => on_open(),
            _ => {}
        })
        .child(dynamic(move || match picture.get() {
            Picture::Ready(src) => {
                image(src).absolute().inset_0().size_full().object_fit(nsh_core::ResizeMode::Cover).into_element()
            }
            Picture::Loading => spinner(IconSize::Bar).into_element(),
            Picture::Held => view()
                .items_center()
                .gap_2()
                .p_3()
                .text_color(tone(Role::MutedForeground))
                .child(icon(Icon::Photo, IconSize::Bar))
                .child(text("Tap to load this photo.").typeset(TextRole::Footnote).text_center())
                .into_element(),
            Picture::Failed => {
                icon(Icon::WarningCircle, IconSize::Bar).text_color(tone(Role::MutedForeground)).into_element()
            }
        }))
        .child(badge.map(|label| {
            view()
                .absolute()
                .bottom(px(8.0))
                .left(px(8.0))
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(2.0))
                .rounded_full()
                .bg(tone(Role::Scrim))
                .text_color(tone(Role::PrimaryForeground))
                .child(video.then(|| icon_points(Icon::Video, 12.0, true)))
                .child(text(label).typeset(TextRole::Caption))
        }))
        .into_element()
}

pub fn byte_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} bytes") } else { format!("{value:.1} {}", UNITS[unit]) }
}

pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// A file or audio card: an icon, the name and size, and what pressing it does.
pub fn file_card(glyph: Icon, title: String, detail: String, mine: bool, on_open: impl Fn() + 'static) -> AnyElement {
    let ink = move || if mine { color(Role::PrimaryForeground) } else { color(Role::BubbleInForeground) };
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .min_w(px(200.0))
        .on_press(on_open)
        .role(AccessibilityRole::Button)
        .child(
            view()
                .w(px(40.0))
                .h(px(40.0))
                .rounded(corner(RadiusRole::Control))
                .items_center()
                .justify_center()
                .bg(tone(Role::Layer))
                .text_color(tone(Role::Primary))
                .child(icon(glyph, IconSize::Bar)),
        )
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(
                    text(title)
                        .typeset_weight(TextRole::Callout, FontWeight::SEMIBOLD)
                        .number_of_lines(2)
                        .text_color(ink),
                )
                .child(text(detail).typeset(TextRole::Footnote).text_color(ink).opacity(0.8)),
        )
        .into_element()
}

/// Saves the file behind a message and opens it with the system.
pub fn open_file(store: AppStore, account: AccountId, source: String, filename: String) {
    if source.starts_with("fixture:") {
        return;
    }
    let reply = store.call_for(account.clone(), move |m| async move { m.save_media(account, source, filename).await });
    spawn(async move {
        match reply.await {
            Ok(path) => {
                let _ = open_path(path).await;
            }
            Err(_) => show_toast("Xenia couldn\u{2019}t open this file.", Some(Icon::WarningCircle), None),
        }
    });
}

/// The message's media, if it has any, for its bubble.
pub fn content(
    item: &MessageItem,
    account: &AccountId,
    viewing: Signal<Option<Viewing>>,
) -> Option<(AnyElement, bool)> {
    let mine = item.message.is_own;
    let open = |media: &MediaInfo, video: bool| -> Rc<dyn Fn()> {
        let v =
            Viewing { account: account.clone(), source: media.source.clone(), filename: media.filename.clone(), video };
        Rc::new(move || viewing.set(Some(v.clone())))
    };
    let store = crate::engine::app_store();
    Some(match &item.message.content {
        MessageContent::Image { media, .. } => (visual(account.clone(), media, None, open(media, false)), true),
        MessageContent::Sticker { media, .. } => (visual(account.clone(), media, None, open(media, false)), true),
        MessageContent::Video { media, duration_ms, is_gif, .. } => {
            let label = match duration_ms {
                Some(ms) if !*is_gif => duration(*ms),
                _ if *is_gif => "GIF".to_owned(),
                _ => "Video".to_owned(),
            };
            (visual(account.clone(), media, Some(label), open(media, true)), true)
        }
        MessageContent::Audio { source, filename, duration_ms, is_voice, .. } => {
            let title = if *is_voice { "Voice Message".to_owned() } else { filename.clone() };
            let detail = duration_ms.map(duration).unwrap_or_default();
            let v =
                Viewing { account: account.clone(), source: source.clone(), filename: filename.clone(), video: true };
            (file_card(Icon::Mic, title, detail, mine, move || viewing.set(Some(v.clone()))), false)
        }
        MessageContent::File { source, filename, size, .. } => {
            let detail = size.map(byte_size).unwrap_or_default();
            let (account, source, name) = (account.clone(), source.clone(), filename.clone());
            (
                file_card(Icon::File, filename.clone(), detail, mine, move || {
                    open_file(store, account.clone(), source.clone(), name.clone())
                }),
                false,
            )
        }
        _ => return None,
    })
}

/// The media viewer: the photo as large as the window allows, or the video or audio with the
/// system's controls; Save and Close in a bar over it.
pub fn viewer(viewing: Signal<Option<Viewing>>) -> impl IntoElement {
    when(
        move || viewing.with(Option::is_some),
        move || {
            let Some(item) = untracked(|| viewing.get()) else { return view().into_element() };
            let picture = signal(Picture::Loading);
            let path = signal(None::<String>);
            let store = crate::engine::app_store();
            if item.video {
                if !item.source.starts_with("fixture:") {
                    let (account, source, name) = (item.account.clone(), item.source.clone(), item.filename.clone());
                    let reply = store
                        .call_for(account.clone(), move |m| async move { m.save_media(account, source, name).await });
                    spawn(async move {
                        match reply.await {
                            Ok(p) => path.set(Some(p)),
                            Err(_) => picture.set(Picture::Failed),
                        }
                    });
                }
            } else {
                load_full(item.account.clone(), item.source.clone(), picture);
            }
            let save = item.clone();
            let close = move || viewing.set(None);
            let bar = view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .child(icon_button(Icon::Close, "Close").variant(ButtonVariant::Glass).on_press(close))
                .child(
                    text(item.filename.clone())
                        .typeset(TextRole::Headline)
                        .number_of_lines(1)
                        .flex_1()
                        .text_center()
                        .text_color(tone(Role::Background)),
                )
                .child(button().label("Save").icon(Icon::Download).variant(ButtonVariant::Glass).on_press(move || {
                    open_file(store, save.account.clone(), save.source.clone(), save.filename.clone())
                }));
            let stage = view().flex_1().items_center().justify_center().p_4().child(dynamic(move || {
                if let Some(p) = path.get() {
                    return video(format!("file://{p}")).controls(true).w_full().h_full().into_element();
                }
                match picture.get() {
                    Picture::Ready(src) => {
                        image(src).w_full().h_full().object_fit(nsh_core::ResizeMode::Contain).into_element()
                    }
                    Picture::Failed => text("Xenia couldn\u{2019}t load this.")
                        .typeset(TextRole::Body)
                        .text_color(tone(Role::Background))
                        .into_element(),
                    _ => spinner(IconSize::Hero).into_element(),
                }
            }));
            lifted("Media", Backdrop::Dark, view().flex_1().child(bar).child(stage), close).into_element()
        },
    )
}

fn load_full(account: AccountId, source: String, into: Signal<Picture>) {
    if source.starts_with("fixture:") {
        let (w, h, px) = fixture_pixels(1200, 800);
        into.set(Picture::Ready(ImageSrc::rgba(w, h, px)));
        return;
    }
    let store = crate::engine::app_store();
    let reply = store.call_for(account.clone(), move |m| async move { m.load_media(account, source).await });
    spawn(async move {
        let Ok(bytes) = reply.await else {
            into.set(Picture::Failed);
            return;
        };
        match blocking(move || decode(&bytes, 2560)).await {
            Ok(Some((w, h, px))) => into.set(Picture::Ready(ImageSrc::rgba(w, h, px))),
            _ => into.set(Picture::Failed),
        }
    });
}
