//! Text fields and the search field.

use nsh_base::input;
use nsh_core::AutoFill;
use nsh_core::prelude::*;

use super::{Icon, IconSize, icon, icon_button};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, color, corner, metrics, platform, tone,
};

/// A labelled text field. `value` is the owner's; `on_change` reports each edit, `on_submit`
/// the return key. `error` shows under the field and marks it invalid.
pub struct TextField {
    label: SharedString,
    placeholder: Option<SharedString>,
    masked: bool,
    leading: Option<Icon>,
    error: Option<Box<dyn Fn() -> Option<SharedString>>>,
    disabled: Option<Box<dyn Fn() -> bool>>,
    content: Option<FieldContent>,
}

/// What a field holds, for the system keyboard, autofill and password managers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldContent {
    /// A sign-in name or address: no capitals or corrections, the username autofill.
    Username,
    /// The password of an existing account.
    Password,
    /// A password being made: the password manager may suggest one.
    NewPassword,
    /// A server address: the URL keyboard, no capitals or corrections.
    Url,
    /// A code or key typed exactly: no capitals or corrections, no autofill.
    Code,
}

/// A text field named `label` for screen readers and shown above the field on the desktops.
pub fn text_field(label: impl Into<SharedString>) -> TextField {
    TextField {
        label: label.into(),
        placeholder: None,
        masked: false,
        leading: None,
        error: None,
        disabled: None,
        content: None,
    }
}

impl TextField {
    /// The hint shown while it is empty.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Hides what is typed (passwords).
    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    /// An icon before the text.
    pub fn leading(mut self, glyph: Icon) -> Self {
        self.leading = Some(glyph);
        self
    }

    /// The validation message, while there is one.
    pub fn error(mut self, error: impl Fn() -> Option<SharedString> + 'static) -> Self {
        self.error = Some(Box::new(error));
        self
    }

    /// Refuses input while `disabled` holds.
    pub fn disabled(mut self, disabled: impl Fn() -> bool + 'static) -> Self {
        self.disabled = Some(Box::new(disabled));
        self
    }

    /// What the field holds: sets the keyboard, autofill and corrections.
    pub fn content(mut self, content: FieldContent) -> Self {
        self.content = Some(content);
        self
    }

    /// The field bound to `value`.
    pub fn bind(
        self,
        value: impl Fn() -> String + 'static,
        on_change: impl Fn(String) + 'static,
        on_submit: impl Fn(String) + 'static,
    ) -> impl IntoElement {
        let p = untracked(platform);
        let error: Option<std::rc::Rc<dyn Fn() -> Option<SharedString>>> = self.error.map(std::rc::Rc::from);
        let invalid = {
            let error = error.clone();
            move || error.as_ref().is_some_and(|e| e().is_some())
        };
        let disabled: Option<std::rc::Rc<dyn Fn() -> bool>> = self.disabled.map(std::rc::Rc::from);
        let is_disabled = {
            let disabled = disabled.clone();
            move || disabled.as_ref().is_some_and(|d| d())
        };
        let invalid_box = invalid.clone();
        let filled = matches!(p, Platform::Ios | Platform::Gnome);
        let label_above = !p.is_mobile();
        let field = view()
            .flex_row()
            .items_center()
            .gap_2()
            .h(move || px(metrics().field))
            .px_3()
            .rounded(corner(RadiusRole::Field))
            .bg(tone(if filled { Role::Secondary } else { Role::Background }))
            .border(px(if filled { 0.0 } else { 1.0 }))
            .border_color(move || if invalid_box() { color(Role::Destructive) } else { color(Role::Input) })
            .moves_colors(MotionDuration::Instant, Ease::Move)
            .focus_within(|s| {
                s.border_color(tone(Role::Primary))
                    .outline(px(2.0))
                    .outline_color(tone(Role::FocusOuter))
                    .outline_offset(px(if filled { 1.0 } else { -1.0 }))
            })
            .style_when(is_disabled.clone(), |s| s.opacity(0.4))
            .child(
                self.leading
                    .map(|glyph| view().text_color(tone(Role::MutedForeground)).child(icon(glyph, IconSize::Inline))),
            )
            .child(
                input()
                    .value(value)
                    .on_change(move |text: &str| on_change(text.to_owned()))
                    .on_submit(move |text: &str| on_submit(text.to_owned()))
                    .masked(self.masked)
                    .when_some(self.content, apply_content)
                    .readonly(is_disabled)
                    .placeholder(self.placeholder.unwrap_or_else(|| self.label.clone()).to_string())
                    .placeholder_color(|| nsh_core::prelude::color(theme_color(Role::MutedForeground)))
                    .caret_color(|| nsh_core::prelude::color(theme_color(Role::Primary)))
                    .label(self.label.clone())
                    .flex_1()
                    .h_full()
                    .text_color(tone(Role::Foreground))
                    .typeset(TextRole::Body),
            );
        view()
            .gap_1()
            .child(label_above.then(|| {
                text(self.label.clone())
                    .typeset_weight(TextRole::Subhead, FontWeight::MEDIUM)
                    .text_color(tone(Role::Foreground))
            }))
            .child(field)
            .child(when(invalid, move || {
                let error = error.clone();
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_color(tone(Role::Destructive))
                    .child(icon(Icon::WarningCircle, IconSize::Inline))
                    .child(
                        text(move || error.as_ref().and_then(|e| e()).unwrap_or_default())
                            .typeset(TextRole::Footnote)
                            .accessibility_live_region(|| nsh_core::LiveRegion::Polite),
                    )
            }))
    }
}

