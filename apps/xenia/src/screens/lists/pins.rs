//! Pinned conversations as Messages shows them on iPhone and the Mac: large photos in rows of
//! three above the list, each with its name under it and the unread dot beside it. A drag
//! moves one to another place (Move Left and Move Right in its menu do the same from the
//! keyboard and for assistive technology), saved with the core's `arrange_pins`. Android,
//! Windows and GNOME keep pins as rows at the top of the list.

use std::rc::Rc;

use nsh_core::PanActivation;
use nsh_core::prelude::*;
use xenia_core::ConversationRef;

use super::actions::{self, Target, reference};
use crate::engine::{AppStore, AvatarSource};
use crate::shell::{Nav, Page};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, Role, TextRole, Typeset, color, motion_tokens, person_index, platform, tone,
};
use crate::ui::{AvatarKind, AvatarSize, Icon, MenuEntry, avatar, context_menu, focus_ring, unread_dot};

/// Pins in a row.
const COLUMNS: usize = 3;

/// Whether this look shows pins as a grid of photos rather than as rows.
pub fn as_grid() -> bool {
    matches!(untracked(platform), Platform::Ios | Platform::MacOs)
}

/// `order` with the pin at `from` moved to `to`.
pub fn moved(order: &[ConversationRef], from: usize, to: usize) -> Vec<ConversationRef> {
    let mut out = order.to_vec();
    if from < out.len() {
        let pin = out.remove(from);
        out.insert(to.min(out.len()), pin);
    }
    out
}

/// The place a drag by (`dx`, `dy`) points lands at, from `from`, with tiles `w` by `h`.
pub fn landing(from: usize, count: usize, dx: f32, dy: f32, w: f32, h: f32) -> usize {
    let columns = (dx / w.max(1.0)).round() as i64;
    let rows = (dy / h.max(1.0)).round() as i64;
    let at = from as i64 + columns + rows * COLUMNS as i64;
    at.clamp(0, count.saturating_sub(1) as i64) as usize
}

/// Saves `order`, shown at once; the list follows when the core answers, and an error puts the
/// old order back.
fn arrange(store: AppStore, nav: Nav, shown: Signal<Option<Vec<ConversationRef>>>, order: Vec<ConversationRef>) {
    shown.set(Some(order.clone()));
    let reply = store.call(move |m| async move { m.arrange_pins(order).await });
    nav.spawn(async move {
        if let Err(error) = reply.await {
            shown.set(None);
            store.present(error);
        }
    });
}

/// The grid over the list for `page`, or nothing when it has no pins.
pub fn grid(store: AppStore, nav: Nav, page: Rc<dyn Fn() -> Page>, compact: bool) -> impl IntoElement {
    // The order just arranged, until the list shows it.
    let arranged: Signal<Option<Vec<ConversationRef>>> = signal(None);
    let listed = computed(move || {
        let p = page();
        store
            .list(&p.source)
            .list
            .pins
            .iter()
            .filter(|s| p.kind.is_none_or(|k| s.scope == k))
            .filter(|s| !store.pending(&reference(s)).is_some_and(|c| c.is_leaving || c.is_archived.is_some()))
            .map(|s| Target::of(store, s.clone()))
            .collect::<Vec<_>>()
    });
    // The list caught up with the order arranged.
    effect(move || {
        let refs: Vec<ConversationRef> = listed.with(|l| l.iter().map(Target::reference).collect());
        if arranged.with_untracked(|a| a.as_ref() == Some(&refs)) {
            arranged.set(None);
        }
    });
    let pins = computed(move || {
        let mut targets = listed.get();
        if let Some(order) = arranged.get() {
            targets.sort_by_key(|t| order.iter().position(|r| *r == t.reference()).unwrap_or(usize::MAX));
        }
        targets
    });
    let shape = computed(move || {
        pins.with(|all| {
            all.iter()
                .map(|t| (t.reference(), t.summary.name.clone(), t.summary.avatar_seed.clone(), t.shown.is_unread))
                .collect::<Vec<_>>()
        })
    });
    let width = signal(0.0_f32);
    let dragging: Signal<Option<ConversationRef>> = signal(None);
    let p = untracked(platform);
    let face = if p == Platform::Ios { 76.0 } else { 66.0 };
    let tile_h = face + if p == Platform::Ios { 34.0 } else { 30.0 };
    view()
        .test_id("pinned")
        .role(AccessibilityRole::List)
        .label("Pinned")
        .px(px(if p == Platform::Ios { 12.0 } else { 6.0 }))
        .pt_1()
        .pb_2()
        .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
        .child(dynamic(move || {
            // Rebuilt only when what the tiles show changes, so a sync doesn't close an open menu
            // or drop a drag.
            shape.with(|_| ());
            untracked(move || {
                let all = pins.get();
                let count = all.len();
                let order: Vec<ConversationRef> = all.iter().map(Target::reference).collect();
                all.chunks(COLUMNS)
                    .enumerate()
                    .map(|(row, chunk)| {
                        let mut cells: Vec<AnyElement> = chunk
                            .iter()
                            .enumerate()
                            .map(|(col, t)| {
                                let index = row * COLUMNS + col;
                                let place = Place { index, count, order: order.clone(), face, tile_h };
                                tile(store, nav, t.clone(), place, compact, width, dragging, arranged)
                            })
                            .collect();
                        while cells.len() < COLUMNS {
                            cells.push(view().flex_1().into_element());
                        }
                        view().flex_row().children(cells).into_element()
                    })
                    .collect::<Vec<_>>()
            })
        }))
}

