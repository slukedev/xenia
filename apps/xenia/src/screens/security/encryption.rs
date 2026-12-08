//! A conversation's encryption: what the lock opens (encrypted or not, with what, how the other
//! person's devices stand, the account it goes from, the switch where the network lets each
//! conversation choose) and the devices behind it, each with its fingerprint and trust. Also the
//! devices that held up a send.

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{
    AccountCapabilities, ConversationRef, EncryptionIdentity, EncryptionProtocol, EncryptionState, IdentityTrust,
};

use crate::engine::{AppStore, app_store};
use crate::screens::accounts::copy;
use crate::theme::{
    MotionDuration, Role, TextRole, Typeset, cased, cased_with, enter_motion, metrics, person_color, tone,
};
use crate::ui::{
    BadgeTone, ButtonVariant, Footer, Icon, IconSize, MenuEntry, Size, SkeletonShape, badge, button, confirm,
    content_row, group, hero, hero_tile, icon, icon_button, list_row, menu, row, skeleton, spinner, status_line,
    switch,
};

// MARK: Words

pub fn protocol_name(protocol: EncryptionProtocol) -> &'static str {
    match protocol {
        EncryptionProtocol::Megolm => "Megolm",
        EncryptionProtocol::Omemo => "OMEMO 0.3",
        EncryptionProtocol::Omemo2 => "OMEMO 2",
    }
}

pub fn trust_word(trust: IdentityTrust) -> &'static str {
    match trust {
        IdentityTrust::Verified => "Verified",
        IdentityTrust::Undecided => "Not Verified",
        IdentityTrust::Distrusted => "Not Trusted",
        IdentityTrust::NeedsDecision => "New Device",
    }
}

fn trust_tone(trust: IdentityTrust) -> BadgeTone {
    match trust {
        IdentityTrust::Verified => BadgeTone::Success,
        IdentityTrust::Undecided => BadgeTone::Neutral,
        IdentityTrust::Distrusted => BadgeTone::Danger,
        IdentityTrust::NeedsDecision => BadgeTone::Warning,
    }
}

/// "3 New Devices".
pub fn new_devices_title(count: usize) -> String {
    if count == 1 { "1 New Device".to_owned() } else { format!("{count} New Devices") }
}

/// How someone's devices stand, in one word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Summary {
    NoDevices,
    NewDevice,
    Verified,
    NotVerified,
    NotTrusted,
}

/// A new device needing a decision comes first, then whether every device still trusted is
/// verified.
pub fn summary(identities: &[EncryptionIdentity]) -> Summary {
    let shown: Vec<&EncryptionIdentity> =
        identities.iter().filter(|i| i.is_active || i.trust == IdentityTrust::NeedsDecision).collect();
    if shown.is_empty() {
        return Summary::NoDevices;
    }
    if shown.iter().any(|i| i.trust == IdentityTrust::NeedsDecision) {
        return Summary::NewDevice;
    }
    let trusted: Vec<_> = shown.iter().filter(|i| i.trust != IdentityTrust::Distrusted).collect();
    if trusted.is_empty() {
        return Summary::NotTrusted;
    }
    if trusted.iter().all(|i| i.trust == IdentityTrust::Verified) { Summary::Verified } else { Summary::NotVerified }
}

pub fn summary_word(summary: Summary) -> &'static str {
    match summary {
        Summary::NoDevices => "None",
        Summary::NewDevice => trust_word(IdentityTrust::NeedsDecision),
        Summary::Verified => trust_word(IdentityTrust::Verified),
        Summary::NotVerified => trust_word(IdentityTrust::Undecided),
        Summary::NotTrusted => trust_word(IdentityTrust::Distrusted),
    }
}

