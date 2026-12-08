//! Managing the account's devices: renaming and signing them out (asking for the password where
//! the server wants it), verifying this one with the recovery key, and resetting encryption when
//! nothing else can verify it.

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{AccountId, XeniaError};

use super::recovery_key_group;
use crate::engine::{ActionError, AppStore};
use crate::screens::accounts::copy;
use crate::theme::{Role, TextRole, Typeset, cased, metrics, platform, tone};
use crate::ui::{
    ButtonVariant, FieldContent, Footer, Icon, IconSize, Size, button, confirm, content_row, dialog_action,
    dialog_card, group, hero, hero_tile, icon, settings_page, status_line, text_field,
};

/// What a one-field dialog asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub title: SharedString,
    pub message: Option<SharedString>,
    pub field: SharedString,
    pub initial: String,
    pub masked: bool,
    pub code: bool,
    pub action: SharedString,
    pub destructive: bool,
}

impl Ask {
    pub fn new(
        title: impl Into<SharedString>,
        field: impl Into<SharedString>,
        action: impl Into<SharedString>,
    ) -> Self {
        Self {
            title: cased(&title.into()).into(),
            message: None,
            field: cased(&field.into()).into(),
            initial: String::new(),
            masked: false,
            code: false,
            action: action.into(),
            destructive: false,
        }
    }

    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn initial(mut self, value: impl Into<String>) -> Self {
        self.initial = value.into();
        self
    }

