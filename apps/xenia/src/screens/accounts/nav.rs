//! A stack of pages owned as a signal of routes: push to show, pop to go back. Native back and
//! swipe gestures pop it too (`on_dismiss`).

use std::rc::Rc;

use nsh_base::{nav_page, nav_stack};
use nsh_core::element::{NavPage, NavStack};
use nsh_core::prelude::*;

use crate::theme::{Platform, Role, platform, tone};
use crate::ui::{Icon, RowTitle, icon_button, page_header_on};

/// The routes of one stack, bottom first.
pub struct Stack<R: 'static> {
    routes: Signal<Vec<R>>,
}

impl<R> Clone for Stack<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for Stack<R> {}

impl<R: Clone + PartialEq + 'static> Stack<R> {
    pub fn new(root: R) -> Self {
        Self { routes: signal(vec![root]) }
    }

    /// Shows `route` over the others; a second press of the same push does nothing.
    pub fn push(&self, route: R) {
        self.routes.update(|r| {
            if r.last() != Some(&route) {
                r.push(route);
            }
        });
    }

    /// Back one page; the root stays.
    pub fn pop(&self) {
        self.routes.update(|r| {
            if r.len() > 1 {
                r.pop();
            }
        });
    }

    /// Back past every page on top that `leave` holds for; the root stays.
    pub fn pop_while(&self, leave: impl Fn(&R) -> bool) {
        self.routes.update(|r| {
            while r.len() > 1 && r.last().is_some_and(&leave) {
                r.pop();
            }
        });
    }

    /// Only `root` again.
    pub fn reset(&self, root: R) {
        self.routes.set(vec![root]);
    }

    pub fn depth(&self) -> usize {
        self.routes.with(Vec::len)
    }

    fn truncate(&self, len: usize) {
        self.routes.update(|r| r.truncate(len.max(1)));
    }

    /// The stack's pages, each made by `page` for its route.
    pub fn view(self, key: impl Fn(&R) -> String + 'static, page: impl Fn(R) -> NavPage + 'static) -> NavStack {
        let page = Rc::new(page);
        nav_stack().flex_1().child(each(self.routes, key, move |route, index| {
            let stack = self;
            page(route.get_untracked()).on_dismiss(move || stack.truncate(index.get_untracked()))
        }))
    }
}

/// A page titled `title` with its header: the back button when `back` is given, `trailing`
/// actions at the end. `large` shows the iOS large title.
pub fn page(
    title: impl Into<RowTitle>,
    back: Option<Rc<dyn Fn()>>,
    trailing: Vec<AnyElement>,
    large: bool,
    body: impl IntoElement,
) -> NavPage {
    page_on(Role::Background, title, back, trailing, large, body)
}

/// [`page`] for grouped pages (settings): the bar sits on the grouped background.
pub fn grouped_page(
    title: impl Into<RowTitle>,
    back: Option<Rc<dyn Fn()>>,
    trailing: Vec<AnyElement>,
    large: bool,
    body: impl IntoElement,
) -> NavPage {
    page_on(Role::GroupedBackground, title, back, trailing, large, body)
}

fn page_on(
    surface: Role,
    title: impl Into<RowTitle>,
    back: Option<Rc<dyn Fn()>>,
    trailing: Vec<AnyElement>,
    large: bool,
    body: impl IntoElement,
) -> NavPage {
    let title: SharedString = title.into().shown();
    let shown = title.clone();
    let p = untracked(platform);
    let leading: Vec<AnyElement> = back
        .map(|back| {
            let glyph = if p == Platform::Ios || p == Platform::MacOs { Icon::ChevronLeft } else { Icon::ArrowLeft };
            icon_button(glyph, "Back").on_press(move || back()).into_element()
        })
        .into_iter()
        .collect();
    nav_page()
        .title(title)
        .header(view().text_color(tone(Role::Foreground)).child(page_header_on(
            surface,
            move || shown.clone(),
            leading,
            trailing,
            large,
        )))
        .child(view().flex_1().text_color(tone(Role::Foreground)).child(body))
}