/// Groups of eight lowercase hex digits, four groups to a line, as Conversations shows them.
pub fn fingerprint_lines(fingerprint: &str) -> String {
    let digits: Vec<char> =
        fingerprint.chars().filter(char::is_ascii_hexdigit).map(|c| c.to_ascii_lowercase()).collect();
    let groups: Vec<String> = digits.chunks(8).map(|g| g.iter().collect()).collect();
    groups.chunks(4).map(|line| line.join(" ")).collect::<Vec<_>>().join("\n")
}

fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

// MARK: Arrangement

/// A conversation's devices for the screen: each other person's, in the order the core gave
/// them, then mine with this device on top. A device listed twice shows once; inactive ones
/// only while they need a decision.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Arrangement {
    pub others: Vec<(String, Vec<EncryptionIdentity>)>,
    pub this_device: Option<EncryptionIdentity>,
    pub my_others: Vec<EncryptionIdentity>,
}

impl Arrangement {
    pub fn new(identities: &[EncryptionIdentity]) -> Self {
        let mut out = Arrangement::default();
        let mut seen = std::collections::HashSet::new();
        for identity in identities {
            if !seen.insert((identity.owner.clone(), identity.device_id.clone())) {
                continue;
            }
            let shown = identity.is_active || identity.trust == IdentityTrust::NeedsDecision;
            if identity.is_mine {
                if out.this_device.is_none() {
                    out.this_device = Some(identity.clone());
                } else if shown {
                    out.my_others.push(identity.clone());
                }
                continue;
            }
            if !shown {
                continue;
            }
            match out.others.iter_mut().find(|(owner, _)| *owner == identity.owner) {
                Some((_, list)) => list.push(identity.clone()),
                None => out.others.push((identity.owner.clone(), vec![identity.clone()])),
            }
        }
        out
    }

    pub fn other_devices(&self) -> Vec<EncryptionIdentity> {
        self.others.iter().flat_map(|(_, list)| list.iter().cloned()).collect()
    }
}

// MARK: The devices and what I decided

type Loaded = Option<Result<Vec<EncryptionIdentity>, SharedString>>;

/// A conversation's devices, loaded from the core and changed through it.
#[derive(Clone)]
pub struct Devices {
    store: AppStore,
    conversation: ConversationRef,
    pub identities: Signal<Loaded>,
    working: Signal<Vec<String>>,
    pub error: Signal<Option<SharedString>>,
    /// Where its loads and changes run: a row's confirmation is gone by the time they answer.
    owner: Owner,
}

fn key(identity: &EncryptionIdentity) -> String {
    format!("{}\n{}", identity.owner, identity.device_id)
}

impl Devices {
    /// `given` when the caller has them already (a send new devices held up).
    pub fn new(store: AppStore, conversation: ConversationRef, given: Option<Vec<EncryptionIdentity>>) -> Self {
        Self {
            store,
            conversation,
            identities: signal(given.map(Ok)),
            working: signal(Vec::new()),
            error: signal(None),
            owner: Owner::current(),
        }
    }

    pub fn load(&self) {
        let identities = self.identities;
        let reply = self.store.encryption_identities(self.conversation.clone());
        crate::engine::spawn_in(self.owner, async move {
            identities.set(Some(reply.await.map_err(|e| SharedString::from(copy::error(&e)))));
        });
    }

    fn is_working(&self, identity: &EncryptionIdentity) -> bool {
        let k = key(identity);
        self.working.with(|w| w.contains(&k))
    }

    /// No device waits for a decision.
    pub fn all_decided(&self) -> bool {
        self.identities.with(|l| match l {
            Some(Ok(list)) => !list.iter().any(|i| i.trust == IdentityTrust::NeedsDecision),
            _ => false,
        })
    }