    pub fn password(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn code(mut self) -> Self {
        self.code = true;
        self.masked = true;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}

/// One field in a dialog, open while `ask` holds one. The dialog stays while `working` holds
/// (its action shows a spinner) and shows `error` under the field; `submit` gets the text.
pub fn ask_dialog(
    ask: Signal<Option<Ask>>,
    working: Signal<bool>,
    error: Signal<Option<SharedString>>,
    submit: Rc<dyn Fn(String)>,
) -> impl IntoElement {
    when(
        move || ask.with(Option::is_some),
        move || {
            let Some(a) = untracked(|| ask.get()) else { return view().into_element() };
            let value = signal(a.initial.clone());
            let cancel = move || {
                if !untracked(|| working.get()) {
                    error.set(None);
                    ask.set(None);
                }
            };
            let go = {
                let submit = submit.clone();
                Rc::new(move || {
                    let typed = untracked(|| value.get());
                    if typed.trim().is_empty() || untracked(|| working.get()) {
                        return;
                    }
                    submit(typed);
                })
            };
            let on_enter = go.clone();
            let mut field = text_field(a.field.clone()).masked(a.masked).disabled(move || working.get());
            if a.code {
                field = field.content(FieldContent::Code);
            }
            let body = view()
                .gap_3()
                .child(
                    a.message.clone().map(|m| text(m).typeset(TextRole::Body).text_color(tone(Role::MutedForeground))),
                )
                .child(field.bind(move || value.get(), move |t| value.set(t), move |_| on_enter()))
                .child(when(
                    move || error.with(Option::is_some),
                    move || {
                        status_line(Icon::WarningCircle, Role::Destructive, move || error.get().unwrap_or_default())
                    },
                ));
            let action = button()
                .label(a.action.clone())
                .variant(if a.destructive { ButtonVariant::Destructive } else { ButtonVariant::Primary })
                .disabled(move || value.with(|v| v.trim().is_empty()))
                .loading(working)
                .on_press(move || go())
                .into_element();
            dialog_card(
                a.title.clone(),
                body,
                vec![dialog_action("Cancel", ButtonVariant::Secondary, cancel), action],
                cancel,
            )
            .into_element()
        },
    )
}

/// Signs `devices` out: first without a password, then asking for it if the server wants it.
/// `asked` holds the password dialog; `done` runs once they're gone.
pub struct SignOut {
    pub store: AppStore,
    pub account: AccountId,
    pub ask: Signal<Option<Ask>>,
    pub working: Signal<bool>,
    pub error: Signal<Option<SharedString>>,
    pub pending: Stored<Vec<String>>,
    /// The page's owner: a confirmation or sheet that starts the sign-out closes first.
    pub owner: Owner,
    pub done: Rc<dyn Fn()>,
}

impl SignOut {
    /// After the person confirmed.
    pub fn start(self: &Rc<Self>, devices: Vec<String>) {
        self.pending.replace(devices);
        self.attempt(None);
    }

    pub fn attempt(self: &Rc<Self>, password: Option<String>) {
        let devices = self.pending.with(|d| d.clone());
        if devices.is_empty() {
            return;
        }
        self.working.set(true);
        self.error.set(None);
        let reply = self.store.sign_out_sessions(self.account.clone(), devices.clone(), password.clone());
        let this = self.clone();
        crate::engine::spawn_in(self.owner, async move {
            let answer = reply.await;
            this.working.set(false);
            match answer {
                Ok(()) => {
                    this.ask.set(None);
                    this.pending.replace(Vec::new());
                    if untracked(platform).is_mobile() {
                        haptic(Haptic::Notification(HapticNotification::Success));
                    }
                    (this.done)();
                }
                Err(ActionError::Core(XeniaError::PasswordRequired)) => {
                    let message = if devices.len() == 1 {
                        "Enter your password to sign out this device.".to_owned()
                    } else {
                        format!("Enter your password. Only this {} stays signed in.", copy::device_kind())
                    };
                    if password.is_some() {
                        this.error.set(Some("Enter your password, then try again.".into()));
                    }
                    this.ask.set(Some(
                        Ask::new("Password Required", "Password", "Sign Out").message(message).password().destructive(),
                    ));
                }
                Err(e) => {
                    let message: SharedString = copy::error(&e).into();
                    if untracked(|| this.ask.with(Option::is_some)) {
                        this.error.set(Some(message));
                    } else {
                        crate::ui::show_toast(message, Some(Icon::WarningCircle), None);
                    }
                }
            }
        });
    }
}

/// "Sign Out of “Pixel”?" then the sign-out.
pub fn confirm_sign_out(sign_out: Rc<SignOut>, devices: Vec<String>, name: Option<String>) {
    spawn(async move {
        let (title, action) = match &name {
            Some(name) => (format!("Sign Out of \u{201c}{name}\u{201d}?"), "Sign Out".to_owned()),
            None if devices.len() == 1 => ("Sign Out of 1 Other Device?".to_owned(), "Sign Out 1 Device".to_owned()),
            None => {
                (format!("Sign Out of {} Other Devices?", devices.len()), format!("Sign Out {} Devices", devices.len()))
            }
        };
        let message = "Its messages stop arriving there, and it needs signing in again.";
        if confirm(title, message, action).await {
            sign_out.start(devices);
        }
    });
}

// MARK: Reset encryption

/// The way out when this device can't be verified: new encryption keys make it the verified
/// one. What's lost is said first; the password and a confirmation come before it happens.
pub fn reset_encryption_view(store: AppStore, account: AccountId, close: Rc<dyn Fn()>) -> impl IntoElement {
    let password = signal(String::new());
    let working = signal(false);
    let failed = signal(None::<SharedString>);
    let new_key = signal(None::<String>);
    let run = Rc::new(move || {
        if untracked(|| working.get() || password.with(String::is_empty)) {
            return;
        }
        let account = account.clone();
        spawn(async move {
            if !confirm(cased("Reset Encryption?"), "This can\u{2019}t be undone.", "Reset Encryption").await {
                return;
            }
            working.set(true);
            failed.set(None);
            let typed = untracked(|| password.get());
            let answer = store.reset_encryption(account, typed).await;
            working.set(false);
            match answer {
                Ok(key) => {
                    password.set(String::new());
                    new_key.set(Some(key));
                    if untracked(platform).is_mobile() {
                        haptic(Haptic::Notification(HapticNotification::Success));
                    }
                }
                Err(e) => failed.set(Some(copy::error(&e).into())),
            }
        });
    });
    let subtitle: Footer = Rc::new(move || {
        if new_key.with(Option::is_some) {
            "Save your new recovery key.".into()
        } else {
            "Only if you can\u{2019}t verify another way.".into()
        }
    });
    let fact = |glyph: Icon, words: String| {
        content_row(
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .child(view().text_color(tone(Role::MutedForeground)).child(icon(glyph, IconSize::Inline)))
                .child(text(words).typeset(TextRole::Body).flex_1()),
        )
    };
    let shown_key = signal(None::<String>);
    effect(move || shown_key.set(new_key.get()));
    // The key's own "I've Saved My Key" closes the page.
    let close_after = close.clone();
    effect(move || {
        if new_key.with_untracked(Option::is_some) && shown_key.with(Option::is_none) {
            untracked(|| close_after());
        }
    });
    let body = dynamic(move || {
        if let Some(key) = new_key.get() {
            return untracked(|| recovery_key_group(key, shown_key).into_element());
        }
        let run = run.clone();
        let submit = run.clone();
        let close = close.clone();
        untracked(|| {
            view()
                .gap_6()
                .child(group(
                    Some("What Happens".into()),
                    None,
                    vec![
                        fact(
                            Icon::Verified,
                            format!("This {} gets new keys and becomes verified.", copy::device_kind()),
                        ),
                        fact(Icon::Chats, "Your other devices will need verifying again.".to_owned()),
                        fact(Icon::Lock, "Messages only in your old backup can\u{2019}t be read.".to_owned()),
                    ],
                ))
                .child(group(
                    None,
                    None,
                    vec![content_row(
                        text_field(cased("Account Password")).masked(true).disabled(move || working.get()).bind(
                            move || password.get(),
                            move |t| password.set(t),
                            move |_| submit(),
                        ),
                    )],
                ))
                .child(
                    view()
                        .gap_2()
                        .px(px(untracked(metrics).margin))
                        .child(
                            button()
                                .label("Reset Encryption\u{2026}")
                                .variant(ButtonVariant::Destructive)
                                .control_size(Size::Large)
                                .disabled(move || password.with(String::is_empty))
                                .loading(working)
                                .on_press(move || run())
                                .w_full(),
                        )
                        .child(
                            button()
                                .label("Cancel")
                                .variant(ButtonVariant::Plain)
                                .disabled(move || working.get())
                                .on_press(move || close())
                                .w_full(),
                        ),
                )
                .into_element()
        })
    });
    view().flex_1().test_id("reset-encryption").child(settings_page(vec![
        hero(
            hero_tile(
                move || if new_key.with(Option::is_some) { Icon::Verified } else { Icon::Retry },
                move || if new_key.with(Option::is_some) { Role::Success } else { Role::Warning },
            ),
            move || cased(if new_key.with(Option::is_some) { "Encryption Reset" } else { "Reset Encryption" }).into(),
            Some(subtitle),
        ),
        body.into_element(),
        when(
            move || failed.with(Option::is_some),
            move || {
                view().px(px(untracked(metrics).margin)).child(status_line(
                    Icon::WarningCircle,
                    Role::Destructive,
                    move || failed.get().unwrap_or_default(),
                ))
            },
        )
        .into_element(),
    ]))
}
