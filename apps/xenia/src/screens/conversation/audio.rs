//! Voice messages and audio files play in their bubble, one at a time as in Messages: starting
//! another stops the first. The file comes from the core decrypted into the account's files
//! folder and streams through NSH's player; its progress bar runs natively from the player's
//! reports, so nothing ticks on the UI thread while it plays.

use std::cell::RefCell;
use std::rc::Rc;
use std::task::Poll;

use nsh_core::audio::{AudioEvent, PlayerSettings};
use nsh_core::prelude::*;
use xenia_core::AccountId;

use crate::engine::AppStore;
use crate::theme::{Ease, MotionDuration, Moves, Role, TextRole, Typeset, color, readable_ink};
use crate::ui::{Icon, IconSize, icon, show_toast, spinner};

/// The width of the progress track.
const TRACK: f32 = 132.0;

/// The conversation's player: which clip it holds and where it is.
#[derive(Clone)]
pub struct Playback {
    current: Signal<Option<String>>,
    playing: Signal<bool>,
    loading: Signal<bool>,
    elapsed_ms: Signal<u64>,
    /// 0 to 1, moved natively between the player's reports.
    progress: AnimatedValue,
    player: Rc<RefCell<Option<Rc<RefCell<AudioPlayer>>>>>,
    generation: Stored<u64>,
    /// The conversation's: a clip keeps playing and reporting after its row scrolls away.
    owner: Owner,
}

impl Playback {
    pub fn new() -> Self {
        let this = Self {
            current: signal(None),
            playing: signal(false),
            loading: signal(false),
            elapsed_ms: signal(0),
            progress: animated_value(0.0),
            player: Rc::new(RefCell::new(None)),
            generation: stored(0),
            owner: Owner::current(),
        };
        let closing = this.player.clone();
        cleanup(move || {
            if let Some(player) = closing.borrow_mut().take() {
                player.borrow().close();
            }
        });
        this
    }

    /// The clip playing or paused partway, by its row id.
    pub fn current(&self) -> Option<String> {
        self.current.get()
    }

    pub fn is_playing(&self, key: &str) -> bool {
        self.playing.get() && self.current.with(|c| c.as_deref() == Some(key))
    }

    /// Stops whatever plays.
    pub fn stop(&self) {
        self.generation.with(|g| *g += 1);
        if let Some(player) = self.player.borrow_mut().take() {
            player.borrow().close();
        }
        self.progress.stop();
        self.progress.set(0.0);
        batch(|| {
            self.current.set(None);
            self.playing.set(false);
            self.loading.set(false);
            self.elapsed_ms.set(0);
        });
    }

    /// Plays or pauses the clip of row `key`, stopping another first.
    pub fn toggle(&self, store: AppStore, key: String, account: AccountId, source: String, filename: String) {
        if self.current.with(|c| c.as_deref() == Some(key.as_str())) {
            let held = self.player.borrow().clone();
            if let Some(player) = held {
                if self.playing.get() {
                    player.borrow().pause();
                    self.playing.set(false);
                    self.progress.stop();
                } else {
                    player.borrow().play();
                    self.playing.set(true);
                }
                return;
            }
            // Still loading, or a made-up clip playing with no player behind it: stop.
            if self.loading.get() || self.playing.get() {
                self.stop();
                return;
            }
        }
        self.stop();
        let generation = self.generation.with(|g| *g);
        batch(|| {
            self.current.set(Some(key));
            self.loading.set(true);
        });
        #[cfg(debug_assertions)]
        if source.starts_with("fixture:") {
            // Made-up clips play silently, for previews and tests.
            batch(|| {
                self.loading.set(false);
                self.playing.set(true);
            });
            self.progress.timing(1.0, 14_000.0, Easing::Linear);
            return;
        }
        let this = self.clone();
        let reply =
            store.call_for(account.clone(), move |m| async move { m.save_media(account, source, filename).await });
        let owner = self.owner;
        drop(crate::engine::spawn_in(owner, async move {
            let path = reply.await;
            if this.generation.with(|g| *g) != generation {
                return;
            }
            let Some(src) = path.ok().and_then(|p| url::Url::from_file_path(p).ok()) else {
                this.failed();
                return;
            };
            let player = Rc::new(RefCell::new(audio_player(src.as_str(), PlayerSettings::default())));
            player.borrow().play();
            this.player.borrow_mut().replace(Rc::clone(&player));
            this.follow(player, generation).await;
        }));
    }

    fn failed(&self) {
        self.stop();
        show_toast("Xenia couldn\u{2019}t play this.", Some(Icon::WarningCircle), None);
    }

