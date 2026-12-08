//! A link's card, as Messages draws one: the page's image across the top, then its title (or
//! host) and host; pressing it opens the link. The account's server reads the page (the core's
//! `link_preview`), never this device, and only where the conversation preferences allow it for
//! this kind of conversation. Answers are kept in memory for the session; a failure is asked
//! again after ten minutes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use nsh_core::prelude::*;
use xenia_core::LinkPreview;

use super::Ctx;
use super::media::{Picture, load_picture};
use crate::theme::{RadiusRole, Role, TextRole, Typeset, color, corner, platform, readable_ink, tone};

const RETRY_AFTER: Duration = Duration::from_secs(600);
const MAX_KEPT: usize = 400;

#[derive(Clone)]
enum Known {
    Waiting(Vec<Signal<Option<LinkPreview>>>),
    Found(Option<LinkPreview>),
    Failed(Instant),
}

thread_local! {
    static KNOWN: RefCell<HashMap<String, Known>> = RefCell::new(HashMap::new());
}

/// The image's own shape, kept between a wide banner and a square.
pub fn aspect(width: u32, height: u32) -> f32 {
    if width == 0 || height == 0 { 0.52 } else { (height as f32 / width as f32).clamp(0.4, 1.0) }
}

/// "apple.com" for "https://www.apple.com/iphone/", in ASCII.
pub fn shown_host(preview: &LinkPreview) -> String {
    match url::Url::parse(&preview.url).ok().and_then(|u| u.host_str().map(str::to_owned)) {
        Some(host) => host.strip_prefix("www.").map(str::to_owned).unwrap_or(host),
        None => preview.site_name.clone().unwrap_or_else(|| preview.url.clone()),
    }
}

/// Whether `ctx`'s conversation shows link cards now.
pub fn allowed(ctx: &Ctx) -> bool {
    let encrypted = ctx.timeline.prepared.with(|p| {
        matches!(p.0.encryption, xenia_core::EncryptionState::Encrypted { .. } | xenia_core::EncryptionState::Unknown)
    });
    ctx.can(|c| c.link_previews)
        && crate::engine::conversation_prefs::conversation_prefs().fetches_link_previews(encrypted)
}

fn fetch(ctx: &Ctx, url: String, into: Signal<Option<LinkPreview>>) {
    let start = KNOWN.with(|k| {
        let mut k = k.borrow_mut();
        match k.get_mut(&url) {
            Some(Known::Found(found)) => {
                into.set(found.clone());
                false
            }
            Some(Known::Waiting(waiting)) => {
                waiting.push(into);
                false
            }
            Some(Known::Failed(at)) if at.elapsed() < RETRY_AFTER => false,
            _ => {
                if k.len() >= MAX_KEPT {
                    k.retain(|_, v| matches!(v, Known::Waiting(_)));
                }
                k.insert(url.clone(), Known::Waiting(vec![into]));
                true
            }
        }
    });
    if !start {
        return;
    }
    let reply = ctx.backend.link_preview(url.clone());
    spawn(async move {
        let answer = reply.await;
        let waiting = KNOWN.with(|k| {
            let mut k = k.borrow_mut();
            let next = match &answer {
                Ok(found) => Known::Found(found.clone()),
                Err(_) => Known::Failed(Instant::now()),
            };
            match k.insert(url, next) {
                Some(Known::Waiting(w)) => w,
                _ => Vec::new(),
            }
        });
        if let Ok(found) = answer {
            for w in waiting {
                w.set(found.clone());
            }
        }
    });
}

/// The card for `url` under a message's text, once the server answers; nothing while it hasn't
/// or when the page has nothing to show.
pub fn card(ctx: &Ctx, url: String, mine: bool) -> AnyElement {
    let found = signal(None::<LinkPreview>);
    // Only whether cards show, so a timeline update doesn't draw the card again.
    let shown = {
        let ctx = ctx.clone();
        computed(move || allowed(&ctx))
    };
    let ctx2 = ctx.clone();
    let asked = std::cell::Cell::new(false);
    let fetching = url;
    effect(move || {
        if shown.get() && !asked.replace(true) {
            untracked(|| fetch(&ctx2, fetching.clone(), found));
        }
    });
    let account = ctx.conversation.account_id.clone();
    dynamic(move || {
        let preview = found.get().filter(|_| shown.get())?;
        Some(untracked(|| drawn(account.clone(), preview, mine)))
    })
    .into_element()
}

fn drawn(account: xenia_core::AccountId, preview: LinkPreview, mine: bool) -> AnyElement {
    let width = if untracked(platform) == crate::theme::Platform::MacOs { 300.0 } else { 264.0 };
    let host = shown_host(&preview);
    let title = preview.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| host.clone());
    let ink = move || if mine { readable_ink() } else { color(Role::BubbleInForeground) };
    let image_part = preview.image.clone().map(|source| {
        let h = (width * aspect(preview.image_width, preview.image_height)).round();
        let picture = signal(Picture::Loading);
        load_picture(account.clone(), source, (width * 2.0) as u32, (h * 2.0) as u32, false, picture);
        view().w(px(width)).h(px(h)).overflow_hidden().bg(tone(Role::Skeleton)).child(dynamic(move || {
            match picture.get() {
                Picture::Ready(src) => Some(
                    image(src).absolute().inset_0().size_full().object_fit(nsh_core::ResizeMode::Cover).into_element(),
                ),
                _ => None,
            }
        }))
    });
    let url = preview.url.clone();
    view()
        .w(px(width))
        .mt_1()
        .rounded(corner(RadiusRole::Control))
        .overflow_hidden()
        .bg(tone(Role::Layer))
        .role(AccessibilityRole::Link)
        .label(format!("{title}, {host}"))
        .hint("Opens the link")
        .active(|s| s.opacity(0.85))
        .on_press(move || super::links::open(&url))
        .child(image_part)
        .child(
            view()
                .gap(px(2.0))
                .px_3()
                .py(px(9.0))
                .child(
                    text(title)
                        .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD)
                        .number_of_lines(2)
                        .text_color(ink),
                )
                .child(text(host).typeset(TextRole::Footnote).number_of_lines(1).text_color(ink).opacity(0.8)),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(url: &str) -> LinkPreview {
        LinkPreview {
            url: url.into(),
            title: None,
            description: None,
            site_name: Some("Site".into()),
            image: None,
            image_width: 0,
            image_height: 0,
        }
    }

    #[test]
    fn images_keep_their_shape_within_bounds() {
        assert_eq!(aspect(0, 0), 0.52);
        assert_eq!(aspect(1200, 630), 0.525);
        assert_eq!(aspect(1000, 100), 0.4);
        assert_eq!(aspect(100, 1000), 1.0);
    }

    #[test]
    fn hosts_drop_www_and_show_as_ascii() {
        assert_eq!(shown_host(&preview("https://www.apple.com/iphone/")), "apple.com");
        assert_eq!(shown_host(&preview("https://\u{0430}pple.com/")), "xn--pple-43d.com");
        assert_eq!(shown_host(&preview("not a url")), "Site");
    }
}
