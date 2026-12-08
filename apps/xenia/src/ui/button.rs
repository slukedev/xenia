//! Buttons: filled, tonal, plain, destructive, glass, and icon-only.

use nsh_core::GlassEffect;
use nsh_core::prelude::*;

use super::{Icon, IconSize, Size, focus_ring, icon, spinner, target_slop};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, cased, color, corner, metrics,
    motion_tokens, platform,
};

/// What a button does in its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum ButtonVariant {
    /// The one main action of a view, filled with the accent.
    #[default]
    Primary,
    /// Other actions: a tonal or neutral fill.
    Secondary,
    /// Toolbar and inline actions: no fill until hovered or pressed.
    Plain,
    /// An action that deletes or leaves, filled red.
    Destructive,
    /// Floating chrome over content: Liquid Glass on iOS, the tonal fill elsewhere.
    Glass,
}

impl ButtonVariant {
    fn fill(self) -> AdaptiveColor {
        match self {
            ButtonVariant::Primary => color(Role::Primary),
            ButtonVariant::Secondary => color(Role::Secondary),
            ButtonVariant::Plain => AdaptiveColor::TRANSPARENT,
            ButtonVariant::Destructive => color(Role::Destructive),
            ButtonVariant::Glass if platform() == Platform::Ios => color(Role::GlassTint),
            ButtonVariant::Glass => color(Role::Secondary),
        }
    }

    fn ink(self) -> AdaptiveColor {
        match self {
            ButtonVariant::Primary => color(Role::PrimaryForeground),
            ButtonVariant::Secondary | ButtonVariant::Glass => color(Role::SecondaryForeground),
            ButtonVariant::Destructive => color(Role::DestructiveForeground),
            ButtonVariant::Plain => match platform() {
                Platform::Ios | Platform::Android => color(Role::AccentText),
                _ => color(Role::Foreground),
            },
        }
    }

    /// The fill under the pointer: filled buttons dim instead.
    fn hover(self) -> AdaptiveColor {
        match self {
            ButtonVariant::Plain => color(Role::Hover),
            ButtonVariant::Secondary | ButtonVariant::Glass => color(Role::Accent),
            _ => self.fill(),
        }
    }

    fn pressed(self) -> AdaptiveColor {
        match self {
            ButtonVariant::Plain | ButtonVariant::Secondary | ButtonVariant::Glass => color(Role::Pressed),
            _ => self.fill(),
        }
    }

    fn filled(self) -> bool {
        matches!(self, ButtonVariant::Primary | ButtonVariant::Destructive)
    }
}

/// The props of [`Button`].
#[derive(Clone, PartialEq, Props)]
pub struct ButtonProps {
    /// The label: one to three words. `None` makes an icon button, which needs
    /// `accessibility_label`.
    pub label: Prop<Option<SharedString>>,
    /// The leading icon, or the only one.
    pub icon: Prop<Option<Icon>>,
    #[prop(default)]
    pub variant: Prop<ButtonVariant>,
    #[prop(default)]
    pub control_size: Prop<Size>,
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// Its action runs: a spinner takes the icon's place and presses are refused.
    #[prop(default)]
    pub loading: Prop<bool>,
    /// What screen readers say when the label is not enough (icon buttons).
    pub accessibility_label: Prop<Option<SharedString>>,
}

/// The events of a [`Button`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum ButtonEvent {
    Press,
}

/// A button in the dialect's shape, with hover, press, focus, disabled and loading states.
#[component]
pub fn Button(props: ButtonProps, cx: Scope<ButtonEvent>) -> impl IntoElement {
    let p = untracked(platform);
    let icon_only = untracked(|| props.label.get().is_none());
    let size = props.control_size.get_untracked();
    let glass = p == Platform::Ios && props.variant.get_untracked() == ButtonVariant::Glass;
    let height = move || metrics().control[props.control_size.get().index()];
    let press = untracked(motion_tokens).press_scale(icon_only);
    let role = match size {
        Size::Small => TextRole::Subhead,
        Size::Regular => TextRole::Body,
        Size::Large => TextRole::Headline,
    };
    let weight = match p {
        Platform::Ios | Platform::MacOs if !props.variant.get_untracked().filled() => FontWeight::NORMAL,
        _ => FontWeight::MEDIUM,
    };
    let leading = move || {
        when(move || props.loading.get(), move || spinner(IconSize::Inline))
            .otherwise(move || props.icon.get().map(|glyph| icon(glyph, IconSize::Inline)))
    };
    nsh_base::button()
        .disabled(move || props.disabled.get() || props.loading.get())
        .busy(props.loading)
        .accessibility_label(move || props.accessibility_label.get().or(shown_label(&props.label)))
        .hit_slop(move || target_slop(height()))
        .on_press(move || cx.emit(ButtonEvent::Press))
        .flex_row()
        .items_center()
        .justify_center()
        .gap_2()
        .flex_shrink_0()
        .h(move || px(height()))
        .min_w(move || px(height()))
        .px(move || {
            if icon_only {
                px(0.0)
            } else {
                px(match props.control_size.get() {
                    Size::Small => 12.0,
                    Size::Regular => 16.0,
                    Size::Large => 24.0,
                })
            }
        })
        .rounded(corner(RadiusRole::Control))
        .bg(move || props.variant.get().fill())
        .text_color(move || props.variant.get().ink())
        .when(glass, |b| b.glass_effect(GlassEffect::Regular))
        .when(p == Platform::Windows, |b| {
            b.border_1().border_color(move || match props.variant.get() {
                ButtonVariant::Secondary => color(Role::Border),
                _ => AdaptiveColor::TRANSPARENT,
            })
        })
        .moves_all(MotionDuration::Fast, Ease::Move)
        .hover(move |s| {
            s.bg(move || props.variant.get().hover())
                .opacity(move || if props.variant.get().filled() { 0.9_f32 } else { 1.0_f32 })
        })
        .active(move |s| {
            s.bg(move || props.variant.get().pressed())
                .opacity(move || if props.variant.get().filled() { 0.8_f32 } else { 1.0_f32 })
                .scale(press)
        })
        .disabled_style(|s| s.opacity(0.4))
        .style_when(props.loading, |s| s.opacity(0.7))
        .focus_visible(focus_ring)
        .child(leading())
        .child(when(
            move || props.label.get().is_some(),
            move || {
                text(move || shown_label(&props.label).unwrap_or_default())
                    .typeset_weight(role, weight)
                    .number_of_lines(1)
            },
        ))
}

/// The label as the platform cases a button's words.
fn shown_label(label: &Prop<Option<SharedString>>) -> Option<SharedString> {
    label.get().map(|l| cased(&l).into())
}

/// An icon-only button: plain, with the dialect's minimum target, named for screen readers.
pub fn icon_button(glyph: Icon, label: impl Into<SharedString>) -> ButtonElement {
    button().icon(glyph).variant(ButtonVariant::Plain).accessibility_label(label.into())
}
