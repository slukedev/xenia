//! Photos, videos, stickers, voice messages and files in the timeline, and the viewer. Bytes come
//! from the core on the engine thread and are decoded on a worker thread, two at a time across
//! the app and within bounds, into pixels kept in memory up to a byte budget. A photo's BlurHash
//! shows until it arrives. Nothing decrypted is written by this module; received files open only
//! when they are inert (`files`).

use std::cell::RefCell;
use std::rc::Rc;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use xenia_core::{AccountId, MediaInfo, MessageContent, XeniaError};

use super::files::{display_name, open_received, save_received};
use super::prep::{MessageItem, Prepared, RowKind};
use crate::engine::{ActionError, ByteLru, DecodeSlot, Shared};
use crate::theme::{
    Ease, MotionDuration, RadiusRole, Role, TextRole, Typeset, cased, color, corner, enter_motion, motion_tokens,
    platform, tone,
};
use crate::ui::{Backdrop, ButtonVariant, Icon, IconSize, button, icon, icon_button, icon_points, lifted, spinner};

const MAX_SIDE: u32 = 12_000;
/// Thumbnails decode only up to this many pixels: a timeline photo never needs more.
const THUMB_PIXELS: u64 = 16_000_000;
/// The viewer's photo may be larger, still within reason.
const FULL_PIXELS: u64 = 50_000_000;
const MAX_ALLOC: u64 = 256 * 1024 * 1024;
const DESKTOP_BUDGET: usize = 48 * 1024 * 1024;
const MOBILE_BUDGET: usize = 24 * 1024 * 1024;

/// Decoded pixels: width, height, straight RGBA.
pub type Pixels = (u32, u32, Vec<u8>);

/// Decodes `bytes` and scales it to fit `max_px` on its longer side, refusing an image of more
/// than `max_pixels`. Runs on a worker thread, waiting for a place among the decodes running.
pub fn decode(bytes: &[u8], max_px: u32, max_pixels: u64) -> Option<Pixels> {
    let _slot = DecodeSlot::wait();
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let (w, h) = reader.into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > max_pixels || w == 0 || h == 0 {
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
    static CACHE: RefCell<Option<ByteLru<String, ImageSrc>>> = const { RefCell::new(None) };
}

fn with_cache<R>(f: impl FnOnce(&mut ByteLru<String, ImageSrc>) -> R) -> R {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let cache = c.get_or_insert_with(|| {
            ByteLru::new(if untracked(platform).is_mobile() { MOBILE_BUDGET } else { DESKTOP_BUDGET })
        });
        f(cache)
    })
}

fn cached(key: &str) -> Option<ImageSrc> {
    with_cache(|c| c.get(&key.to_owned()))
}

fn remember(key: String, w: u32, h: u32, src: ImageSrc) {
    with_cache(|c| c.insert(key, src, w as usize * h as usize * 4));
}

/// Pixels made up for the preview and tests' `fixture:` sources: a soft gradient in two theme
/// colors, so no file or network is touched.
#[cfg(debug_assertions)]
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

#[cfg(debug_assertions)]
fn rgb(c: Hsla) -> (f32, f32, f32) {
    let c = c.to_rgb();
    (c.r, c.g, c.b)
}

/// A made-up source's picture, in debug builds only.
#[cfg(debug_assertions)]
fn fixture(source: &str, w: u32, h: u32) -> Option<Pixels> {
    source.starts_with("fixture:").then(|| fixture_pixels(w.min(480), h.min(480)))
}

#[cfg(not(debug_assertions))]
fn fixture(_: &str, _: u32, _: u32) -> Option<Pixels> {
    None
}

