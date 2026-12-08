//! List rows, grouped sections and dividers.

use std::rc::Rc;

use nsh_core::PanActivation;
use nsh_core::prelude::*;

use super::{Icon, IconSize, disclosure, focus_ring, icon};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, cased, color, corner, metrics,
    motion_tokens, platform, tone,
};

/// An action a row reveals when swiped (phones), also offered in its context menu.
#[derive(Clone)]
pub struct SwipeAction {
    pub icon: Icon,
    pub label: SharedString,
    /// The action's fill: `Destructive`, `Primary`, `Warning`, `MutedForeground`.
    pub tone: Role,
    pub run: Rc<dyn Fn()>,
}

impl SwipeAction {
    pub fn new(icon: Icon, label: impl Into<SharedString>, tone: Role, run: impl Fn() + 'static) -> Self {
        Self { icon, label: label.into(), tone, run: Rc::new(run) }
    }
}

type Flag = Rc<dyn Fn() -> bool>;

/// A list row: leading slot, title and subtitle, detail, trailing slot, disclosure chevron.
pub struct ListRow {
    title: Rc<dyn Fn() -> SharedString>,
    subtitle: Option<Rc<dyn Fn() -> SharedString>>,
    detail: Option<SharedString>,
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    chevron: bool,
    destructive: bool,
    action: bool,
    selected: Option<Flag>,
    on_press: Option<Rc<dyn Fn()>>,
    surface: Role,
    swipe_leading: Vec<SwipeAction>,
    swipe_trailing: Vec<SwipeAction>,
    test_id: Option<&'static str>,
}

/// A row titled `title` (a value or a binding).
pub fn list_row(title: impl Fn() -> SharedString + 'static) -> ListRow {
    ListRow {
        title: Rc::new(title),
        subtitle: None,
        detail: None,
        leading: None,
        trailing: None,
        chevron: false,
        destructive: false,
        action: false,
        selected: None,
        on_press: None,
        surface: Role::Background,
        swipe_leading: Vec::new(),
        swipe_trailing: Vec::new(),
        test_id: None,
    }
}

/// A row's fixed title: copy, written in title case and set as the platform cases it, or data (a
/// name, an address) shown as written.
pub enum RowTitle {
    Copy(&'static str),
    Written(SharedString),
}

impl From<&'static str> for RowTitle {
    fn from(copy: &'static str) -> Self {
        RowTitle::Copy(copy)
    }
}

impl From<String> for RowTitle {
    fn from(written: String) -> Self {
        RowTitle::Written(written.into())
    }
}

impl From<SharedString> for RowTitle {
    fn from(written: SharedString) -> Self {
        RowTitle::Written(written)
    }
}

impl RowTitle {
    /// The words as the drawn platform sets them. Read in a binding, it follows the platform.
    pub fn shown(&self) -> SharedString {
        match self {
            RowTitle::Copy(copy) => cased(copy).into(),
            RowTitle::Written(title) => title.clone(),
        }
    }
}

/// A row with a fixed title: copy (a `&'static str`) is cased for the platform, a `String` is
/// shown as written.
pub fn row(title: impl Into<RowTitle>) -> ListRow {
    let title = title.into();
    list_row(move || title.shown())
}

impl ListRow {
    /// A second line, muted.
    pub fn subtitle(mut self, subtitle: impl Fn() -> SharedString + 'static) -> Self {
        self.subtitle = Some(Rc::new(subtitle));
        self
    }

    /// A value at the end, muted (a setting's current choice).
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// An avatar or icon before the text.
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_element());
        self
    }

    /// A control or badge at the end.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_element());
        self
    }

    /// Shows the disclosure chevron: the row opens something deeper.
    pub fn chevron(mut self) -> Self {
        self.chevron = true;
        self
    }

    /// The title in the destructive color (Sign out, Delete).
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    /// The title in the accent, as an action row reads on Apple platforms (Add Account).
    pub fn action(mut self) -> Self {
        self.action = true;
        self
    }

    /// The row is the current selection while `selected` holds.
    pub fn selected(mut self, selected: impl Fn() -> bool + 'static) -> Self {
        self.selected = Some(Rc::new(selected));
        self
    }

    /// Makes the row a button.
    pub fn on_press(mut self, on_press: impl Fn() + 'static) -> Self {
        self.on_press = Some(Rc::new(on_press));
        self
    }

    /// The fill under the row (`Card` inside a grouped section).
    pub fn surface(mut self, surface: Role) -> Self {
        self.surface = surface;
        self
    }

    /// Actions a swipe reveals on phones: `leading` from the start edge, `trailing` from the end.
    pub fn swipe(mut self, leading: Vec<SwipeAction>, trailing: Vec<SwipeAction>) -> Self {
        self.swipe_leading = leading;
        self.swipe_trailing = trailing;
        self
    }

    /// The id UI tests find the row by.
    pub fn test_id(mut self, id: &'static str) -> Self {
        self.test_id = Some(id);
        self
    }
}

