//! Every `ui` control in every state, in any dialect, light or dark, with or without Increase
//! Contrast: the design system's review surface and the subject of its headless tests. Shown
//! instead of the app when `XENIA_GALLERY` is set (see [`requested`]).

use std::rc::Rc;

use nsh_core::platform::Appearance;
use nsh_core::prelude::*;

use super::*;
use crate::theme::{self, Platform, Role, TextRole, Typeset, tone};

/// Whether the gallery was asked for: the `XENIA_GALLERY` environment variable is set in a debug
/// build.
pub fn requested() -> bool {
    cfg!(debug_assertions) && std::env::var_os("XENIA_GALLERY").is_some()
}

fn card(title: &'static str, content: impl IntoElement) -> impl IntoElement {
    view()
        .gap_3()
        .p_4()
        .rounded(theme::corner(theme::RadiusRole::Card))
        .bg(tone(Role::Card))
        .text_color(tone(Role::CardForeground))
        .child(text(title).typeset(TextRole::Headline).role(AccessibilityRole::Header))
        .child(content)
}

fn row_of(items: Vec<AnyElement>) -> impl IntoElement {
    view().flex_row().flex_wrap().items_center().gap_2().children(items)
}

fn caption(s: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(s).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground))
}

/// The gallery's root.
#[component]
pub fn Gallery() -> impl IntoElement {
    theme::install();
    let presses = signal(0_u32);
    let notifications = signal(true);
    let theme_choice = signal(Some(SharedString::from("system")));
    let range = signal(SharedString::from("week"));
    let tab = signal(SharedString::from("media"));
    let last_action = signal(SharedString::from("none"));
    let name = signal(String::new());
    let password = signal(String::from("hunter2"));
    let query = signal(String::new());
    let sheet_open = signal(false);
    let dialog_open = signal(false);
    let unread = signal(3_u32);
    let progress = signal(0.35_f32);
    let dark_mode = signal(SharedString::from("system"));

    let settings = move || {
        card(
            "Look",
            view()
                .gap_3()
                .child(segmented(
                    SegmentStyle::Segmented,
                    "Dialect",
                    Platform::ALL
                        .iter()
                        .map(|p| (SharedString::from(p.name()), SharedString::from(p.name())))
                        .collect(),
                    move || SharedString::from(theme::platform().name()),
                    move |name: SharedString| {
                        let chosen = Platform::ALL.into_iter().find(|p| p.name() == name.as_ref());
                        theme::set_platform(chosen);
                    },
                ))
                .child(segmented(
                    SegmentStyle::Segmented,
                    "Appearance",
                    vec![
                        ("system".into(), "System".into()),
                        ("light".into(), "Light".into()),
                        ("dark".into(), "Dark".into()),
                    ],
                    move || dark_mode.get(),
                    move |v: SharedString| {
                        set_color_scheme(match v.as_ref() {
                            "light" => Appearance::Light,
                            "dark" => Appearance::Dark,
                            _ => Appearance::System,
                        });
                        dark_mode.set(v);
                    },
                ))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .child(text("Increase contrast").typeset(TextRole::Body).flex_1())
                        .child(switch(theme::contrast, "Increase contrast", theme::set_contrast)),
                ),
        )
    };

    let buttons = move || {
        let variants = [
            (ButtonVariant::Primary, "Primary"),
            (ButtonVariant::Secondary, "Secondary"),
            (ButtonVariant::Plain, "Plain"),
            (ButtonVariant::Destructive, "Delete"),
            (ButtonVariant::Glass, "Glass"),
        ];
        card(
            "Buttons",
            view()
                .gap_3()
                .child(row_of(
                    variants
                        .iter()
                        .map(|(v, label)| {
                            button()
                                .label(*label)
                                .variant(*v)
                                .on_press(move || presses.update(|n| *n += 1))
                                .into_element()
                        })
                        .collect(),
                ))
                .child(caption(move || format!("Presses: {}", presses.get())))
                .child(row_of(
                    variants
                        .iter()
                        .map(|(v, label)| {
                            button()
                                .label(*label)
                                .variant(*v)
                                .disabled(true)
                                .accessibility_label(format!("{label} disabled"))
                                .into_element()
                        })
                        .collect(),
                ))
                .child(row_of(vec![
                    button().label("Sending").icon(Icon::Send).loading(true).into_element(),
                    button()
                        .label("Small")
                        .control_size(super::Size::Small)
                        .variant(ButtonVariant::Secondary)
                        .into_element(),
                    button().label("Large").icon(Icon::Plus).control_size(super::Size::Large).into_element(),
                ]))
                .child(row_of(vec![
                    icon_button(Icon::Compose, "Compose").into_element(),
                    icon_button(Icon::Search, "Search").into_element(),
                    icon_button(Icon::More, "More").into_element(),
                    button().icon(Icon::Send).accessibility_label("Send").into_element(),
                    button().icon(Icon::Mic).variant(ButtonVariant::Glass).accessibility_label("Record").into_element(),
                ])),
        )
    };

    let icons = move || {
        card(
            "Icons",
            view().flex_row().flex_wrap().gap_3().text_color(tone(Role::Foreground)).children(
                Icon::ALL
                    .iter()
                    .map(|&g| view().label(g.phosphor_name()).accessible(true).child(icon(g, IconSize::Bar))),
            ),
        )
    };

    let fields = move || {
        card(
            "Fields",
            view()
                .gap_3()
                .child(text_field("Display name").placeholder("Your name").leading(Icon::Person).bind(
                    move || name.get(),
                    move |v| name.set(v),
                    |_| {},
                ))
                .child(
                    text_field("Password")
                        .masked(true)
                        .leading(Icon::Key)
                        .error(move || {
                            (password.with(|p| p.len()) < 8).then(|| SharedString::from("At least 8 characters"))
                        })
                        .bind(move || password.get(), move |v| password.set(v), |_| {}),
                )
                .child(text_field("Server").placeholder("matrix.org").disabled(|| true).bind(
                    String::new,
                    |_| {},
                    |_| {},
                ))
                .child(search_field("Search", move || query.get(), move |v: String| query.set(v))),
        )
    };

    let choices = move || {
        card(
            "Choices",
            view()
                .gap_3()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(text("Notifications").typeset(TextRole::Body).flex_1())
                        .child(switch(move || notifications.get(), "Notifications", move |v| notifications.set(v))),
                )
                .child(caption(move || format!("Notifications: {}", if notifications.get() { "on" } else { "off" })))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(text("Read receipts").typeset(TextRole::Body).flex_1())
                        .child(switch(|| false, "Read receipts", |_| {})),
                )
                .child(select(
                    "Theme",
                    vec![
                        ("system".into(), "System".into()),
                        ("light".into(), "Light".into()),
                        ("dark".into(), "Dark".into()),
                    ],
                    move || theme_choice.get(),
                    move |v| theme_choice.set(v),
                ))
                .child(caption(move || format!("Theme: {}", theme_choice.get().unwrap_or_default())))
                .child(segmented(
                    SegmentStyle::Segmented,
                    "Range",
                    vec![
                        ("day".into(), "Day".into()),
                        ("week".into(), "Week".into()),
                        ("month".into(), "Month".into()),
                    ],
                    move || range.get(),
                    move |v| range.set(v),
                ))
                .child(caption(move || format!("Range: {}", range.get())))
                .child(segmented(
                    SegmentStyle::Tabs,
                    "Shared",
                    vec![
                        ("media".into(), "Media".into()),
                        ("files".into(), "Files".into()),
                        ("links".into(), "Links".into()),
                    ],
                    move || tab.get(),
                    move |v| tab.set(v),
                )),
        )
    };

    let lists = move || {
        let archive =
            SwipeAction::new(Icon::Archive, "Archive", Role::Warning, move || last_action.set("Archive".into()));
        let pin = SwipeAction::new(Icon::Pin, "Pin", Role::Primary, move || last_action.set("Pin".into()));
        let delete =
            SwipeAction::new(Icon::Trash, "Delete", Role::Destructive, move || last_action.set("Delete".into()));
        view()
            .gap_4()
            .child(section(
                Some("Account".into()),
                Some("Signed in on this device.".into()),
                vec![
                    row("Ada Lovelace")
                        .subtitle(|| "@ada:matrix.org".into())
                        .leading(avatar("Ada Lovelace").badge(Some(AccountBadge { icon: Icon::Briefcase, color: 4 })))
                        .chevron()
                        .on_press(move || last_action.set("Account".into())),
                    row("Notifications").trailing(switch(
                        move || notifications.get(),
                        "Notifications row",
                        move |v| notifications.set(v),
                    )),
                    row("Language").detail("English").chevron().on_press(|| {}),
                    row("Sign out").destructive().on_press(move || last_action.set("Sign out".into())),
                ],
            ))
            .child(
                view()
                    .bg(tone(Role::Background))
                    .child(
                        list_row(|| "Design team".into())
                            .subtitle(|| "Grace: the new icons are in".into())
                            .leading(avatar("Design team").kind(AvatarKind::Room))
                            .trailing(count_badge(move || unread.get(), false))
                            .selected(|| true)
                            .on_press(move || unread.set(0))
                            .swipe(vec![pin], vec![archive, delete])
                            .test_id("swipe-row"),
                    )
                    .child(divider(72.0))
                    .child(
                        row("Grace Hopper")
                            .subtitle(|| "See you tomorrow".into())
                            .leading(avatar("Grace Hopper").color(1))
                            .trailing(unread_dot(|| true))
                            .on_press(|| {}),
                    ),
            )
            .child(caption(move || format!("Last action: {}", last_action.get())))
    };

    let identity = move || {
        card(
            "Avatars and badges",
            view()
                .gap_3()
                .child(row_of(vec![
                    avatar("Ada Lovelace").size(AvatarSize::Message).into_element(),
                    avatar("Ada Lovelace").into_element(),
                    avatar("Alan Turing").color(2).into_element(),
                    avatar("Engineering").kind(AvatarKind::Room).into_element(),
                    avatar("Grace Hopper")
                        .size(AvatarSize::Header)
                        .badge(Some(AccountBadge { icon: Icon::House, color: 6 }))
                        .into_element(),
                    avatar("Linus").size(AvatarSize::Points(64.0)).color(5).into_element(),
                ]))
                .child(row_of(vec![
                    badge("Admin", BadgeTone::Neutral).into_element(),
                    badge("Verified", BadgeTone::Success).into_element(),
                    badge("New", BadgeTone::Accent).into_element(),
                    badge("Unverified", BadgeTone::Warning).into_element(),
                    badge("Blocked", BadgeTone::Danger).into_element(),
                    count_badge(move || unread.get(), false).into_element(),
                    count_badge(|| 128, true).into_element(),
                    unread_dot(|| true).into_element(),
                    room_marker(false).into_element(),
                    room_marker(true).into_element(),
                ]))
                .child(
                    button()
                        .label("Add unread")
                        .variant(ButtonVariant::Secondary)
                        .control_size(super::Size::Small)
                        .on_press(move || unread.update(|n| *n += 1)),
                ),
        )
    };

    let bars = move || {
        card(
            "Bars",
            view()
                .gap_3()
                .child(toolbar(
                    "Conversation actions",
                    vec![
                        toolbar_cluster(vec![
                            icon_button(Icon::Sidebar, "Sidebar").into_element(),
                            icon_button(Icon::Filter, "Filter").into_element(),
                        ])
                        .into_element(),
                        toolbar_divider().into_element(),
                        toolbar_cluster(vec![icon_button(Icon::Compose, "New message").into_element()]).into_element(),
                    ],
                ))
                .child(page_header(
                    || "Chats".into(),
                    vec![icon_button(Icon::ChevronLeft, "Back").into_element()],
                    vec![icon_button(Icon::Compose, "New chat").into_element()],
                    true,
                )),
        )
    };

    let overlays = move || {
        let open_dialog = move || dialog_open.set(true);
        card(
            "Overlays",
            view()
                .gap_3()
                .child(row_of(vec![
                    menu(
                        icon_button(Icon::More, "More actions"),
                        vec![
                            MenuEntry::item(Some(Icon::Reply), "Reply", move || last_action.set("Reply".into())),
                            MenuEntry::item(Some(Icon::Archive), "Archive", move || last_action.set("Archive".into())),
                            MenuEntry::Check {
                                label: "Notifications".into(),
                                checked: Rc::new(move || notifications.get()),
                                toggle: Rc::new(move || notifications.update(|n| *n = !*n)),
                            },
                            MenuEntry::Submenu {
                                icon: Some(Icon::Bell),
                                label: "Mute".into(),
                                entries: vec![
                                    MenuEntry::item(None, "1 hour", move || last_action.set("Mute 1 hour".into())),
                                    MenuEntry::item(None, "Always", move || last_action.set("Mute always".into())),
                                ],
                            },
                            MenuEntry::Separator,
                            MenuEntry::destructive(Some(Icon::Trash), "Delete", move || {
                                last_action.set("Delete".into())
                            }),
                        ],
                    )
                    .into_element(),
                    context_menu(
                        view()
                            .px_4()
                            .py_3()
                            .rounded(theme::corner(theme::RadiusRole::Control))
                            .bg(tone(Role::Secondary))
                            .label("Message")
                            .child(text("Hold or right click").typeset(TextRole::Callout)),
                        vec![
                            MenuEntry::item(Some(Icon::Copy), "Copy", move || last_action.set("Copy".into())),
                            MenuEntry::item(Some(Icon::Forward), "Forward", move || last_action.set("Forward".into())),
                        ],
                    )
                    .into_element(),
                    popover(
                        button().label("Details").variant(ButtonVariant::Secondary),
                        view()
                            .w(px(240.0))
                            .gap_2()
                            .child(text("Encrypted").typeset(TextRole::Headline))
                            .child(caption("Messages here are end-to-end encrypted.")),
                    )
                    .into_element(),
                ]))
                .child(row_of(vec![
                    button()
                        .label("Sheet")
                        .variant(ButtonVariant::Secondary)
                        .on_press(move || sheet_open.set(true))
                        .into_element(),
                    button().label("Dialog").variant(ButtonVariant::Secondary).on_press(open_dialog).into_element(),
                    button()
                        .label("Confirm")
                        .variant(ButtonVariant::Destructive)
                        .on_press(move || {
                            spawn(async move {
                                if confirm("Leave room?", "You can join again later.", "Leave").await {
                                    last_action.set("Left".into());
                                }
                            });
                        })
                        .into_element(),
                    button()
                        .label("Toast")
                        .variant(ButtonVariant::Secondary)
                        .on_press(move || {
                            show_toast(
                                "Archived",
                                Some(Icon::Archive),
                                Some(("Undo".into(), Rc::new(move || last_action.set("Undo".into())))),
                            )
                        })
                        .into_element(),
                ]))
                .child(sheet(sheet_open, "Room details", move || {
                    view()
                        .gap_3()
                        .child(caption("Members, files and settings of the room."))
                        .child(button().label("Done").on_press(move || sheet_open.set(false)))
                        .into_element()
                }))
                .child(when(
                    move || dialog_open.get(),
                    move || {
                        dialog_card(
                            "Rename room",
                            caption("Everyone in the room sees the new name."),
                            vec![
                                dialog_action("Cancel", ButtonVariant::Secondary, move || dialog_open.set(false)),
                                dialog_action("Rename", ButtonVariant::Primary, move || {
                                    last_action.set("Rename".into());
                                    dialog_open.set(false);
                                }),
                            ],
                            move || dialog_open.set(false),
                        )
                    },
                )),
        )
    };

    let feedback = move || {
        card(
            "Waiting",
            view()
                .gap_3()
                .child(row_of(vec![spinner(IconSize::Inline).into_element(), spinner(IconSize::Bar).into_element()]))
                .child(progress_bar(move || Some(progress.get()), "Upload"))
                .child(progress_bar(|| None, "Connecting"))
                .child(
                    button()
                        .label("Advance")
                        .variant(ButtonVariant::Secondary)
                        .control_size(super::Size::Small)
                        .on_press(move || progress.update(|p| *p = (*p + 0.2) % 1.2)),
                )
                .child(
                    view().flex_row().items_center().gap_3().child(skeleton(SkeletonShape::Circle(44.0))).child(
                        view()
                            .flex_1()
                            .gap_2()
                            .child(skeleton(SkeletonShape::Line(0.6)))
                            .child(skeleton(SkeletonShape::Line(0.9))),
                    ),
                )
                .child(skeleton(SkeletonShape::Block(56.0)))
                .child(view().h(px(240.0)).child(empty_state(
                    Icon::Chats,
                    "No chats",
                    Some("Start one with someone you know.".into()),
                    Some(button().label("New chat").icon(Icon::Compose).into_element()),
                ))),
        )
    };

    let messages = move || {
        let ada = || Some(avatar("Ada Lovelace").size(AvatarSize::Message).into_element());
        view()
            .gap_1()
            .py_3()
            .rounded(theme::corner(theme::RadiusRole::Card))
            .bg(tone(Role::Background))
            .child(
                message_bubble("Did the new icons land?", false)
                    .position(RunPosition::First)
                    .sender("Ada Lovelace", 4)
                    .avatar(None, true),
            )
            .child(
                message_bubble("The tab bar looked off on Android", false)
                    .position(RunPosition::Last)
                    .time("09:41")
                    .avatar(ada(), true),
            )
            .child(message_bubble("They did", true).position(RunPosition::First).delivery(Delivery::Read))
            .child(
                message_bubble("Fixed the tab bar too. Take a look when you can.", true)
                    .position(RunPosition::Last)
                    .time("09:42")
                    .delivery(Delivery::Read),
            )
            .child(
                message_bubble("In my work account color", true).tint(Some(2)).time("09:43").delivery(Delivery::Sent),
            )
            .child(message_bubble("Sending this now", true).time("09:44").delivery(Delivery::Sending).arriving(true))
            .child(
                message_bubble("This one failed", true)
                    .time("09:45")
                    .delivery(Delivery::Failed)
                    .on_retry(move || last_action.set("Retry".into())),
            )
    };

    let content = move || {
        // Choices made while building (shapes, sizes) follow the dialect: rebuild on a change.
        theme::platform();
        view()
            .gap_4()
            .p_4()
            .pt_safe_area_plus(px(16.0))
            .pb_safe_area_plus(px(32.0))
            .child(text("Xenia design system").typeset(TextRole::Display).role(AccessibilityRole::Header))
            .child(settings())
            .child(buttons())
            .child(choices())
            .child(fields())
            .child(lists())
            .child(identity())
            .child(messages())
            .child(bars())
            .child(overlays())
            .child(feedback())
            .child(icons())
    };

    view()
        .flex_1()
        .bg(tone(Role::GroupedBackground))
        .text_color(tone(Role::Foreground))
        .child(scroll().flex_1().child(dynamic(content)))
        .child(
            view()
                .absolute()
                .bottom(px(16.0))
                .pb_safe_area()
                .left(px(0.0))
                .right(px(0.0))
                .items_center()
                .child(toaster()),
        )
}

