//! A search field with suggestions under it: the Mac's toolbar field and its popover, Windows'
//! AutoSuggestBox and its flyout, a tablet list's field. Typing opens the suggestions; the arrow
//! keys walk them while the field keeps the keyboard, Return chooses, Escape closes and clears.

use std::rc::Rc;

use nsh_core::overlay::Align;
use nsh_core::prelude::*;

use super::{SearchKeys, focus_ring, search_field_with};
use crate::theme::{
    Ease, MotionDuration, Moves, RadiusRole, Role, TextRole, Typeset, corner, enter_motion, motion_tokens, platform,
    tone,
};

/// Where the field sits, which sets its width and the suggestions' shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestLook {
    /// The Mac's toolbar: a compact field, suggestions in a popover wider than it.
    Toolbar,
    /// Windows' title bar: an AutoSuggestBox, its flyout as wide as the box, the highlighted row
    /// marked with the accent pill.
    TitleBar,
    /// Over a list (tablets): the field fills the column, suggestions as wide as it.
    Field,
}

/// A suggestion: what choosing it gives back, and its name for screen readers.
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestItem {
    pub id: SharedString,
    pub label: SharedString,
}

/// Suggestions under a heading.
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestSection {
    pub title: SharedString,
    pub items: Vec<SuggestItem>,
}

/// What the field shows and does. The caller owns the query and the suggestions.
pub struct Suggest {
    pub query: Rc<dyn Fn() -> String>,
    pub on_query: Rc<dyn Fn(String)>,
    /// The suggestions now (read in a binding).
    pub sections: Rc<dyn Fn() -> Vec<SuggestSection>>,
    /// A suggestion's content, by id.
    pub render: Rc<dyn Fn(&str) -> AnyElement>,
    pub on_choose: Rc<dyn Fn(&str)>,
    /// Under the suggestions: searching, nothing found.
    pub status: Option<Rc<dyn Fn() -> AnyElement>>,
    /// Focuses the field (a shortcut asks).
    pub field: ElementRef,
}

/// The ids in order, for the arrow keys.
pub fn suggestion_order(sections: &[SuggestSection]) -> Vec<SharedString> {
    sections.iter().flat_map(|s| s.items.iter().map(|i| i.id.clone())).collect()
}

/// The id `step` places from `current` in `order`, stopping at the ends; the first without one.
pub fn step_highlight(order: &[SharedString], current: Option<&SharedString>, step: isize) -> Option<SharedString> {
    if order.is_empty() {
        return None;
    }
    let at = current.and_then(|c| order.iter().position(|id| id == c));
    let next = match at {
        Some(i) => (i as isize + step).clamp(0, order.len() as isize - 1) as usize,
        None if step < 0 => order.len() - 1,
        None => 0,
    };
    order.get(next).cloned()
}

/// The search field with its suggestions.
pub fn suggest_field(look: SuggestLook, s: Suggest) -> impl IntoElement {
    let open = signal(false);
    let highlight = signal(None::<SharedString>);
    let sections = s.sections.clone();
    let found = computed(move || sections());
    let order = computed(move || found.with(|f| suggestion_order(f)));
    // A new list keeps the highlighted row when it is still there, else the first.
    effect(move || {
        let ids = order.get();
        let kept = untracked(|| highlight.get()).filter(|h| ids.contains(h));
        highlight.set(kept.or_else(|| ids.first().cloned()));
    });
    let query = s.query.clone();
    effect(move || {
        let typed = !query().trim().is_empty();
        untracked(|| open.set(typed));
    });
    let width = signal(0.0_f32);
    let anchor = element_ref();
    let choose = {
        let on_choose = s.on_choose.clone();
        let on_query = s.on_query.clone();
        Rc::new(move |id: SharedString| {
            open.set(false);
            on_query(String::new());
            on_choose(id.as_str());
        })
    };
    let close = {
        let on_query = s.on_query.clone();
        let field = s.field;
        Rc::new(move || {
            open.set(false);
            on_query(String::new());
            field.blur();
        })
    };
    // The arrows and Escape are bound while the field has the keyboard, ahead of the list's own
    // arrows and the window's Escape.
    let focused = signal(false);
    anchor.on_focus_in(move || focused.set(true));
    anchor.on_focus_out(move || focused.set(false));
    let bind_keys = {
        let close = close.clone();
        move || {
            let editing = || KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() };
            for (key, step) in [("down", 1), ("up", -1)] {
                on_key_with(key, editing(), move |_| {
                    open.set(true);
                    let next = order.with_untracked(|o| step_highlight(o, highlight.get_untracked().as_ref(), step));
                    highlight.set(next);
                });
            }
            let close = close.clone();
            on_key_with("escape", editing(), move |_| close());
            view()
        }
    };
    let on_submit: Rc<dyn Fn()> = {
        let choose = choose.clone();
        Rc::new(move || {
            if let Some(id) = highlight.get_untracked().filter(|_| open.get_untracked()) {
                choose(id);
            }
        })
    };
    let keys = SearchKeys { field: Some(s.field), on_key: None, on_submit: Some(on_submit) };
    let on_query = s.on_query.clone();
    let query = s.query.clone();
    let field = search_field_with("Search", move || query(), move |q| on_query(q), keys);
    let field_width = match look {
        SuggestLook::Toolbar => Some(220.0),
        SuggestLook::TitleBar => Some(380.0),
        SuggestLook::Field => None,
    };
    let popup_width = move || match look {
        SuggestLook::Toolbar => 360.0,
        _ => width.get().max(280.0),
    };
    let render = s.render.clone();
    let status = s.status.clone();
    let rows = move || {
        let render = render.clone();
        let choose = choose.clone();
        dynamic(move || {
            let sections = found.get();
            let render = render.clone();
            let choose = choose.clone();
            untracked(move || {
                sections
                    .into_iter()
                    .map(|section| {
                        let render = render.clone();
                        let choose = choose.clone();
                        view()
                            .pb_1()
                            .child(
                                text(section.title.clone())
                                    .typeset_weight(TextRole::Footnote, FontWeight::SEMIBOLD)
                                    .text_color(tone(Role::MutedForeground))
                                    .px_3()
                                    .pt_2()
                                    .pb_1()
                                    .role(AccessibilityRole::Header),
                            )
                            .children(section.items.into_iter().map(move |item| {
                                let id = item.id.clone();
                                let choose = choose.clone();
                                suggestion_row(look, item, highlight, render(id.as_str()), move || choose(id.clone()))
                            }))
                            .into_element()
                    })
                    .collect::<Vec<_>>()
            })
        })
    };
    view()
        .when_some(field_width, |v, w| v.w(px(w)).flex_shrink(1.0).min_w(px(120.0)))
        .when(field_width.is_none(), |v| v.flex_1())
        .element_ref(&anchor)
        .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
        .child(field)
        .child(when(move || focused.get(), bind_keys))
        .child(when(
            move || open.get(),
            move || {
                let rows = rows.clone();
                let status = status.clone();
                let close = close.clone();
                let rise =
                    motion().entering(enter_motion(MotionDuration::Base, -untracked(motion_tokens).distance(0), true));
                overlay()
                    .anchor_content(&anchor)
                    .placement(Placement::Bottom)
                    .align(match look {
                        SuggestLook::Toolbar => Align::End,
                        _ => Align::Start,
                    })
                    .offset(px(6.0))
                    .margin(px(8.0))
                    .on_press_outside(move |_: &Point<Points>| open.set(false))
                    .on_cancel(move || close())
                    .child(
                        view()
                            .bind_motion(&rise)
                            .w(move || px(popup_width()))
                            .p_1()
                            .rounded(corner(RadiusRole::Popup))
                            .bg(tone(Role::Popover))
                            .text_color(tone(Role::PopoverForeground))
                            .border_1()
                            .border_color(tone(Role::Border))
                            .shadow_xl()
                            .test_id("suggestions")
                            .role(AccessibilityRole::List)
                            .label("Suggestions")
                            .child(scroll().max_h(px(440.0)).child(view().child(rows())))
                            .child(status.map(|s| s())),
                    )
            },
        ))
}