impl IntoElement for ListRow {
    fn into_element(mut self) -> AnyElement {
        let p = untracked(platform);
        let swipes = p.is_mobile() && !(self.swipe_leading.is_empty() && self.swipe_trailing.is_empty());
        let leading_actions = self.swipe_leading.clone();
        let trailing_actions = self.swipe_trailing.clone();
        let surface = self.surface;
        let selected = self.selected.clone();
        let is_selected = move || selected.as_ref().is_some_and(|s| s());
        // iOS insets the hairline above a row in a group to its text: a row with a leading icon
        // or photo covers the part of the group's hairline that runs under it.
        let covers = p == Platform::Ios && surface == Role::Card && self.leading.is_some();
        let text_x = signal(0.0_f32);
        let content = row_content(&mut self, p, Rc::new(is_selected.clone()), covers.then_some(text_x));
        let windows_pill = p == Platform::Windows && self.selected.is_some();
        let title = self.title.clone();
        let base = nsh_base::button()
            .selected(is_selected.clone())
            .accessibility_label(move || Some(title()))
            .disabled(self.on_press.is_none())
            .on_press({
                let press = self.on_press.clone();
                move || {
                    if let Some(press) = &press {
                        press();
                    }
                }
            })
            .relative()
            .flex_row()
            .items_center()
            .min_h(move || px(metrics().row))
            .when(!p.is_mobile(), |b| b.mx(px(6.0)))
            .rounded(corner(RadiusRole::Row))
            .bg(tone(surface))
            .moves_colors(MotionDuration::Instant, Ease::Move)
            .when(!p.is_mobile(), |b| b.hover(|s| s.bg(tone(Role::Hover))))
            .active(|s| s.bg(tone(Role::Pressed)))
            .selected_style(|s| s.bg(tone(Role::Selection)).text_color(tone(Role::SelectionForeground)))
            .disabled_style(|s| s.opacity(1.0))
            .focus_visible(focus_ring)
            .when_some(self.test_id, |b, id| b.test_id(id))
            .child(windows_pill.then(|| {
                view()
                    .absolute()
                    .left(px(0.0))
                    .w(px(3.0))
                    .h(px(16.0))
                    .rounded_full()
                    .bg(tone(Role::Primary))
                    .style_when(move || !is_selected(), |s| s.opacity(0.0))
                    .moves_all(MotionDuration::Base, Ease::Move)
            }))
            .child(covers.then(|| {
                view()
                    .absolute()
                    .top(px(-1.0))
                    .left(px(0.0))
                    .h(px(1.0))
                    .w(move || px(text_x.get()))
                    .bg(tone(surface))
                    .accessibility_elements_hidden(true)
            }))
            .child(content);
        if !swipes {
            return base.into_element();
        }
        swipeable(base, leading_actions, trailing_actions)
    }
}

fn row_content(
    row: &mut ListRow,
    p: Platform,
    selected: Rc<dyn Fn() -> bool>,
    text_x: Option<Signal<f32>>,
) -> impl IntoElement + use<> {
    let title = row.title.clone();
    // The Mac's selection is a solid accent: what's quiet beside the title goes light on it too.
    let secondary = move || {
        if p == Platform::MacOs && selected() {
            color(Role::SelectionForeground).opacity(0.8)
        } else {
            color(Role::MutedForeground)
        }
    };
    let destructive = row.destructive;
    let action = row.action;
    let margin = untracked(metrics).margin;
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .gap_3()
        .px(px(if p.is_mobile() { margin } else { 8.0 }))
        .py_2()
        .min_w(px(0.0))
        .child(row.leading.take())
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .when_some(text_x, |v, x| v.on_layout(move |b: &Bounds<Points>| x.set(b.origin.x.0)))
                .child(
                    text(move || title())
                        .typeset(TextRole::Body)
                        .number_of_lines(1)
                        .when(destructive, |t| t.text_color(tone(Role::Destructive)))
                        .when(action && !destructive, |t| t.text_color(tone(Role::AccentText))),
                )
                .child(row.subtitle.clone().map(|subtitle| {
                    let secondary = secondary.clone();
                    text(move || subtitle()).typeset(TextRole::Subhead).text_color(secondary).number_of_lines(2)
                })),
        )
        .child(row.detail.clone().map(|detail| {
            let secondary = secondary.clone();
            text(detail).typeset(TextRole::Body).text_color(secondary).number_of_lines(1)
        }))
        .child(row.trailing.take())
        .child(
            row.chevron.then(|| view().text_color(secondary).opacity(0.6).child(icon(disclosure(), IconSize::Inline))),
        )
}