    async fn follow(&self, player: Rc<RefCell<AudioPlayer>>, generation: u64) {
        loop {
            let event = std::future::poll_fn(|cx| match player.try_borrow_mut() {
                Ok(mut p) => p.poll_next(cx),
                Err(_) => Poll::Pending,
            })
            .await;
            if self.generation.with(|g| *g) != generation {
                return;
            }
            let Some(event) = event else { return };
            match event {
                AudioEvent::Playing => {
                    batch(|| {
                        self.loading.set(false);
                        self.playing.set(true);
                    });
                }
                AudioEvent::Paused => {
                    self.playing.set(false);
                    self.progress.stop();
                }
                AudioEvent::Progress { position, duration } => {
                    self.elapsed_ms.set(position.as_millis() as u64);
                    if let Some(total) = duration.filter(|d| !d.is_zero()) {
                        let at = position.as_secs_f32() / total.as_secs_f32();
                        self.progress.set(at.clamp(0.0, 1.0));
                        if self.playing.get() {
                            let left = total.saturating_sub(position).as_millis() as f32;
                            self.progress.timing(1.0, left.max(1.0), Easing::Linear);
                        }
                    }
                }
                AudioEvent::Ended => {
                    // Back to the start, as Messages leaves a clip that finished.
                    self.stop();
                    return;
                }
                AudioEvent::Failed { .. } => {
                    self.failed();
                    return;
                }
                _ => {}
            }
        }
    }
}

impl Default for Playback {
    fn default() -> Self {
        Self::new()
    }
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// A voice message or audio file in its bubble: play and pause, the progress, and the time.
#[allow(clippy::too_many_arguments)]
pub fn player(
    playback: &Playback,
    store: AppStore,
    key: String,
    account: AccountId,
    source: String,
    filename: String,
    title: String,
    duration_ms: Option<u64>,
    mine: bool,
) -> AnyElement {
    let ink = move || if mine { readable_ink() } else { color(Role::BubbleInForeground) };
    let pb = playback.clone();
    let is_current = {
        let key = key.clone();
        let pb = pb.clone();
        move || pb.current.with(|c| c.as_deref() == Some(key.as_str()))
    };
    let playing = {
        let key = key.clone();
        let pb = pb.clone();
        move || pb.is_playing(&key)
    };
    let loading = {
        let current = is_current.clone();
        let pb = pb.clone();
        move || current() && pb.loading.get()
    };
    let spoken = title.clone();
    let press = {
        let pb = pb.clone();
        let key = key.clone();
        move || pb.toggle(store, key.clone(), account.clone(), source.clone(), filename.clone())
    };
    let glyph = {
        let playing = playing.clone();
        let loading = loading.clone();
        dynamic(move || {
            if loading() {
                spinner(IconSize::Inline).into_element()
            } else {
                icon(if playing() { Icon::Pause } else { Icon::Play }, IconSize::Inline).into_element()
            }
        })
    };
    let fill = {
        let current = is_current.clone();
        let progress = pb.progress;
        dynamic(move || {
            let shown =
                view().absolute().top(px(0.0)).bottom(px(0.0)).left(px(0.0)).w(px(TRACK)).rounded_full().bg(ink);
            if current() {
                shown.bind_translate_x(&progress.interpolate(&[0.0, 1.0], &[-TRACK, 0.0])).into_element()
            } else {
                shown.translate_x(px(-TRACK)).into_element()
            }
        })
    };
    let time = {
        let current = is_current.clone();
        let pb = pb.clone();
        move || -> SharedString {
            let total = duration_ms.unwrap_or(0);
            if current() && pb.elapsed_ms.get() > 0 { clock(pb.elapsed_ms.get()) } else { clock(total) }.into()
        }
    };
    let label = {
        let playing = playing.clone();
        move || -> SharedString { if playing() { "Pause" } else { "Play" }.into() }
    };
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .min_w(px(220.0))
        .child(
            view()
                .w(px(36.0))
                .h(px(36.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .bg(move || if mine { readable_ink().opacity(0.2) } else { color(Role::Layer) })
                .text_color(move || if mine { readable_ink() } else { color(Role::AccentText) })
                .active(|s| s.scale(0.95))
                .moves_all(MotionDuration::Fast, Ease::Move)
                .role(AccessibilityRole::Button)
                .label(label)
                .hint(spoken)
                .hit_slop(crate::ui::target_slop(36.0))
                .on_press(press)
                .child(glyph),
        )
        .child(
            view()
                .gap(px(6.0))
                .child(
                    view()
                        .w(px(TRACK))
                        .h(px(4.0))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(move || ink().opacity(0.25))
                        .accessibility_elements_hidden(true)
                        .child(fill),
                )
                .child(
                    text(time)
                        .typeset(TextRole::Footnote)
                        .tabular_nums()
                        .text_color(move || ink().opacity(0.8))
                        .accessibility_elements_hidden(true),
                ),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn clocks() {
        assert_eq!(super::clock(0), "0:00");
        assert_eq!(super::clock(14_000), "0:14");
        assert_eq!(super::clock(61_500), "1:01");
    }
}