struct Place {
    index: usize,
    count: usize,
    order: Vec<ConversationRef>,
    face: f32,
    tile_h: f32,
}

#[allow(clippy::too_many_arguments)]
fn tile(
    store: AppStore,
    nav: Nav,
    t: Target,
    place: Place,
    compact: bool,
    width: Signal<f32>,
    dragging: Signal<Option<ConversationRef>>,
    arranged: Signal<Option<Vec<ConversationRef>>>,
) -> AnyElement {
    let p = untracked(platform);
    let summary = t.summary.clone();
    let conversation = t.reference();
    let Place { index, count, order, face, tile_h } = place;
    let room = !summary.is_dm && !summary.is_direct;
    let mut photo = avatar(summary.name.clone())
        .size(AvatarSize::Points(face))
        .kind(if room { AvatarKind::Room } else { AvatarKind::Person })
        .source(AvatarSource::of_conversation(&summary));
    if room {
        photo = photo.color(person_index(&summary.avatar_seed));
    }
    let unread = t.shown.is_unread;
    let selected_ref = conversation.clone();
    let selected = move || !compact && nav.selected.with(|s| s.as_ref() == Some(&selected_ref));
    let ring = selected.clone();
    let label = {
        let mut parts = vec![summary.name.clone(), "Pinned".into()];
        if unread {
            parts.push("Unread".into());
        }
        parts.join(", ")
    };
    let open = conversation.clone();
    let content = nsh_base::button()
        .selected(selected)
        .accessibility_label(label)
        .on_press(move || nav.open(open.clone(), compact))
        .flex_1()
        .items_center()
        .gap(px(6.0))
        .py(px(6.0))
        .rounded(px(12.0))
        .active(|s| s.opacity(0.7))
        .focus_visible(focus_ring)
        .child(
            view()
                .p(px(3.0))
                // The ring follows the photo's shape: a room's is a rounded square.
                .rounded(px(if room { face * 0.25 + 3.0 } else { face / 2.0 + 3.0 }))
                .border_2()
                .border_color(move || if ring() { color(Role::Primary) } else { color(Role::Background) })
                .moves_colors(MotionDuration::Base, Ease::Move)
                .child(photo),
        )
        .child(
            view().flex_row().items_center().gap(px(4.0)).px_1().child(unread.then(|| unread_dot(|| true))).child(
                text(summary.name.clone())
                    .typeset(if p == Platform::Ios { TextRole::Footnote } else { TextRole::Caption })
                    .text_color(tone(if unread { Role::Foreground } else { Role::MutedForeground }))
                    .number_of_lines(1),
            ),
        );
    let mut menu = actions::menu(store, nav, &t);
    let shift = {
        let order = order.clone();
        move |to: usize| arrange(store, nav, arranged, moved(&order, index, to))
    };
    let mut moves = Vec::new();
    if index > 0 {
        let shift = shift.clone();
        moves.push(MenuEntry::item(Some(Icon::ChevronLeft), "Move Left", move || shift(index - 1)));
    }
    if index + 1 < count {
        let shift = shift.clone();
        moves.push(MenuEntry::item(Some(Icon::ChevronRight), "Move Right", move || shift(index + 1)));
    }
    if !moves.is_empty() {
        moves.push(MenuEntry::Separator);
        moves.append(&mut menu);
        menu = moves;
    }
    let x = animated_value(0.0);
    let y = animated_value(0.0);
    let lifted = {
        let c = conversation.clone();
        move || dragging.with(|d| d.as_ref() == Some(&c))
    };
    let start = conversation.clone();
    let activation = if p.is_mobile() {
        // Sideways first on phones, so a swipe up or down still scrolls the list.
        PanActivation { active_offset_x: Some(px(12.0)), fail_offset_y: Some(px(12.0)), ..PanActivation::default() }
    } else {
        PanActivation { active_offset_x: Some(px(6.0)), active_offset_y: Some(px(6.0)), ..PanActivation::default() }
    };
    let dragged = view()
        .flex_1()
        .relative()
        .bind_translate_x(&x)
        .bind_translate_y(&y)
        .pan_values(Some(&x), Some(&y))
        .pan_activation(activation)
        .pan_enabled(count > 1)
        .on_pan_start(move |_: &PanEvent| dragging.set(Some(start.clone())))
        .on_pan_end(move |e: &PanEvent| {
            dragging.set(None);
            let dx = e.value_x.unwrap_or(e.translation.x.0);
            let dy = e.value_y.unwrap_or(e.translation.y.0);
            let m = untracked(motion_tokens);
            x.timing(0.0, m.ms(MotionDuration::Base), m.easing(Ease::Move));
            y.timing(0.0, m.ms(MotionDuration::Base), m.easing(Ease::Move));
            if e.cancelled {
                return;
            }
            let w = width.get_untracked() / COLUMNS as f32;
            let to = landing(index, count, dx, dy, w, tile_h);
            if to != index {
                if untracked(platform).is_mobile() {
                    haptic(Haptic::Selection);
                }
                arrange(store, nav, arranged, moved(&order, index, to));
            }
        })
        .moves_all(MotionDuration::Base, Ease::Move)
        .style_when(lifted, |s| s.scale(1.08).opacity(0.9))
        // The menu inside the drag: a pan around the trigger would take its secondary click.
        .child(context_menu(view().flex_1().child(content), menu));
    dragged.into_element()
}