#[cfg(test)]
mod tests {
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::Gallery;

    fn start() -> Headless {
        let config = EngineConfig {
            viewport: Size::new(Points(430.0), Points(4000.0)),
            ..EngineConfig::new(Root::of::<Gallery>())
        };
        let mut app = match Headless::start(config) {
            Ok(app) => app,
            Err(e) => panic!("the gallery starts: {e}"),
        };
        if let Err(e) = app.wait_for("text:Presses: 0") {
            panic!("the gallery shows: {e}");
        }
        app
    }

    #[test]
    fn a_button_press_counts() -> Result<(), String> {
        let mut app = start();
        app.wait_for("text:Presses: 0")?;
        app.press("role:button[Primary]")?;
        app.wait_for("text:Presses: 1")?;
        Ok(())
    }

    #[test]
    fn disabled_and_loading_buttons_refuse_presses() -> Result<(), String> {
        let app = start();
        assert!(!app.screen().enabled("label:Primary disabled")?);
        assert!(!app.screen().enabled("label:Sending")?);
        Ok(())
    }

    #[test]
    fn a_switch_toggles() -> Result<(), String> {
        let mut app = start();
        app.wait_for("text:Notifications: on")?;
        app.press("label:Notifications")?;
        app.wait_for("text:Notifications: off")?;
        Ok(())
    }