/// A row that follows a horizontal drag to reveal its actions, then springs open or closed
/// with the drag's velocity.
pub(super) fn swipeable(row: impl IntoElement, leading: Vec<SwipeAction>, trailing: Vec<SwipeAction>) -> AnyElement {
    let width = untracked(metrics).swipe_action;
    let open_leading = width * leading.len() as f32;
    let open_trailing = width * trailing.len() as f32;
    let x = animated_value(0.0);
    let settle = move |to: f32, velocity: f32| {
        let m = untracked(motion_tokens);
        match m.structure_spring() {
            Some(spring) if !m.reduced => {
                x.spring(to, Spring { velocity: Some(velocity), ..spring });
            }
            _ => {
                x.timing(to, m.ms(MotionDuration::Base), m.easing(Ease::Move));
            }
        }
    };
    let action = move |a: SwipeAction| {
        let run = a.run.clone();
        nsh_base::button()
            .accessibility_label(cased(&a.label))
            .on_press(move || {
                settle(0.0, 0.0);
                run();
            })
            .w(px(width))
            .h_full()
            .items_center()
            .justify_center()
            .gap_1()
            .bg(tone(a.tone))
            .text_color(tone(Role::PrimaryForeground))
            .active(|s| s.opacity(0.8))
            .child(icon(a.icon, IconSize::Bar))
            .child(text(move || SharedString::from(cased(&a.label))).typeset(TextRole::Caption))
    };
    view()
        .relative()
        .overflow_hidden()
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .flex_row()
                .justify_between()
                .child(view().flex_row().h_full().children(leading.into_iter().map(action)))
                .child(view().flex_row().h_full().children(trailing.into_iter().map(action))),
        )
        .child(
            view()
                .bind_translate_x(&x)
                .pan_values(Some(&x), None)
                .pan_activation(PanActivation {
                    active_offset_x: Some(px(12.0)),
                    fail_offset_y: Some(px(10.0)),
                    ..PanActivation::default()
                })
                .on_pan_end(move |e: &PanEvent| {
                    let at = e.value_x.unwrap_or(e.translation.x.0);
                    let to = if at > open_leading / 2.0 && open_leading > 0.0 {
                        open_leading
                    } else if at < -open_trailing / 2.0 && open_trailing > 0.0 {
                        -open_trailing
                    } else {
                        0.0
                    };
                    if to != 0.0 {
                        haptic(Haptic::Impact(HapticImpact::Light));
                    }
                    settle(to, e.velocity_x);
                })
                .child(row),
        )
        .into_element()
}

/// A hairline between rows, inset to the text on Apple platforms.
pub fn divider(inset: f32) -> View {
    view().h(px(1.0)).ml(px(inset)).bg(tone(Role::Separator)).opacity(0.6).accessibility_elements_hidden(true)
}