#[cfg(test)]
mod tests {
    use xenia_core::{AccountId, ConversationRef};

    use super::{landing, moved};

    fn refs(n: usize) -> Vec<ConversationRef> {
        use serde::Deserialize;
        let raw = serde::de::value::StrDeserializer::<serde::de::value::Error>::new("a");
        let account = AccountId::deserialize(raw).unwrap_or_else(|_| unreachable!("a string is an account id"));
        (0..n).map(|i| ConversationRef { account_id: account.clone(), id: format!("!{i}") }).collect()
    }

    #[test]
    fn a_drag_lands_on_the_nearest_place() {
        assert_eq!(landing(0, 6, 100.0, 0.0, 100.0, 110.0), 1);
        assert_eq!(landing(0, 6, 40.0, 0.0, 100.0, 110.0), 0);
        assert_eq!(landing(1, 6, -10.0, 110.0, 100.0, 110.0), 4);
        assert_eq!(landing(4, 6, 500.0, 500.0, 100.0, 110.0), 5);
        assert_eq!(landing(2, 6, -900.0, -300.0, 100.0, 110.0), 0);
    }

    #[test]
    fn moving_a_pin_keeps_the_others_in_order() {
        let r = refs(4);
        assert_eq!(moved(&r, 0, 2), vec![r[1].clone(), r[2].clone(), r[0].clone(), r[3].clone()]);
        assert_eq!(moved(&r, 3, 0), vec![r[3].clone(), r[0].clone(), r[1].clone(), r[2].clone()]);
        assert_eq!(moved(&r, 1, 1), r);
    }
}