fn apply_content(field: nsh_core::element::Input, content: FieldContent) -> nsh_core::element::Input {
    let field = field.auto_capitalize(AutoCapitalize::None).auto_correct(false);
    match content {
        FieldContent::Username => field.auto_fill(AutoFill::Username),
        FieldContent::Password => field.auto_fill(AutoFill::Password),
        FieldContent::NewPassword => field.auto_fill(AutoFill::NewPassword),
        FieldContent::Url => field.keyboard_type(KeyboardType::Url).auto_fill(AutoFill::Off),
        FieldContent::Code => field.auto_fill(AutoFill::Off),
    }
}

fn theme_color(role: Role) -> AdaptiveColor {
    color(role)
}

/// What a key a search field hears does, given the key's name.
pub type KeyHandler = std::rc::Rc<dyn Fn(&str)>;

/// What a search field does with the keys beyond typing (a find bar's arrows and Return), and
/// the ref that focuses it.
#[derive(Clone, Default)]
pub struct SearchKeys {
    pub field: Option<ElementRef>,
    /// Arrow Up, Arrow Down and Escape, as the input reports them.
    pub on_key: Option<KeyHandler>,
    /// Return; the field keeps the focus.
    pub on_submit: Option<std::rc::Rc<dyn Fn()>>,
}

/// The search field: a capsule on Apple and Material, the dialect's field elsewhere, with a
/// magnifier and a clear button while it has text.
pub fn search_field(
    placeholder: impl Into<SharedString>,
    query: impl Fn() -> String + Clone + 'static,
    on_change: impl Fn(String) + Clone + 'static,
) -> impl IntoElement {
    search_field_with(placeholder, query, on_change, SearchKeys::default())
}

/// [`search_field`] with `keys`.
pub fn search_field_with(
    placeholder: impl Into<SharedString>,
    query: impl Fn() -> String + Clone + 'static,
    on_change: impl Fn(String) + Clone + 'static,
    keys: SearchKeys,
) -> impl IntoElement {
    let p = untracked(platform);
    let capsule = matches!(p, Platform::Android);
    let placeholder: SharedString = placeholder.into();
    let has_text = {
        let query = query.clone();
        move || !query().is_empty()
    };
    let clear = on_change.clone();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .h(move || {
            px(match platform() {
                Platform::Ios => 36.0,
                Platform::Android => 56.0,
                _ => metrics().field,
            })
        })
        .pl_3()
        .pr_1()
        .when(capsule, |v| v.rounded_full())
        .when(!capsule, |v| v.rounded(corner(RadiusRole::Field)))
        .bg(tone(match p {
            Platform::Android => Role::Layer,
            Platform::Windows | Platform::MacOs => Role::Background,
            _ => Role::Secondary,
        }))
        .when(matches!(p, Platform::Windows | Platform::MacOs), |v| v.border_1().border_color(tone(Role::Input)))
        .focus_within(|s| s.outline(px(2.0)).outline_color(tone(Role::FocusOuter)).outline_offset(px(1.0)))
        .role(AccessibilityRole::Search)
        .child(view().text_color(tone(Role::MutedForeground)).child(icon(Icon::Search, IconSize::Inline)))
        .child({
            let mut field = input()
                .value(query)
                .on_change(move |text: &str| on_change(text.to_owned()))
                .placeholder(placeholder.to_string())
                .placeholder_color(|| nsh_core::prelude::color(theme_color(Role::MutedForeground)))
                .caret_color(|| nsh_core::prelude::color(theme_color(Role::Primary)))
                .label(placeholder)
                .flex_1()
                .h_full()
                .text_color(tone(Role::Foreground))
                .typeset(TextRole::Body);
            if let Some(field_ref) = keys.field.as_ref() {
                field = field.element_ref(field_ref);
            }
            if let Some(on_key) = keys.on_key.clone() {
                field = field.on_key_press(move |key: &str| on_key(key));
            }
            if let Some(on_submit) = keys.on_submit.clone() {
                field = field.submit_behavior(SubmitBehavior::Submit).on_submit(move |_: &str| on_submit());
            }
            field
        })
        .child(when(has_text, move || {
            let clear = clear.clone();
            view().text_color(tone(Role::MutedForeground)).child(
                icon_button(Icon::CloseCircle, "Clear")
                    .control_size(super::Size::Small)
                    .on_press(move || clear(String::new())),
            )
        }))
}
