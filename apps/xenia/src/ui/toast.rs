//! Transient messages: Undo after archiving, Copied. One `Toaster` is mounted at the root; any
//! code shows a toast with [`show_toast`].

use std::rc::Rc;
use std::time::Duration;

use nsh_base::{
    Anchor, ToastManager, ToastMotion, ToastOptions, ToastStackState, ToastTransitionStatus, toast, toast_stack,
};
use nsh_core::prelude::*;
use nsh_core::time::{Instant, now};

use super::{Icon, IconSize, icon};
use crate::theme::{
    MotionDuration, Platform, RadiusRole, Role, TextRole, Typeset, corner, motion_tokens, platform, tone, transition_ms,
};

/// A toast's content.
#[derive(Clone)]
pub struct ToastMessage {
    pub text: SharedString,
    pub icon: Option<Icon>,
    /// One action, such as Undo.
    pub action: Option<(SharedString, Rc<dyn Fn()>)>,
}

impl PartialEq for ToastMessage {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.icon == other.icon
    }
}

#[derive(Clone, Default)]
struct Requests {
    next: u64,
    pending: Vec<(u64, ToastMessage)>,
}

/// Shows `text` for five seconds (longer with an action), with an optional icon and action.
pub fn show_toast(text: impl Into<SharedString>, icon: Option<Icon>, action: Option<(SharedString, Rc<dyn Fn()>)>) {
    global::<Requests>().update(|r| {
        r.next += 1;
        let id = r.next;
        r.pending.push((id, ToastMessage { text: text.into(), icon, action }));
        // With no Toaster mounted (the main window closed) nothing takes them; only the latest count.
        let over = r.pending.len().saturating_sub(VISIBLE);
        r.pending.drain(..over);
    });
}

/// Toasts shown at once, and kept while none can be shown.
const VISIBLE: usize = 3;

type Shown = Vec<(u64, ToastMessage, ToastTransitionStatus)>;
type Manager = ToastManager<u64, ToastMessage>;

/// How long until `manager` changes on its own (a toast finishes appearing, times out or is gone),
/// found by advancing copies of it. `None` while nothing will.
fn next_change(manager: &Manager, now: Instant, paused: bool) -> Option<Duration> {
    const HORIZON_MS: u64 = 60_000;
    let changes_by = |ms: u64| manager.clone().advance(now + Duration::from_millis(ms), paused).changed;
    if manager.is_empty() || !changes_by(HORIZON_MS) {
        return None;
    }
    let (mut unchanged, mut changed) = (0, HORIZON_MS);
    while unchanged + 1 < changed {
        let mid = unchanged + (changed - unchanged) / 2;
        if changes_by(mid) {
            changed = mid;
        } else {
            unchanged = mid;
        }
    }
    Some(Duration::from_millis(changed))
}

/// The stack's clock: one timer, set for the next change, and none while idle.
#[derive(Clone, Copy)]
struct Clock {
    owner: Owner,
    manager: Stored<Manager>,
    shown: Signal<Shown>,
    timer: Stored<Option<Spawned<()>>>,
    paused: Stored<bool>,
}

impl Clock {
    /// Shows what the manager holds and sets the timer for what comes next.
    fn changed(self) {
        self.shown.set(self.manager.with(|m| m.visible(VISIBLE).map(|(id, t, s)| (*id, t.clone(), s)).collect()));
        self.schedule();
    }

    fn schedule(self) {
        if let Some(task) = self.timer.replace(None) {
            task.cancel();
        }
        let paused = self.paused.get();
        let Some(delay) = self.manager.with(|m| next_change(m, now(), paused)) else { return };
        self.owner.run(|| {
            let task = set_timeout(delay, move || self.advance(paused));
            self.timer.replace(Some(task));
        });
    }

    /// Brings the manager to now, counting the time since the last advance as `paused` or not.
    fn advance(self, paused: bool) {
        if self.manager.with(|m| m.advance(now(), paused).changed) {
            self.changed();
        } else {
            self.schedule();
        }
    }
}