/// Loads `source` scaled to `w_px` by `h_px` into `into`. `force` shows a photo from a stranger.
pub fn load_picture(account: AccountId, source: String, w_px: u32, h_px: u32, force: bool, into: Signal<Picture>) {
    let key = format!("{source}@{w_px}");
    if let Some(src) = cached(&key) {
        into.set(Picture::Ready(src));
        return;
    }
    into.set(Picture::Loading);
    if let Some((w, h, px)) = fixture(&source, w_px, h_px) {
        let src = ImageSrc::rgba(w, h, px);
        remember(key, w, h, src.clone());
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
        match blocking(move || decode(&bytes, max, THUMB_PIXELS)).await {
            Ok(Some((w, h, px))) => {
                let src = ImageSrc::rgba(w, h, px);
                remember(key, w, h, src.clone());
                into.set(Picture::Ready(src));
            }
            _ => into.set(Picture::Failed),
        }
    });
}

/// `hash` drawn small on a worker thread, into `into`.
fn load_blurhash(hash: String, into: Signal<Option<ImageSrc>>) {
    let key = format!("blurhash:{hash}");
    if let Some(src) = cached(&key) {
        into.set(Some(src));
        return;
    }
    spawn(async move {
        if let Ok(Some((w, h, px))) = blocking(move || super::blurhash::decode(&hash, 32, 32)).await {
            let src = ImageSrc::rgba(w, h, px);
            remember(key, w, h, src.clone());
            into.set(Some(src));
        }
    });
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

/// One photo or video the viewer shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewing {
    pub row_id: String,
    pub account: AccountId,
    pub source: String,
    pub filename: String,
    pub video: bool,
}

/// The photos and videos of the loaded timeline, oldest first: what the viewer steps through.
pub fn attachments(prepared: &Prepared, account: &AccountId) -> Vec<Viewing> {
    prepared
        .rows
        .iter()
        .filter_map(|r| {
            let RowKind::Message(m) = &r.kind else { return None };
            let (media, video) = match &m.message.content {
                MessageContent::Image { media, .. } => (media, false),
                MessageContent::Video { media, .. } => (media, true),
                _ => return None,
            };
            Some(Viewing {
                row_id: m.message.id.clone(),
                account: account.clone(),
                source: media.source.clone(),
                filename: media.filename.clone(),
                video,
            })
        })
        .collect()
}

/// A photo, video, GIF or sticker inside a bare bubble.
/// `joined` squares its bottom corners onto a caption under it.
pub fn visual(
    account: AccountId,
    media: &MediaInfo,
    badge: Option<String>,
    joined: bool,
    on_open: Rc<dyn Fn()>,
) -> AnyElement {
    let (w, h) = fitted_size(media.width, media.height);
    let picture = signal(Picture::Loading);
    let placeholder = signal(None::<ImageSrc>);
    if let Some(hash) = media.blurhash.clone().filter(|h| !h.is_empty()) {
        load_blurhash(hash, placeholder);
    }
    let source = media.thumbnail.clone().unwrap_or_else(|| media.source.clone());
    let scale = untracked(pixel_ratio).clamp(1.0, 3.0);
    let (w_px, h_px) = ((w * scale) as u32, (h * scale) as u32);
    load_picture(account.clone(), source.clone(), w_px, h_px, false, picture);
    let video = badge.is_some();
    let force_source = source.clone();
    view()
        .w(px(w))
        .h(px(h))
        .rounded(corner(RadiusRole::Bubble))
        .when(joined, |v| v.rounded_b(px(JOINED)))
        .overflow_hidden()
        .bg(tone(Role::Skeleton))
        .items_center()
        .justify_center()
        .role(AccessibilityRole::Button)
        .label(if video { "Video" } else { "Photo" })
        .on_press(move || match picture.get() {
            Picture::Held => load_picture(account.clone(), force_source.clone(), w_px, h_px, true, picture),
            Picture::Ready(_) => on_open(),
            _ => {}
        })
        .child(dynamic(move || {
            placeholder.get().filter(|_| !matches!(picture.get(), Picture::Ready(_))).map(|src| {
                image(src).absolute().inset_0().size_full().object_fit(nsh_core::ResizeMode::Cover).into_element()
            })
        }))
        .child(dynamic(move || match picture.get() {
            Picture::Ready(src) => {
                let arrive = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
                image(src)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(nsh_core::ResizeMode::Cover)
                    .bind_motion(&arrive)
                    .into_element()
            }
            Picture::Loading if placeholder.with(Option::is_some) => view().into_element(),
            Picture::Loading => spinner(IconSize::Bar).into_element(),
            Picture::Held => view()
                .items_center()
                .gap_2()
                .p_3()
                .text_color(tone(Role::MutedForeground))
                .child(icon(Icon::Photo, IconSize::Bar))
                .child(text(cased("Tap to load this photo.")).typeset(TextRole::Footnote).text_center())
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
                .text_color(crate::theme::readable_ink)
                .child(video.then(|| icon_points(Icon::Video, 12.0, true)))
                .child(text(label).typeset(TextRole::Caption))
        }))
        .into_element()
}