    pub fn set(&self, identity: &EncryptionIdentity, trust: IdentityTrust) {
        let k = key(identity);
        if untracked(|| self.working.with(|w| w.contains(&k))) {
            return;
        }
        self.working.update(|w| w.push(k.clone()));
        self.error.set(None);
        let reply = self.store.set_identity_trust(
            self.conversation.account_id.clone(),
            identity.owner.clone(),
            identity.device_id.clone(),
            trust,
        );
        let (identities, working, error) = (self.identities, self.working, self.error);
        crate::engine::spawn_in(self.owner, async move {
            let answer = reply.await;
            working.update(|w| w.retain(|x| *x != k));
            match answer {
                Ok(()) => identities.update(|l| {
                    if let Some(Ok(list)) = l {
                        for slot in list.iter_mut().filter(|i| key(i) == k) {
                            slot.trust = trust;
                        }
                    }
                }),
                Err(e) => error.set(Some(copy::error(&e).into())),
            }
        });
    }
}

// MARK: The lock's summary

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Summary,
    Devices,
}

/// What the lock opens: the summary, and the devices a row away. `done` adds a Done button
/// (phones' sheet); without it the host closes it.
pub fn encryption_view(conversation: ConversationRef, done: Option<Rc<dyn Fn()>>) -> AnyElement {
    let store = app_store();
    let caps = untracked(|| store.account(&conversation.account_id)).map(|a| a.capabilities);
    let devices = Devices::new(store, conversation.clone(), None);
    if caps.as_ref().is_some_and(|c| c.device_trust) {
        devices.load();
    }
    let page = signal(Page::Summary);
    let summary_devices = devices.clone();
    let c = conversation.clone();
    let caps2 = caps;
    let body = dynamic(move || {
        let m = untracked(crate::theme::motion_tokens);
        let swap = motion().entering(enter_motion(MotionDuration::Base, m.distance(0), false));
        match page.get() {
            Page::Summary => untracked(|| {
                view()
                    .bind_motion(&swap)
                    .child(summary_page(store, c.clone(), caps2, summary_devices.clone(), page))
                    .into_element()
            }),
            Page::Devices => untracked(|| {
                view()
                    .bind_motion(&swap)
                    .gap_3()
                    .child(
                        view().flex_row().px(px(untracked(metrics).margin)).child(
                            button()
                                .label("Back")
                                .icon(Icon::ChevronLeft)
                                .variant(ButtonVariant::Plain)
                                .control_size(Size::Small)
                                .on_press(move || page.set(Page::Summary)),
                        ),
                    )
                    .child(devices_list(store, c.clone(), summary_devices.clone()))
                    .into_element()
            }),
        }
    });
    view()
        .gap_4()
        .pb_4()
        .test_id("encryption")
        .child(body)
        .child(done.map(|done| {
            view()
                .px(px(untracked(metrics).margin))
                .child(button().label("Done").variant(ButtonVariant::Primary).on_press(move || done()).w_full())
        }))
        .into_element()
}

fn devices_title(store: AppStore, conversation: &ConversationRef) -> String {
    match store.conversation(conversation) {
        Some(s) if s.is_dm => cased_with("{}\u{2019}s Devices", first_name(&s.name)),
        _ => cased("Devices"),
    }
}

