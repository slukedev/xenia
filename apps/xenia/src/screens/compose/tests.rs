//! Headless: New Message over made-up accounts and a fake core: tokens, validation, the group name, Escape,
//! starting, and a slow directory answer that must not show over a newer one.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use super::{ComposeServices, Opening, Pending, Recipient, new_message_with};
use crate::engine::ActionError;
use crate::theme::{self, Platform};
use nsh_core::platform::{Idiom, Os};
use nsh_core::prelude::*;
use nsh_engine::{Clock, EngineConfig, Points, Root, Size};
use nsh_testing::Headless;
use serde::{Deserialize, de::IntoDeserializer, de::value::Error};
use xenia_core::{
    AccountCapabilities, AccountId, AccountInfo, AccountState, ConnectionState, ConversationRef, Network, Person,
};

fn account_id() -> AccountId {
    let id: serde::de::value::StrDeserializer<'_, Error> = "6f9619ff-8b86-d011-b42d-00c04fc964ff".into_deserializer();
    AccountId::deserialize(id).unwrap_or_else(|_| unreachable!("a string is an account id"))
}

fn account() -> AccountInfo {
    AccountInfo {
        id: account_id(),
        network: Network::Matrix,
        name: String::new(),
        title: "Home".into(),
        color: 0,
        symbol: String::new(),
        category_id: None,
        address: Some("@luke:example.org".into()),
        server: None,
        display_name: None,
        avatar_url: None,
        device_id: None,
        state: AccountState::SignedIn,
        connection: ConnectionState::Connected,
        capabilities: AccountCapabilities {
            direct_chats: true,
            groups: true,
            people_search: true,
            group_service_available: true,
            ..AccountCapabilities::default()
        },
    }
}

/// Answers as a server would, late for "ma" so a newer search overtakes it, and keeps the
/// calls it was asked for.
struct Fake {
    calls: Signal<Vec<String>>,
}

impl Fake {
    fn asked(&self, call: String) {
        self.calls.update(|c| c.push(call));
    }
}

fn later<T: 'static>(ms: u64, value: T) -> Pending<T> {
    Box::pin(async move {
        timer(Duration::from_millis(ms)).await;
        Ok::<T, ActionError>(value)
    })
}

impl ComposeServices for Fake {
    fn search_people(&self, _: AccountId, term: String) -> Pending<Vec<Person>> {
        self.asked(format!("search {term}"));
        let (delay, name) = match term.as_str() {
            "ma" => (2_000, "Mallory Stale"),
            t if t.starts_with("ma") => (100, "Max Fresh"),
            _ => return later(100, Vec::new()),
        };
        let user_id = format!("@{}:example.org", name.to_lowercase().replace(' ', ""));
        later(delay, vec![Person { user_id, display_name: Some(name.into()), avatar_url: None }])
    }

    fn find_conversation(&self, _: AccountId, people: Vec<String>) -> Pending<Option<ConversationRef>> {
        self.asked(format!("find {}", people.join(" ")));
        later(10, None)
    }

    fn profile(&self, _: AccountId, address: String) -> Pending<Person> {
        let (delay, name) = match address.as_str() {
            a if a.starts_with("@zoe") => (10, Some("Zoe Park".to_owned())),
            a if a.starts_with("@yuki") => (300, Some("Yuki Tan".to_owned())),
            _ => (10, None),
        };
        later(delay, Person { user_id: address, display_name: name, avatar_url: None })
    }

    fn start(
        &self,
        account: AccountId,
        people: Vec<String>,
        name: Option<String>,
        message: Option<String>,
    ) -> Pending<(ConversationRef, bool)> {
        self.asked(format!(
            "start {} name={} message={}",
            people.join(" "),
            name.unwrap_or_else(|| "-".into()),
            message.unwrap_or_else(|| "-".into())
        ));
        later(50, (ConversationRef { account_id: account, id: "!new:example.org".into() }, true))
    }

    fn send(&self, conversation: ConversationRef, message: String) -> Pending<()> {
        self.asked(format!("send {} {message}", conversation.id));
        later(10, ())
    }
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    look: Prop<String>,
}