/// The inner corners where a photo and its caption meet.
const JOINED: f32 = 4.0;

/// A photo's caption in a bubble of its own joined under the photo, as Messages draws one.
fn captioned(visual: AnyElement, caption: String, mine: bool) -> AnyElement {
    let ink = move || if mine { crate::theme::readable_ink() } else { color(Role::BubbleInForeground) };
    view()
        .gap(px(2.0))
        .when(mine, |v| v.items_end())
        .when(!mine, |v| v.items_start())
        .child(visual)
        .child(
            view()
                .px_3()
                .py(px(7.0))
                .rounded(corner(RadiusRole::Bubble))
                .rounded_t(px(JOINED))
                .bg(move || crate::ui::bubble_fill(mine))
                .text_color(ink)
                .child(text(caption).typeset(TextRole::Body).select_text()),
        )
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

/// A file card: an icon, the name and size, and what pressing it does.
pub fn file_card(glyph: Icon, title: String, detail: String, mine: bool, on_open: impl Fn() + 'static) -> AnyElement {
    let ink = move || if mine { crate::theme::readable_ink() } else { color(Role::BubbleInForeground) };
    let title = display_name(&title);
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .min_w(px(200.0))
        .on_press(on_open)
        .role(AccessibilityRole::Button)
        .label(format!("{title}, {detail}"))
        .child(
            view()
                .w(px(40.0))
                .h(px(40.0))
                .rounded(corner(RadiusRole::Control))
                .items_center()
                .justify_center()
                .bg(tone(Role::Layer))
                .text_color(tone(Role::AccentText))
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

/// The message's media, if it has any, for its bubble.
pub fn content(
    item: &MessageItem,
    account: &AccountId,
    viewing: Signal<Option<Viewing>>,
    playback: &super::audio::Playback,
) -> Option<(AnyElement, bool)> {
    let mine = item.message.is_own;
    let row_id = item.message.id.clone();
    let open = |media: &MediaInfo, video: bool| -> Rc<dyn Fn()> {
        let v = Viewing {
            row_id: row_id.clone(),
            account: account.clone(),
            source: media.source.clone(),
            filename: media.filename.clone(),
            video,
        };
        Rc::new(move || viewing.set(Some(v.clone())))
    };
    let store = crate::engine::app_store();
    let with_caption = |el: AnyElement, caption: &Option<String>| match caption.clone().filter(|c| !c.is_empty()) {
        Some(c) => captioned(el, c, mine),
        None => el,
    };
    Some(match &item.message.content {
        MessageContent::Image { media, caption } => {
            let joined = caption.as_ref().is_some_and(|c| !c.is_empty());
            (with_caption(visual(account.clone(), media, None, joined, open(media, false)), caption), true)
        }
        MessageContent::Sticker { media, .. } => {
            (visual(account.clone(), media, None, false, open(media, false)), true)
        }
        MessageContent::Video { media, duration_ms, is_gif, caption, .. } => {
            let label = match duration_ms {
                Some(ms) if !*is_gif => duration(*ms),
                _ if *is_gif => "GIF".to_owned(),
                _ => "Video".to_owned(),
            };
            let joined = caption.as_ref().is_some_and(|c| !c.is_empty());
            (with_caption(visual(account.clone(), media, Some(label), joined, open(media, true)), caption), true)
        }
        MessageContent::Audio { source, filename, duration_ms, is_voice, .. } => {
            let title = if *is_voice { "Voice Message".to_owned() } else { display_name(filename) };
            (
                super::audio::player(
                    playback,
                    store,
                    row_id.clone(),
                    account.clone(),
                    source.clone(),
                    filename.clone(),
                    title,
                    *duration_ms,
                    mine,
                ),
                false,
            )
        }
        MessageContent::File { source, filename, size, .. } => {
            let detail = size.map(byte_size).unwrap_or_default();
            let (account, source, name) = (account.clone(), source.clone(), filename.clone());
            (
                file_card(Icon::File, filename.clone(), detail, mine, move || {
                    open_received(store, account.clone(), source.clone(), name.clone())
                }),
                false,
            )
        }
        _ => return None,
    })
}

/// The media viewer: the photo as large as the window allows, or the video with the system's
/// controls; Close, the name and Save in a bar over it. It steps through the conversation's
/// photos and videos with the arrow keys and the buttons beside it on the desktops, and a swipe
/// on phones.
pub fn viewer(
    viewing: Signal<Option<Viewing>>,
    prepared: Signal<Shared<Prepared>>,
    account: AccountId,
) -> impl IntoElement {
    when(
        move || viewing.with(Option::is_some),
        move || {
            let p = untracked(platform);
            let close = move || viewing.set(None);
            let list = {
                let account = account.clone();
                Rc::new(move || prepared.with(|p| attachments(&p.0, &account)))
            };
            let step = {
                let list = list.clone();
                Rc::new(move |by: isize| {
                    let Some(now) = untracked(|| viewing.get()) else { return };
                    let all = list();
                    let Some(at) = all.iter().position(|v| v.row_id == now.row_id) else { return };
                    let next = at as isize + by;
                    if next >= 0
                        && let Some(found) = all.get(next as usize)
                    {
                        viewing.set(Some(found.clone()));
                    }
                })
            };
            let place = {
                let list = list.clone();
                move || -> (bool, bool) {
                    let all = list();
                    let at = viewing.with(|v| v.as_ref().and_then(|v| all.iter().position(|x| x.row_id == v.row_id)));
                    match at {
                        Some(i) => (i > 0, i + 1 < all.len()),
                        None => (false, false),
                    }
                }
            };
            if !p.is_mobile() {
                let back = step.clone();
                let next = step.clone();
                on_key("left", move |_| back(-1));
                on_key("right", move |_| next(1));
            }
            let title = move || -> SharedString {
                viewing.with(|v| v.as_ref().map(|v| display_name(&v.filename)).unwrap_or_default()).into()
            };
            let store = crate::engine::app_store();
            let save = move || {
                if let Some(v) = untracked(|| viewing.get()) {
                    save_received(store, v.account, v.source, v.filename);
                }
            };
            let bar =
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(icon_button(Icon::Close, "Close").variant(ButtonVariant::Glass).on_press(close))
                    .child(
                        text(title)
                            .typeset(TextRole::Headline)
                            .number_of_lines(1)
                            .flex_1()
                            .text_center()
                            .text_color(tone(Role::Background)),
                    )
                    .child((!p.is_mobile()).then(|| {
                        button().label("Save").icon(Icon::Download).variant(ButtonVariant::Glass).on_press(save)
                    }));
            let x = animated_value(0.0);
            let swipe_step = step.clone();
            let stage = view()
                .flex_1()
                .items_center()
                .justify_center()
                .p_4()
                .bind_translate_x(&x)
                .when(p.is_mobile(), |v| {
                    v.pan_values(Some(&x), None)
                        .pan_activation(PanActivation {
                            active_offset_x: Some(px(12.0)),
                            fail_offset_y: Some(px(12.0)),
                            ..PanActivation::default()
                        })
                        .on_pan_end(move |e: &PanEvent| {
                            let moved = e.value_x.unwrap_or(e.translation.x.0);
                            let fling = moved + e.velocity_x * 0.2;
                            if fling < -80.0 {
                                swipe_step(1);
                            } else if fling > 80.0 {
                                swipe_step(-1);
                            }
                            let m = untracked(motion_tokens);
                            match m.structure_spring() {
                                Some(spring) if !m.reduced => {
                                    x.spring(0.0, spring);
                                }
                                _ => {
                                    x.timing(0.0, m.ms(MotionDuration::Base), m.easing(Ease::Move));
                                }
                            }
                        })
                })
                .child(dynamic(move || viewing.get().map(stage_for)));
            let side = |glyph: Icon, label: &'static str, by: isize, shown: Rc<dyn Fn() -> bool>| {
                let step = step.clone();
                view()
                    .absolute()
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .when(by < 0, |v| v.left(px(12.0)))
                    .when(by > 0, |v| v.right(px(12.0)))
                    .justify_center()
                    .opacity({
                        let shown = shown.clone();
                        move || if shown() { 1.0_f32 } else { 0.0_f32 }
                    })
                    .child(
                        icon_button(glyph, label)
                            .variant(ButtonVariant::Glass)
                            .disabled({
                                let shown = shown.clone();
                                move || !shown()
                            })
                            .on_press(move || step(by)),
                    )
            };
            let has_back: Rc<dyn Fn() -> bool> = {
                let place = place.clone();
                Rc::new(move || place().0)
            };
            let has_next: Rc<dyn Fn() -> bool> = Rc::new(move || place().1);
            let body = view().flex_1().child(bar).child(
                view()
                    .flex_1()
                    .relative()
                    .overflow_hidden()
                    .child(stage)
                    .child((!p.is_mobile()).then(|| side(Icon::ChevronLeft, "Previous", -1, has_back)))
                    .child((!p.is_mobile()).then(|| side(Icon::ChevronRight, "Next", 1, has_next))),
            );
            lifted("Media", Backdrop::Dark, body, close).into_element()
        },
    )
}

/// What the stage shows for `item`, loading it afresh (a step to another photo starts again).
fn stage_for(item: Viewing) -> AnyElement {
    let picture = signal(Picture::Loading);
    let path = signal(None::<String>);
    let store = crate::engine::app_store();
    if item.video {
        if fixture(&item.source, 1, 1).is_none() {
            let (account, source, name) = (item.account.clone(), item.source.clone(), item.filename.clone());
            let reply =
                store.call_for(account.clone(), move |m| async move { m.save_media(account, source, name).await });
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
    view()
        .size_full()
        .items_center()
        .justify_center()
        .child(dynamic(move || {
            if let Some(p) = path.get() {
                let src = url::Url::from_file_path(&p).map(|u| u.to_string()).unwrap_or_default();
                return video(src).controls(true).w_full().h_full().into_element();
            }
            match picture.get() {
                Picture::Ready(src) => {
                    let arrive = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
                    image(src)
                        .w_full()
                        .h_full()
                        .object_fit(nsh_core::ResizeMode::Contain)
                        .bind_motion(&arrive)
                        .into_element()
                }
                Picture::Failed => text("Xenia couldn\u{2019}t load this.")
                    .typeset(TextRole::Body)
                    .text_color(tone(Role::Background))
                    .into_element(),
                _ => spinner(IconSize::Hero).into_element(),
            }
        }))
        .into_element()
}

fn load_full(account: AccountId, source: String, into: Signal<Picture>) {
    if let Some((w, h, px)) = fixture(&source, 1200, 800) {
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
        match blocking(move || decode(&bytes, 2560, FULL_PIXELS)).await {
            Ok(Some((w, h, px))) => into.set(Picture::Ready(ImageSrc::rgba(w, h, px))),
            _ => into.set(Picture::Failed),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decode_refuses_an_image_past_its_pixel_cap() {
        let mut png = Vec::new();
        let img = image::RgbaImage::new(4000, 3000);
        let written = image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .is_ok();
        assert!(written);
        assert!(decode(&png, 512, THUMB_PIXELS).is_some_and(|(w, h, _)| w.max(h) <= 512));
        assert!(decode(&png, 512, 10_000_000).is_none());
    }
}