fn summary_page(
    store: AppStore,
    conversation: ConversationRef,
    caps: Option<AccountCapabilities>,
    devices: Devices,
    page: Signal<Page>,
) -> impl IntoElement {
    let state = {
        let c = conversation.clone();
        computed(move || store.conversation(&c).map(|s| s.encryption).unwrap_or(EncryptionState::Unknown))
    };
    // The switch holds its new place until the conversation says it changed.
    let switching = signal(None::<bool>);
    effect(move || {
        let _ = state.get();
        untracked(|| switching.set(None));
    });
    let failed = signal(None::<SharedString>);
    let encrypted = move || switching.get().unwrap_or_else(|| state.get().is_encrypted());
    let protocol = move || match state.get() {
        EncryptionState::Encrypted { protocol } if encrypted() => Some(protocol),
        _ => None,
    };
    let subtitle: Footer = Rc::new(move || match protocol() {
        Some(p) => protocol_name(p).into(),
        None => SharedString::default(),
    });
    let note = move || {
        (protocol() == Some(EncryptionProtocol::Omemo)).then_some("A device here doesn\u{2019}t support OMEMO 2.")
    };
    let hero_part = hero(
        hero_tile(
            move || if encrypted() { Icon::Lock } else { Icon::LockOpen },
            move || if encrypted() { Role::Success } else { Role::Warning },
        ),
        move || cased(if encrypted() { "End-to-End Encrypted" } else { "Not Encrypted" }).into(),
        Some(subtitle),
    );
    let shows_devices = caps.as_ref().is_some_and(|c| c.device_trust);
    let toggle = caps.as_ref().is_some_and(|c| c.encryption_toggle);
    let network_encrypts = caps.as_ref().is_none_or(|c| c.encryption.is_some());
    let several = untracked(|| store.has_several_accounts());
    let mut rows: Vec<AnyElement> = Vec::new();
    if shows_devices {
        let c = conversation.clone();
        let identities = devices.identities;
        let value = dynamic(move || match identities.get() {
            None => spinner(IconSize::Inline).into_element(),
            Some(Err(_)) => text("").into_element(),
            Some(Ok(list)) => {
                let s = summary(&Arrangement::new(&list).other_devices());
                text(summary_word(s))
                    .typeset(TextRole::Body)
                    .text_color(tone(if s == Summary::NewDevice { Role::Warning } else { Role::MutedForeground }))
                    .into_element()
            }
        });
        rows.push(
            list_row(move || devices_title(store, &c).into())
                .trailing(value)
                .chevron()
                .on_press(move || page.set(Page::Devices))
                .surface(Role::Card)
                .into_element(),
        );
    }
    if several && let Some(account) = untracked(|| store.account(&conversation.account_id)) {
        rows.push(sent_from(&account));
    }
    // Turn On hides itself as switching starts; the answer must still land.
    let owner = Owner::current();
    let set_on = {
        let c = conversation.clone();
        Rc::new(move |on: bool| {
            switching.set(Some(on));
            failed.set(None);
            let reply = store.set_conversation_encryption(c.clone(), on);
            crate::engine::spawn_in(owner, async move {
                if let Err(e) = reply.await {
                    switching.set(None);
                    failed.set(Some(copy::error(&e).into()));
                }
            });
        })
    };
    let switch_group = toggle.then(|| {
        let set_on = set_on.clone();
        when(
            move || matches!(state.get(), EncryptionState::Encrypted { .. } | EncryptionState::NotEncrypted),
            move || {
                let set_on = set_on.clone();
                let row = row("End-to-End Encryption")
                    .trailing(switch(encrypted, "End-to-End Encryption", move |on| {
                        let set_on = set_on.clone();
                        if on {
                            set_on(true);
                        } else {
                            spawn(async move {
                                if confirm(
                                    cased("Turn Off Encryption?"),
                                    "New messages here can be read by the servers they pass through.",
                                    "Turn Off",
                                )
                                .await
                                {
                                    set_on(false);
                                }
                            });
                        }
                    }))
                    .surface(Role::Card)
                    .into_element();
                group(None, None, vec![row])
            },
        )
    });
    // Matrix: encryption can be turned on, never off.
    let turn_on = (!toggle && network_encrypts).then(|| {
        let set_on = set_on.clone();
        when(
            move || state.get() == EncryptionState::NotEncrypted && switching.get().is_none(),
            move || {
                let set_on = set_on.clone();
                content_row(
                    button()
                        .label("Turn On Encryption")
                        .variant(ButtonVariant::Primary)
                        .on_press(move || {
                            let set_on = set_on.clone();
                            spawn(async move {
                                if confirm(
                                    cased("Turn On Encryption?"),
                                    "It can\u{2019}t be turned off later.",
                                    "Turn On",
                                )
                                .await
                                {
                                    set_on(true);
                                }
                            });
                        })
                        .w_full(),
                )
            },
        )
    });
    view()
        .gap_4()
        .child(hero_part)
        .child(dynamic(move || {
            note().map(|n| {
                text(n)
                    .typeset(TextRole::Footnote)
                    .text_color(tone(Role::MutedForeground))
                    .text_center()
                    .px(px(untracked(metrics).margin))
            })
        }))
        .child((!rows.is_empty()).then(|| group(None, None, rows)))
        .child(switch_group)
        .child(turn_on)
        .child(error_line(failed))
}