    #[test]
    fn a_select_picks_an_item() -> Result<(), String> {
        let mut app = start();
        app.wait_for("text:Theme: system")?;
        app.press("label:Theme")?;
        app.press("role:option[Dark]")?;
        app.wait_for("text:Theme: dark")?;
        Ok(())
    }

    #[test]
    fn a_segment_selects() -> Result<(), String> {
        let mut app = start();
        app.press("role:tab[Month]")?;
        app.wait_for("text:Range: month")?;
        assert!(app.screen().selected("role:tab[Month]")?);
        Ok(())
    }

    #[test]
    fn a_menu_item_runs() -> Result<(), String> {
        let mut app = start();
        app.press("label:More actions")?;
        app.press("role:menuitem[Archive]")?;
        app.wait_for("text:Last action: Archive")?;
        Ok(())
    }

    #[test]
    fn a_list_row_presses() -> Result<(), String> {
        let mut app = start();
        app.press("role:button[Sign out]")?;
        app.wait_for("text:Last action: Sign out")?;
        Ok(())
    }

    #[test]
    fn a_dialog_opens_and_its_action_runs() -> Result<(), String> {
        let mut app = start();
        app.press("role:button[Dialog]")?;
        app.wait_for("text:Rename room")?;
        app.press("role:button[Rename]")?;
        app.wait_for("text:Last action: Rename")?;
        app.wait_for_gone("text:Rename room", std::time::Duration::from_secs(2))?;
        Ok(())
    }

    #[test]
    fn a_toast_shows_and_its_action_runs() -> Result<(), String> {
        let mut app = start();
        app.press("role:button[Toast]")?;
        app.wait_for("text:Archived")?;
        app.press("role:button[Undo]")?;
        app.wait_for("text:Last action: Undo")?;
        Ok(())
    }

    #[test]
    fn the_dialect_can_change() -> Result<(), String> {
        let mut app = start();
        app.press("role:tab[GNOME]")?;
        assert!(app.screen().selected("role:tab[GNOME]")?);
        app.press("role:button[Primary]")?;
        app.wait_for("text:Presses: 1")?;
        Ok(())
    }
}