/// New Message in `look`, with what it ended with and what it asked shown as text.
#[component]
fn ComposeHarness(props: HarnessProps) -> impl IntoElement {
    let look = props.look.get_untracked();
    theme::install();
    theme::set_platform(Platform::ALL.into_iter().find(|p| p.name().eq_ignore_ascii_case(&look)));
    let calls = signal(Vec::new());
    let ended = signal(String::from("open"));
    // The people arrive a moment after the sheet shows, as the store's sorting hands them over.
    let known = signal(Vec::new());
    spawn(async move {
        timer(Duration::from_millis(5)).await;
        known.set(vec![
            Recipient::new(account_id(), "@maya:example.org".into(), Some("Maya Chen"), None),
            Recipient::new(account_id(), "@sam:example.org".into(), Some("Sam Ortiz"), None),
        ]);
    });
    let fake = Rc::new(Fake { calls });
    nsh_core::element::desktop::window().id("main").content(move || {
        let fake = fake.clone();
        view()
            .flex_1()
            .child(text(move || format!("ended:{}", ended.get())))
            .child(text(move || format!("calls:{}", calls.with(|c| c.join("|")))))
            .child(when(
                move || ended.with(|e| e == "open"),
                move || {
                    let on_done = move |done: Option<ConversationRef>| {
                        ended.set(done.map_or_else(|| "cancelled".to_owned(), |c| c.id))
                    };
                    new_message_with(fake.clone(), || vec![account()], known, Opening::default(), on_done)
                },
            ))
    })
}

fn start(look: Platform) -> Result<Headless, String> {
    let name = look.name().to_owned();
    let root = Root::new::<ComposeHarness>(move || HarnessProps { look: Prop::from(name.clone()) });
    let mut config = EngineConfig::new(root);
    if look.is_mobile() {
        config.viewport = Size::new(Points(390.0), Points(844.0));
    } else {
        config.viewport = Size::new(Points(1280.0), Points(800.0));
        config.environment.os = Os::Linux;
        config.environment.idiom = Idiom::Desktop;
    }
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for(&format!("text:{}", theme::cased_for(look, "New Message")))?;
    app.run_for(Duration::from_millis(20))?;
    Ok(app)
}

fn calls(app: &mut Headless) -> Result<String, String> {
    Ok(app.screen().texts().into_iter().find(|t| t.starts_with("calls:")).unwrap_or_default().to_owned())
}

const TO: &str = "label:To";
const SEND: &str = "label:Send";

#[test]
fn a_full_address_becomes_a_token_and_is_named() -> Result<(), String> {
    let mut app = start(Platform::Ios)?;
    app.type_text(TO, "zoe:example.org")?;
    app.submit(TO)?;
    app.run_for(Duration::from_millis(100))?;
    app.wait_for("label:Zoe Park")?;
    assert_eq!(app.screen().input_text(TO)?.unwrap_or_default(), "");
    assert!(!app.screen().shows("Open"), "no Open button: the Send arrow starts the chat");
    Ok(())
}

#[test]
fn a_name_still_coming_arrives_after_the_next_address() -> Result<(), String> {
    let mut app = start(Platform::Ios)?;
    app.type_text(TO, "yuki:example.org")?;
    app.submit(TO)?;
    app.run_for(Duration::from_millis(50))?;
    // A second address reruns the naming effect while Yuki's profile is still on its way.
    app.type_text(TO, "zoe:example.org")?;
    app.submit(TO)?;
    app.run_for(Duration::from_millis(500))?;
    app.wait_for("label:Zoe Park")?;
    app.wait_for("label:Yuki Tan")?;
    Ok(())
}

#[test]
fn what_isnt_an_address_says_how_to_write_one() -> Result<(), String> {
    let mut app = start(Platform::Ios)?;
    app.type_text(TO, "zzz")?;
    app.submit(TO)?;
    app.wait_for("text:Type their full address, like @maya:matrix.org.")?;
    assert!(!app.screen().matches("label:zzz")?, "nothing became a token");
    Ok(())
}

#[test]
fn the_group_name_shows_with_the_second_person_and_goes_with_them() -> Result<(), String> {
    let mut app = start(Platform::Android)?;
    app.type_text(TO, "maya,")?;
    app.wait_for("label:Maya Chen")?;
    assert!(!app.screen().matches("label:Group Name")?);
    app.type_text(TO, "sam,")?;
    app.wait_for("label:Sam Ortiz")?;
    app.wait_for("label:Group Name")?;
    app.wait_for("text:Create")?;
    // Backspace selects the last token, then removes it.
    app.press_key("backspace")?;
    app.press_key("backspace")?;
    app.wait_for_gone("label:Sam Ortiz", Duration::from_secs(2))?;
    app.wait_for_gone("label:Group Name", Duration::from_secs(2))?;
    Ok(())
}