/// "Sent From" and the account, in its color with its symbol.
pub fn sent_from(account: &xenia_core::AccountInfo) -> AnyElement {
    let tint = account.color as usize;
    let glyph = Icon::from_symbol(&account.symbol);
    row("Sent From")
        .leading(view().w(px(32.0)).items_center().child(icon(Icon::Send, IconSize::Inline)))
        .trailing(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .text_color(move || person_color(tint))
                .child(icon(glyph, IconSize::Inline))
                .child(text(account.title.clone()).typeset(TextRole::Body).number_of_lines(1)),
        )
        .surface(Role::Card)
        .into_element()
}

fn error_line(failed: Signal<Option<SharedString>>) -> impl IntoElement {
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
}

// MARK: Devices

/// Every device a conversation's messages are encrypted for: each other person's, then mine.
pub fn devices_list(store: AppStore, conversation: ConversationRef, devices: Devices) -> impl IntoElement {
    let reload = devices.clone();
    let rows_devices = devices.clone();
    let error = devices.error;
    let list = dynamic(move || match devices.identities.get() {
        None => content_row(
            view()
                .gap_2()
                .child(skeleton(SkeletonShape::Line(0.4)))
                .child(skeleton(SkeletonShape::Line(0.8)))
                .child(skeleton(SkeletonShape::Line(0.6))),
        )
        .into_element(),
        Some(Err(message)) => {
            let reload = reload.clone();
            view()
                .gap_3()
                .px(px(untracked(metrics).margin))
                .child(status_line(Icon::WarningCircle, Role::Destructive, move || message.clone()))
                .child(view().flex_row().child(button().label("Try Again").variant(ButtonVariant::Secondary).on_press(
                    move || {
                        reload.identities.set(None);
                        reload.load();
                    },
                )))
                .into_element()
        }
        Some(Ok(list)) => untracked(|| {
            let arranged = Arrangement::new(&list);
            let d = rows_devices.clone();
            let dm_name = store
                .conversation(&conversation)
                .filter(|s| s.is_dm)
                .and_then(|s| s.dm_user_id.clone().map(|id| (id, s.name.clone())));
            let owner_name = move |owner: &str| match &dm_name {
                Some((id, name)) if id.eq_ignore_ascii_case(owner) => name.clone(),
                _ => owner.to_owned(),
            };
            let mut groups: Vec<AnyElement> = Vec::new();
            if arranged.others.is_empty() {
                groups.push(
                    group(
                        None,
                        None,
                        vec![content_row(
                            text(summary_word(Summary::NoDevices))
                                .typeset(TextRole::Body)
                                .text_color(tone(Role::MutedForeground)),
                        )],
                    )
                    .into_element(),
                );
            }
            for (owner, list) in &arranged.others {
                let rows = list.iter().map(|i| identity_row(i.clone(), d.clone(), false)).collect();
                groups.push(group(Some(owner_name(owner).into()), None, rows).into_element());
            }
            let mut mine: Vec<AnyElement> = Vec::new();
            if let Some(this) = &arranged.this_device {
                mine.push(identity_row(this.clone(), d.clone(), true));
            }
            mine.extend(arranged.my_others.iter().map(|i| identity_row(i.clone(), d.clone(), false)));
            if !mine.is_empty() {
                groups.push(group(Some(cased("My Devices").into()), None, mine).into_element());
            }
            view().gap_6().children(groups).into_element()
        }),
    });
    view().gap_4().child(list).child(error_line(error))
}