/// The toast stack: bottom center on phones and GNOME, bottom end on the other desktops. Its
/// timer is set only for the next change.
#[component]
pub fn Toaster() -> impl IntoElement {
    let manager = stored(Manager::new(ToastMotion::sonner()));
    let shown = signal(Shown::new());
    let state = ToastStackState::new();
    let clock = Clock { owner: Owner::current(), manager, shown, timer: stored(None), paused: stored(false) };
    let sync = move || clock.changed();
    effect(move || {
        // Interaction holds the timeouts: the time until now counts as it was.
        let expanded = state.is_expanded();
        untracked(|| {
            let was = clock.paused.replace(expanded);
            if was != expanded {
                clock.advance(was);
            }
        });
    });
    effect(move || {
        let pending = global::<Requests>().with(|r| r.pending.len());
        if pending == 0 {
            return;
        }
        let taken = untracked(|| {
            let mut out = Vec::new();
            global::<Requests>().update(|r| out = std::mem::take(&mut r.pending));
            out
        });
        for (id, message) in taken {
            let timeout = if message.action.is_some() { 8 } else { 5 };
            manager.with(|m| m.push(id, message, ToastOptions::timeout(Some(Duration::from_secs(timeout))), now()));
        }
        sync();
    });
    let p = untracked(platform);
    let rise = untracked(motion_tokens).distance(2);
    toast_stack()
        .placement(match p {
            Platform::MacOs | Platform::Windows => Anchor::BottomRight,
            _ => Anchor::BottomCenter,
        })
        .state(state)
        .w(px(if p.is_mobile() { 360.0 } else { 380.0 }))
        .max_w(relative(0.92))
        .on_cancel(move || {
            if let Some((id, _, _)) = shown.with(|s| s.last().cloned()) {
                manager.with(|m| m.dismiss(&id, now()));
                sync();
            }
        })
        .child(each(
            shown,
            |(id, _, _)| *id,
            move |item, _| {
                let dismiss = move || {
                    manager.with(|m| m.dismiss(&item.get_untracked().0, now()));
                    sync();
                };
                let action = item.get_untracked().1.action.clone();
                let glyph = item.get_untracked().1.icon;
                toast()
                    .transition_status(move || item.get().2)
                    .accessibility_label(move || Some(item.get().1.text))
                    .on_dismiss_request(dismiss)
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .min_h(px(48.0))
                    .px_4()
                    .py_2()
                    .rounded(corner(match p {
                        Platform::Android | Platform::Windows => RadiusRole::Control,
                        _ => RadiusRole::Popup,
                    }))
                    .bg(tone(if p == Platform::Android { Role::Foreground } else { Role::Popover }))
                    .text_color(tone(if p == Platform::Android { Role::Background } else { Role::PopoverForeground }))
                    .when(!p.is_mobile(), |t| t.border_1().border_color(tone(Role::Border)))
                    .shadow_lg()
                    .transition_all()
                    .duration(transition_ms(MotionDuration::Slow))
                    .starting_class(if rise > 0.0 { "opacity-0 translate-y-4" } else { "opacity-0" })
                    .ending_class("opacity-0 scale-95")
                    .child(glyph.map(|g| icon(g, IconSize::Inline)))
                    .child(text(move || item.get().1.text).typeset(TextRole::Callout).flex_1().number_of_lines(2))
                    .child(action.map(|(label, run)| {
                        nsh_base::button()
                            .on_press(move || {
                                run();
                                dismiss();
                            })
                            .px_2()
                            .h(px(36.0))
                            .justify_center()
                            .rounded(corner(RadiusRole::Control))
                            .hover(|s| s.bg(tone(Role::Hover)))
                            .active(|s| s.bg(tone(Role::Pressed)))
                            .child(
                                text(label).typeset_weight(TextRole::Callout, FontWeight::SEMIBOLD).text_color(tone(
                                    if p == Platform::Android { Role::Accent } else { Role::Primary },
                                )),
                            )
                    }))
            },
        ))
}
