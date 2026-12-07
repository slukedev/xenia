//! Transient messages: Undo after archiving, Copied. One `Toaster` is mounted at the root; any
//! code shows a toast with [`show_toast`].

use std::rc::Rc;
use std::time::Duration;

use nsh_base::{
    Anchor, ToastManager, ToastMotion, ToastOptions, ToastStackState, ToastTransitionStatus, toast, toast_stack,
};
use nsh_core::prelude::*;
use nsh_core::time::now;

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
    });
}

type Shown = Vec<(u64, ToastMessage, ToastTransitionStatus)>;

/// The toast stack: bottom center on phones and GNOME, bottom end on the other desktops. Its
/// timer runs only while a toast is shown.
#[component]
pub fn Toaster() -> impl IntoElement {
    let manager = stored(ToastManager::<u64, ToastMessage>::new(ToastMotion::sonner()));
    let shown = signal(Shown::new());
    let state = ToastStackState::new();
    let ticker = stored(None::<Spawned<()>>);
    let sync = move || {
        shown.set(manager.with(|m| m.visible(3).map(|(id, t, s)| (*id, t.clone(), s)).collect::<Shown>()));
        if manager.with(|m| m.is_empty())
            && let Some(task) = ticker.replace(None)
        {
            task.cancel();
        }
    };
    let tick = move || {
        if ticker.with(|t| t.is_none()) {
            let task = set_interval(Duration::from_millis(50), move || {
                if manager.with(|m| m.advance(now(), state.is_expanded()).changed) {
                    sync();
                }
            });
            ticker.replace(Some(task));
        }
    };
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
        tick();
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