/// One device: whose and which, its fingerprint, how it stands, and the decisions. A new device
/// asks plainly; the others keep theirs in a menu.
pub fn identity_row(identity: EncryptionIdentity, devices: Devices, is_this_device: bool) -> AnyElement {
    let title: SharedString =
        if is_this_device { "This Device".into() } else { format!("Device {}", identity.device_id).into() };
    let trust = identity.trust;
    let busy = {
        let (d, i) = (devices.clone(), identity.clone());
        move || d.is_working(&i)
    };
    let decide = {
        let (d, i) = (devices.clone(), identity.clone());
        Rc::new(move |t: IdentityTrust| d.set(&i, t))
    };
    let verify = {
        let decide = decide.clone();
        let print = fingerprint_lines(&identity.fingerprint);
        Rc::new(move || {
            let decide = decide.clone();
            let message = format!("Verify only if this fingerprint matches the one on the device.\n\n{print}");
            spawn(async move {
                if confirm(cased("Verify This Device?"), message, "Verify").await {
                    decide(IdentityTrust::Verified);
                }
            });
        })
    };
    let fingerprint = fingerprint_lines(&identity.fingerprint);
    let spoken = fingerprint.replace('\n', " ").replace(' ', ", ");
    let entries = |decide: Rc<dyn Fn(IdentityTrust)>, verify: Rc<dyn Fn()>| -> Vec<MenuEntry> {
        let d = |t: IdentityTrust| {
            let decide = decide.clone();
            move || decide(t)
        };
        let v = {
            let verify = verify.clone();
            move || verify()
        };
        match trust {
            IdentityTrust::Verified => vec![
                MenuEntry::item(None, "Remove Verification", d(IdentityTrust::Undecided)),
                MenuEntry::destructive(None, "Don\u{2019}t Trust", d(IdentityTrust::Distrusted)),
            ],
            IdentityTrust::Undecided => vec![
                MenuEntry::item(Some(Icon::Verified), "Verify\u{2026}", v),
                MenuEntry::destructive(None, "Don\u{2019}t Trust", d(IdentityTrust::Distrusted)),
            ],
            IdentityTrust::Distrusted => vec![
                MenuEntry::item(None, "Trust", d(IdentityTrust::Undecided)),
                MenuEntry::item(Some(Icon::Verified), "Verify\u{2026}", v),
            ],
            IdentityTrust::NeedsDecision => Vec::new(),
        }
    };
    let head = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(text(title.clone()).typeset_weight(TextRole::Body, FontWeight::MEDIUM).number_of_lines(1).flex_1())
        .child((!is_this_device).then(|| badge(trust_word(trust), trust_tone(trust))))
        .child((!is_this_device && trust != IdentityTrust::NeedsDecision).then(|| {
            menu(
                icon_button(Icon::More, format!("More for {title}")),
                entries(decide.clone(), verify.clone() as Rc<dyn Fn()>),
            )
        }));
    let decisions = (trust == IdentityTrust::NeedsDecision).then(|| {
        let (a, r, v) = (decide.clone(), decide.clone(), verify.clone());
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .style_when(busy.clone(), |s| s.opacity(0.5))
            .child(
                button()
                    .label("Accept")
                    .variant(ButtonVariant::Primary)
                    .control_size(Size::Small)
                    .disabled(busy.clone())
                    .on_press(move || a(IdentityTrust::Undecided)),
            )
            .child(
                button()
                    .label("Verify\u{2026}")
                    .variant(ButtonVariant::Secondary)
                    .control_size(Size::Small)
                    .disabled(busy.clone())
                    .on_press(move || v()),
            )
            .child(view().flex_1())
            .child(
                button()
                    .label("Don\u{2019}t Trust")
                    .variant(ButtonVariant::Destructive)
                    .control_size(Size::Small)
                    .disabled(busy)
                    .on_press(move || r(IdentityTrust::Distrusted)),
            )
    });
    content_row(
        view()
            .gap_2()
            .child(head)
            .child(
                text(fingerprint)
                    .typeset(TextRole::Footnote)
                    .font_family("monospace")
                    .text_color(tone(Role::MutedForeground))
                    .selectable(true)
                    .label(spoken),
            )
            .child(decisions),
    )
}