/// A grouped section: a header, rows in the dialect's group (inset card on iOS, boxed list on
/// GNOME, card on Windows, segmented list on Android) and an optional footer.
pub fn section(header: Option<SharedString>, footer: Option<SharedString>, rows: Vec<ListRow>) -> impl IntoElement {
    let p = untracked(platform);
    let margin = untracked(metrics).margin;
    let bordered = matches!(p, Platform::Windows | Platform::Gnome | Platform::MacOs);
    let android = p == Platform::Android;
    let count = rows.len();
    let inset = if p.is_apple() { margin } else { 0.0 };
    let mut children: Vec<AnyElement> = Vec::with_capacity(count * 2);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 && !android {
            children.push(divider(inset).into_element());
        }
        let r = r.surface(Role::Card);
        if android {
            // Material's segmented list: separate tiles, large outer and small inner corners.
            let first = i == 0;
            let last = i + 1 == count;
            children.push(
                view()
                    .rounded(px(4.0))
                    .when(first, |v| v.rounded_t(corner(RadiusRole::Card)))
                    .when(last, |v| v.rounded_b(corner(RadiusRole::Card)))
                    .overflow_hidden()
                    .bg(tone(Role::Card))
                    .child(r)
                    .into_element(),
            );
        } else {
            children.push(r.into_element());
        }
    }
    view()
        .gap_2()
        .px(px(margin))
        .child(header.map(|h| {
            text(h)
                .typeset_weight(
                    if p == Platform::Ios { TextRole::Footnote } else { TextRole::Subhead },
                    if p == Platform::Ios { FontWeight::NORMAL } else { FontWeight::SEMIBOLD },
                )
                .text_color(move || {
                    if platform() == Platform::Android { color(Role::AccentText) } else { color(Role::MutedForeground) }
                })
                .px(px(if p == Platform::Ios { margin } else { 4.0 }))
                .role(AccessibilityRole::Header)
        }))
        .child(
            view()
                .gap(px(if android { 2.0 } else { 0.0 }))
                .when(!android, |v| {
                    v.rounded(corner(RadiusRole::Card))
                        .overflow_hidden()
                        .bg(tone(Role::Card))
                        .py(px(if p.is_mobile() { 0.0 } else { 4.0 }))
                })
                .when(bordered, |v| v.border_1().border_color(tone(Role::Border)))
                .role(AccessibilityRole::List)
                .children(children),
        )
        .child(footer.map(|f| {
            text(f).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground)).px(px(if p == Platform::Ios {
                margin
            } else {
                4.0
            }))
        }))
}

/// The background grouped sections sit on.
pub fn grouped_background() -> impl Fn() -> AdaptiveColor + Clone + 'static {
    tone(Role::GroupedBackground)
}

#[cfg(test)]
mod tests {
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::*;
    use crate::theme::{self, Platform};
    use crate::ui::button;

    #[derive(Clone, PartialEq, Props)]
    struct HarnessProps {
        look: Prop<String>,
    }

    /// Copy written in title case beside a name, in `look`.
    #[component]
    fn CasingHarness(props: HarnessProps) -> impl IntoElement {
        let look = props.look.get_untracked();
        theme::install();
        theme::set_platform(Platform::ALL.into_iter().find(|p| p.name().eq_ignore_ascii_case(&look)));
        nsh_core::element::desktop::window().id("main").content(move || {
            view()
                .flex_1()
                .child(button().label("Add Account"))
                .child(row("Remove Account…"))
                .child(row("Use a Matrix Account"))
                .child(row(String::from("Maya Chen")))
        })
    }

    fn start(look: Platform) -> Result<Headless, String> {
        let name = look.name().to_owned();
        let root = Root::new::<CasingHarness>(move || HarnessProps { look: Prop::from(name.clone()) });
        let mut config = EngineConfig::new(root);
        config.viewport = Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:Maya Chen")?;
        Ok(app)
    }

    #[test]
    fn android_sets_buttons_and_rows_in_sentence_case_and_drops_the_ellipsis() -> Result<(), String> {
        let app = start(Platform::Android)?;
        let screen = app.screen();
        assert!(screen.shows("Add account") && screen.matches("label:Add account")?, "{:?}", screen.texts());
        assert!(screen.shows("Remove account") && !screen.shows("Remove account…"), "{:?}", screen.texts());
        assert!(screen.shows("Use a Matrix account"), "a proper noun keeps its capital: {:?}", screen.texts());
        assert!(screen.shows("Maya Chen"), "a name is shown as written");
        Ok(())
    }

    #[test]
    fn windows_sets_sentence_case_and_keeps_the_ellipsis() -> Result<(), String> {
        let app = start(Platform::Windows)?;
        let screen = app.screen();
        assert!(screen.shows("Add account") && screen.shows("Remove account…"), "{:?}", screen.texts());
        assert!(screen.shows("Use a Matrix account") && screen.shows("Maya Chen"), "{:?}", screen.texts());
        Ok(())
    }

    #[test]
    fn ios_keeps_title_case() -> Result<(), String> {
        let app = start(Platform::Ios)?;
        let screen = app.screen();
        assert!(screen.shows("Add Account") && screen.shows("Remove Account…"), "{:?}", screen.texts());
        Ok(())
    }
}