#[test]
fn escape_cancels() -> Result<(), String> {
    let mut app = start(Platform::Gnome)?;
    app.type_text(TO, "maya,")?;
    app.press_key("escape")?;
    app.wait_for("text:ended:cancelled")?;
    Ok(())
}

#[test]
fn a_slow_answer_to_older_words_is_dropped() -> Result<(), String> {
    let mut app = start(Platform::MacOs)?;
    app.type_text(TO, "ma")?;
    // The first search goes after the pause, and answers late.
    app.run_for(Duration::from_millis(300))?;
    app.type_text(TO, "x")?;
    app.run_for(Duration::from_millis(3_000))?;
    app.wait_for("text:Max Fresh")?;
    assert!(!app.screen().shows("Mallory Stale"), "{:?}", app.screen().texts());
    let asked = calls(&mut app)?;
    assert!(asked.contains("search ma") && asked.contains("search max"), "{asked}");
    Ok(())
}

#[test]
fn create_starts_a_named_group_and_opens_it() -> Result<(), String> {
    let mut app = start(Platform::Windows)?;
    app.type_text(TO, "maya,")?;
    app.type_text(TO, "sam,")?;
    app.wait_for("label:Group Name")?;
    app.type_text("label:Group Name", "Weekend")?;
    app.press("text:Create")?;
    app.run_for(Duration::from_millis(200))?;
    app.wait_for("text:ended:!new:example.org")?;
    let asked = calls(&mut app)?;
    assert!(asked.contains("start @maya:example.org @sam:example.org name=Weekend message=-"), "{asked}");
    Ok(())
}

#[test]
fn a_message_turns_the_action_into_send() -> Result<(), String> {
    let mut app = start(Platform::Ios)?;
    app.type_text(TO, "maya,")?;
    app.type_text("label:Message", "Hello")?;
    app.press(SEND)?;
    app.run_for(Duration::from_millis(200))?;
    app.wait_for("text:ended:!new:example.org")?;
    let asked = calls(&mut app)?;
    assert!(asked.contains("start @maya:example.org name=- message=Hello"), "{asked}");
    Ok(())
}

#[test]
fn mod_return_starts_it_from_any_field() -> Result<(), String> {
    let mut app = start(Platform::Gnome)?;
    app.type_text(TO, "maya,")?;
    app.type_text("label:Message", "Hi")?;
    app.press_key("mod+enter")?;
    app.run_for(Duration::from_millis(200))?;
    app.wait_for("text:ended:!new:example.org")?;
    Ok(())
}

#[test]
fn the_send_arrow_opens_a_chat_without_a_message() -> Result<(), String> {
    for look in [Platform::Ios, Platform::MacOs, Platform::Android] {
        let mut app = start(look)?;
        app.type_text(TO, "maya,")?;
        app.wait_for("label:Maya Chen")?;
        assert!(!app.screen().shows("Create"), "{look:?}: Create is only for groups");
        app.press(SEND)?;
        app.run_for(Duration::from_millis(200))?;
        app.wait_for("text:ended:!new:example.org")?;
        let asked = calls(&mut app)?;
        assert!(asked.contains("start @maya:example.org name=- message=-"), "{look:?} {asked}");
    }
    Ok(())
}

#[test]
fn create_shows_for_a_new_group_and_gives_way_to_send() -> Result<(), String> {
    for look in [Platform::Ios, Platform::MacOs, Platform::Gnome, Platform::Windows] {
        let mut app = start(look)?;
        app.type_text(TO, "maya,")?;
        app.type_text(TO, "sam,")?;
        app.wait_for("text:Create")?;
        app.type_text("label:Message", "Hi all")?;
        app.wait_for_gone("text:Create", Duration::from_secs(2))?;
        app.wait_for(SEND)?;
    }
    Ok(())
}

#[test]
fn the_sheet_shows_before_the_people_arrive() -> Result<(), String> {
    let name = Platform::Ios.name().to_owned();
    let root = Root::new::<ComposeHarness>(move || HarnessProps { look: Prop::from(name.clone()) });
    let mut config = EngineConfig::new(root);
    config.viewport = Size::new(Points(390.0), Points(844.0));
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("text:New Message")?;
    app.type_text(TO, "may")?;
    app.run_for(Duration::from_millis(50))?;
    app.wait_for("text:Maya Chen")?;
    Ok(())
}