// MARK: New devices before a send

/// A message held up by devices I haven't decided on, each with Accept and Verify. `decided`
/// runs once every one has an answer.
pub fn new_devices_view(
    conversation: ConversationRef,
    identities: Vec<EncryptionIdentity>,
    decided: Rc<dyn Fn()>,
) -> impl IntoElement {
    let store = app_store();
    let devices = Devices::new(store, conversation, Some(identities));
    let watch = devices.clone();
    let fired = stored(false);
    effect(move || {
        if watch.all_decided() && !fired.replace(true) {
            untracked(|| decided());
        }
    });
    let footer: Footer = Rc::new(|| "Your message sends once you\u{2019}ve decided.".into());
    let error = devices.error;
    let rows = dynamic(move || {
        let list = devices.identities.with(|l| l.clone().and_then(Result::ok)).unwrap_or_default();
        let d = devices.clone();
        untracked(|| {
            group(None, Some(footer.clone()), list.into_iter().map(|i| identity_row(i, d.clone(), false)).collect())
        })
    });
    view().gap_4().child(rows).child(error_line(error)).test_id("new-devices")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(owner: &str, device: &str, mine: bool, active: bool, trust: IdentityTrust) -> EncryptionIdentity {
        EncryptionIdentity {
            owner: owner.into(),
            device_id: device.into(),
            fingerprint: String::new(),
            trust,
            is_mine: mine,
            is_active: active,
        }
    }

    #[test]
    fn this_device_first_among_mine_and_others_by_owner() {
        let arranged = Arrangement::new(&[
            identity("me@x", "1", true, true, IdentityTrust::Verified),
            identity("b@x", "2", false, true, IdentityTrust::Undecided),
            identity("a@x", "3", false, false, IdentityTrust::Undecided),
            identity("b@x", "4", false, false, IdentityTrust::NeedsDecision),
            identity("me@x", "5", true, true, IdentityTrust::Undecided),
            identity("b@x", "2", false, true, IdentityTrust::Undecided),
        ]);
        assert_eq!(arranged.this_device.map(|i| i.device_id), Some("1".to_owned()));
        assert_eq!(arranged.my_others.len(), 1);
        assert_eq!(arranged.others.len(), 1);
        let ids: Vec<&str> = arranged.others[0].1.iter().map(|i| i.device_id.as_str()).collect();
        assert_eq!(ids, ["2", "4"]);
    }

    #[test]
    fn a_new_device_comes_first_in_the_summary() {
        use IdentityTrust::*;
        assert_eq!(summary(&[]), Summary::NoDevices);
        assert_eq!(summary(&[identity("a", "1", false, true, Verified)]), Summary::Verified);
        assert_eq!(
            summary(&[identity("a", "1", false, true, Verified), identity("a", "2", false, true, NeedsDecision)]),
            Summary::NewDevice
        );
        assert_eq!(
            summary(&[identity("a", "1", false, true, Verified), identity("a", "2", false, true, Undecided)]),
            Summary::NotVerified
        );
        assert_eq!(summary(&[identity("a", "1", false, true, Distrusted)]), Summary::NotTrusted);
        assert_eq!(summary(&[identity("a", "1", false, false, Undecided)]), Summary::NoDevices);
    }

    #[test]
    fn fingerprints_read_four_groups_to_a_line() {
        let print = "0123456789abcdef".repeat(4);
        assert_eq!(
            fingerprint_lines(&print),
            "01234567 89abcdef 01234567 89abcdef\n01234567 89abcdef 01234567 89abcdef"
        );
    }
}