/// One suggestion: its content, the highlight fill (and Windows' accent pill) while the keys or
/// the pointer are on it.
fn suggestion_row(
    look: SuggestLook,
    item: SuggestItem,
    highlight: Signal<Option<SharedString>>,
    content: AnyElement,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let p = untracked(platform);
    let id = item.id.clone();
    let lit = {
        let id = id.clone();
        move || highlight.with(|h| h.as_ref() == Some(&id))
    };
    let pill = look == SuggestLook::TitleBar;
    // The Mac and tablets fill the highlighted row with the selection; Windows marks it subtly,
    // the accent pill saying which.
    let filled = !pill;
    let hovered = id.clone();
    let shown = lit.clone();
    nsh_base::button()
        .accessibility_label(item.label.clone())
        .selected(lit.clone())
        .on_press(on_press)
        .on_mouse_enter(move |_: &MouseEvent| highlight.set(Some(hovered.clone())))
        .focusable(false)
        .relative()
        .flex_row()
        .items_center()
        .min_h(px(if p.is_mobile() { 52.0 } else { 40.0 }))
        .px_2()
        .py(px(5.0))
        .rounded(corner(RadiusRole::Row))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .style_when(lit, move |s| {
            if filled {
                s.bg(tone(Role::Selection)).text_color(tone(Role::SelectionForeground))
            } else {
                s.bg(tone(Role::Hover))
            }
        })
        .focus_visible(focus_ring)
        .child(pill.then(|| {
            view()
                .absolute()
                .left(px(0.0))
                .w(px(3.0))
                .h(px(16.0))
                .rounded_full()
                .bg(tone(Role::Primary))
                .style_when(move || !shown(), |s| s.opacity(0.0).scale(0.5))
                .moves_all(MotionDuration::Base, Ease::Move)
        }))
        .child(view().flex_1().min_w(px(0.0)).child(content))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<SharedString> {
        names.iter().map(|n| SharedString::from(n.to_string())).collect()
    }

    #[test]
    fn the_arrows_walk_the_suggestions_and_stop_at_the_ends() {
        let order = ids(&["a", "b", "c"]);
        assert_eq!(step_highlight(&order, None, 1).as_deref(), Some("a"));
        assert_eq!(step_highlight(&order, None, -1).as_deref(), Some("c"));
        let b = SharedString::from("b");
        assert_eq!(step_highlight(&order, Some(&b), 1).as_deref(), Some("c"));
        let c = SharedString::from("c");
        assert_eq!(step_highlight(&order, Some(&c), 1).as_deref(), Some("c"));
        let a = SharedString::from("a");
        assert_eq!(step_highlight(&order, Some(&a), -1).as_deref(), Some("a"));
        assert_eq!(step_highlight(&[], Some(&a), 1), None);
    }

    #[test]
    fn the_order_runs_through_the_sections() {
        let item = |id: &str| SuggestItem { id: id.to_string().into(), label: id.to_string().into() };
        let sections = vec![
            SuggestSection { title: "Conversations".into(), items: vec![item("x"), item("y")] },
            SuggestSection { title: "Messages".into(), items: vec![item("z")] },
        ];
        assert_eq!(suggestion_order(&sections), ids(&["x", "y", "z"]));
    }
}
