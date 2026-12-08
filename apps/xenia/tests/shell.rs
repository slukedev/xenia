//! The shell on a real engine signed in to the local test server's demo account: navigation in
//! each layout, the list's filters and context menu, the keyboard, and search. Skipped without a
//! Synapse on 127.0.0.1:8008 (`apps/xenia/scripts/demo.sh --servers` starts and seeds one).

use std::{sync::Arc, time::Duration};

use nsh_core::platform::{Idiom, Os};
use nsh_core::{
    element::{JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use xenia_app::{
    engine::{self, AppStore, Bridge, EngineOptions},
    theme::{self, Platform},
};
use xenia_core::AccountCredentials;

const LOCAL_SYNAPSE: &str = "http://localhost:8008";
const LOCAL_PASSWORD: &str = "relay-dev-password";
const SLOW: Duration = Duration::from_secs(60);
/// A seeded room every run has.
const ROOM: &str = "Weekend Trip";

#[derive(Clone)]
struct TestEngine(Arc<Bridge>);

impl PartialEq for TestEngine {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Rust only: a test's engine never crosses to JS.
impl JsValue for TestEngine {
    fn ts_type(_: &mut TsTypes) -> String {
        "never".to_owned()
    }

    fn from_js(_: JsIn<'_>) -> Result<Self, PropError> {
        Err(PropError("a test engine is Rust only".to_owned()))
    }

    fn to_js<'a>(&self, _: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Err(PropError("a test engine is Rust only".to_owned()))
    }
}

#[derive(Clone, PartialEq, Props)]
struct ShellProps {
    engine: Prop<Option<TestEngine>>,
    /// The dialect drawn (`Platform::name`).
    look: Prop<String>,
    /// Signs in to the demo account first.
    sign_in: Prop<bool>,
}

/// The app's own root in `look`, signing in first when asked.
#[component]
fn ShellHarness(props: ShellProps) -> impl IntoElement {
    let Some(engine) = props.engine.get_untracked() else { return view().into_element() };
    let look = props.look.get_untracked();
    theme::set_platform(Platform::ALL.into_iter().find(|p| p.name().eq_ignore_ascii_case(&look)));
    let store = AppStore::new(engine.0);
    if props.sign_in.get_untracked() {
        let credentials = AccountCredentials::Matrix {
            server: LOCAL_SYNAPSE.into(),
            username: "luke".into(),
            password: LOCAL_PASSWORD.into(),
        };
        let reply = store.add_account(credentials, None);
        spawn(async move {
            let _ = reply.await;
        });
    }
    xenia_app::root(store).into_element()
}

fn synapse_running() -> bool {
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], 8008).into(), Duration::from_millis(300)).is_ok()
}

fn start(options: EngineOptions, look: Platform, size: (f32, f32), sign_in: bool) -> Headless {
    let engine = TestEngine(Bridge::start(options));
    let look_is_mobile = look.is_mobile();
    let look = look.name().to_owned();
    let root = Root::new::<ShellHarness>(move || ShellProps {
        engine: Prop::from(Some(engine.clone())),
        look: Prop::from(look.clone()),
        sign_in: Prop::from(sign_in),
    });
    let mut config = EngineConfig::new(root);
    config.viewport = Size::new(Points(size.0), Points(size.1));
    // Phones are phones; the other looks run as the Linux desktop this test runs on.
    if !look_is_mobile {
        config.environment.os = Os::Linux;
        config.environment.idiom = Idiom::Desktop;
    }
    Headless::start(config).expect("the engine starts")
}

/// The command palette's field.
const PALETTE_FIELD: &str = "id:command-palette >> label:Commands";
/// The search field in the window's chrome (the Mac's toolbar, Windows' title bar, a tablet's list).
const CHROME_FIELD: &str = "id:search-everything >> label:Search";
/// GNOME's search bar.
const SEARCH_BAR: &str = "id:search-bar >> label:Search";
/// The phone search page's field.
const PHONE_FIELD: &str = "id:search-field >> label:Search";

const WIDE: (f32, f32) = (1280.0, 800.0);
const PHONE: (f32, f32) = (390.0, 844.0);

/// Signed in, the list loaded, in `look` at `size`.
fn signed_in(look: Platform, size: (f32, f32)) -> Result<Option<(Headless, tempfile::TempDir)>, String> {
    if !synapse_running() {
        eprintln!("skipped: no local Synapse on 127.0.0.1:8008");
        return Ok(None);
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(dir.path()), look, size, true);
    app.wait_for_within(&format!("text:{ROOM}"), SLOW)?;
    Ok(Some((app, dir)))
}

#[test]
fn every_look_draws_its_shell_and_binds_its_keys() -> Result<(), String> {
    if !synapse_running() {
        eprintln!("skipped: no local Synapse on 127.0.0.1:8008");
        return Ok(());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let options = engine::ephemeral_options(dir.path());
    {
        let mut first = start(options.clone(), Platform::Gnome, WIDE, true);
        first.wait_for_within(&format!("text:{ROOM}"), SLOW)?;
    }
    // The same folders and keyring: each look opens on the account already there.
    for look in Platform::ALL {
        for size in [WIDE, PHONE] {
            let mut app = start(options.clone(), look, size, false);
            app.wait_for_within(&format!("text:{ROOM}"), SLOW)
                .map_err(|e| format!("{} at {size:?}: {e}", look.name()))?;
            if size == WIDE && !look.is_mobile() {
                app.wait_for("id:no-conversation")?;
            }
        }
    }
    Ok(())
}

#[test]
fn wide_windows_open_a_conversation_beside_the_list() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::MacOs, WIDE)? else { return Ok(()) };
    app.wait_for("text:No Conversation Selected")?;
    app.press(&format!("text:{ROOM}"))?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.wait_for_gone("text:No Conversation Selected", SLOW)?;
    // The list stays beside it.
    assert!(app.screen().shows("All Messages"));
    Ok(())
}

#[test]
fn phones_push_a_conversation_and_back_returns_to_the_list() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Ios, PHONE)? else { return Ok(()) };
    app.press(&format!("text:{ROOM}"))?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.back()?;
    app.wait_for_gone("id:conversation", SLOW)?;
    app.wait_for(&format!("text:{ROOM}"))?;
    Ok(())
}

#[test]
fn the_unread_filter_shows_a_chip_that_clears_it() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Gnome, WIDE)? else { return Ok(()) };
    app.press("label:Filter")?;
    app.press("text:Unread")?;
    app.wait_for("label:Unread, clear filter")?;
    app.wait_for("label:Filter, on")?;
    app.press("label:Unread, clear filter")?;
    app.wait_for_gone("label:Unread, clear filter", SLOW)?;
    app.wait_for("label:Filter")?;
    Ok(())
}

#[test]
fn the_context_menu_pins_and_unpins() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Windows, WIDE)? else { return Ok(()) };
    app.right_click(&format!("text:{ROOM}"))?;
    app.wait_for("text:/^Mark as ([Rr]ead|[Uu]nread)$/")?;
    let (first, second) = if app.screen().shows("Unpin") { ("Unpin", "Pin") } else { ("Pin", "Unpin") };
    app.press(&format!("text:{first}"))?;
    app.wait_for_gone(&format!("text:{first}"), SLOW)?;
    // The change shows at once: the menu offers the other way now.
    app.right_click(&format!("text:{ROOM}"))?;
    app.wait_for(&format!("text:{second}"))?;
    app.press(&format!("text:{second}"))?;
    app.wait_for_gone(&format!("text:{second}"), SLOW)?;
    Ok(())
}

#[test]
fn the_mac_searches_from_its_toolbar_and_a_suggestion_opens() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::MacOs, WIDE)? else { return Ok(()) };
    // No conversation open: the toolbar's field holds the window's search.
    app.wait_for(CHROME_FIELD)?;
    app.press_key("ctrl+alt+f")?;
    // A query with no answer, replaced at once by one with: only the newer one's results show.
    app.type_text(CHROME_FIELD, "zzqx")?;
    app.clear(CHROME_FIELD)?;
    app.type_text(CHROME_FIELD, "weekend")?;
    app.wait_for_within("id:suggestions >> text:Top Hit", SLOW)?;
    assert!(!app.screen().shows("No Results"), "a stale answer replaced the newer one");
    app.press_key("enter")?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.wait_for_gone("id:suggestions", SLOW)?;
    // The field stays in the toolbar beside the open conversation; a message hit opens at it.
    app.type_text(CHROME_FIELD, "ewoldsen")?;
    app.wait_for_within("id:suggestions >> text:Messages", SLOW)?;
    app.press("id:suggestions >> label:/Ewoldsen/")?;
    app.wait_for_gone("id:suggestions", SLOW)?;
    Ok(())
}

#[test]
fn escape_closes_the_suggestions_and_clears_the_field() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::MacOs, WIDE)? else { return Ok(()) };
    app.type_text(CHROME_FIELD, "weekend")?;
    app.wait_for_within("id:suggestions >> text:Top Hit", SLOW)?;
    app.press_key("escape")?;
    app.wait_for_gone("id:suggestions", SLOW)?;
    assert_eq!(app.screen().input_text(CHROME_FIELD)?, Some(""));
    Ok(())
}

#[test]
fn windows_searches_from_the_title_bar_and_the_arrows_move_the_pill() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Windows, WIDE)? else { return Ok(()) };
    app.type_text(CHROME_FIELD, "e")?;
    app.wait_for_within("id:suggestions >> text:Conversations", SLOW)?;
    let first = "id:suggestions >> text:Top Hit";
    app.wait_for(first)?;
    let rows = app.screen().count("id:suggestions >> role:button")?;
    assert!(rows > 1, "the flyout lists more than one suggestion");
    let highlighted = |app: &Headless| -> Result<usize, String> {
        let mut at = None;
        for i in 0..rows {
            if app.screen().selected(&format!("id:suggestions >> role:button >> nth={i}"))? {
                at = Some(i);
            }
        }
        at.ok_or_else(|| "nothing highlighted".to_owned())
    };
    assert_eq!(highlighted(&app)?, 0, "the first suggestion starts highlighted");
    app.press_key("down")?;
    assert_eq!(highlighted(&app)?, 1, "Down moves the highlight");
    app.press_key("up")?;
    assert_eq!(highlighted(&app)?, 0, "Up moves it back");
    app.press_key("enter")?;
    app.wait_for_within("id:conversation", SLOW)?;
    Ok(())
}

#[test]
fn gnome_slides_in_a_search_bar_that_filters_the_list_and_finds_messages() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Gnome, WIDE)? else { return Ok(()) };
    assert!(!app.screen().matches(SEARCH_BAR)?, "the bar waits for Search");
    // Ctrl+F with no conversation open is Search; the bar takes the keyboard as it opens.
    app.press_key("ctrl+f")?;
    app.wait_for(SEARCH_BAR)?;
    app.type_text(SEARCH_BAR, "ewoldsen")?;
    app.wait_for_within("id:message-results >> text:Messages", SLOW)?;
    app.wait_for_within("id:message-results >> label:/Ewoldsen/", SLOW)?;
    // The list itself narrows to what matches.
    app.wait_for_gone(&format!("id:conversation-list >> text:{ROOM}"), SLOW)?;
    app.press_key("escape")?;
    app.wait_for_gone(SEARCH_BAR, SLOW)?;
    app.wait_for_within(&format!("id:conversation-list >> text:{ROOM}"), SLOW)?;
    // The search button opens it too.
    app.press("label:Search")?;
    app.wait_for(SEARCH_BAR)?;
    Ok(())
}

#[test]
fn gnome_keeps_preferences_in_the_primary_menu_at_the_end() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Gnome, WIDE)? else { return Ok(()) };
    app.wait_for("label:Main Menu")?;
    assert!(!app.screen().matches("label:Settings")?, "no gear in the sidebar");
    app.press("label:Main Menu")?;
    app.press("text:Settings")?;
    app.wait_for_within("id:settings", SLOW)?;
    Ok(())
}

#[test]
fn the_command_palette_runs_commands_and_searches_nothing() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::MacOs, WIDE)? else { return Ok(()) };
    app.press_key("ctrl+k")?;
    app.wait_for(PALETTE_FIELD)?;
    app.type_text(PALETTE_FIELD, "new")?;
    app.wait_for("id:command-palette >> text:New Message")?;
    app.wait_for("id:command-palette >> text:New Group")?;
    app.clear(PALETTE_FIELD)?;
    app.type_text(PALETTE_FIELD, "weekend")?;
    app.wait_for("id:command-palette >> text:No Commands")?;
    assert!(!app.screen().shows("Top Hit"), "the palette is not search");
    // Escape clears the query, then closes.
    app.press_key("escape")?;
    app.press_key("escape")?;
    app.wait_for_gone(PALETTE_FIELD, SLOW)?;
    Ok(())
}

#[test]
fn windows_titles_the_inspector() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Windows, WIDE)? else { return Ok(()) };
    app.press(&format!("text:{ROOM}"))?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.press("label:Details")?;
    app.wait_for_within("text:Details", SLOW)?;
    Ok(())
}

#[test]
fn the_android_rail_labels_its_destinations_and_starts_chats_from_its_top() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Android, WIDE)? else { return Ok(()) };
    app.wait_for("label:/^All/")?;
    app.wait_for("text:All")?;
    app.wait_for("label:Settings")?;
    app.press("label:Start chat")?;
    app.wait_for_within("text:/^New [Mm]essage$/", SLOW)?;
    Ok(())
}

#[test]
fn ios_opens_details_from_the_name_under_the_face() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Ios, PHONE)? else { return Ok(()) };
    app.press(&format!("text:{ROOM}"))?;
    app.wait_for_within("id:conversation", SLOW)?;
    assert!(!app.screen().matches("label:Details")?, "no separate Details button");
    app.press("id:conversation-name")?;
    app.wait_for_within("text:Details", SLOW)?;
    Ok(())
}

#[test]
fn phones_search_on_a_page_of_their_own() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Android, PHONE)? else { return Ok(()) };
    app.press("label:Search")?;
    app.wait_for(PHONE_FIELD)?;
    // The field has the keyboard once the page is in.
    app.wait(Duration::from_millis(600))?;
    app.press_key("w")?;
    assert_eq!(app.screen().input_text(PHONE_FIELD)?, Some("w"));
    app.clear(PHONE_FIELD)?;
    app.type_text(PHONE_FIELD, "weekend")?;
    app.wait_for_within("text:Top Hit", SLOW)?;
    app.back()?;
    app.wait_for_gone("text:Top Hit", SLOW)?;
    Ok(())
}

#[test]
fn keyboard_moves_between_conversations_and_sources() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Gnome, WIDE)? else { return Ok(()) };
    app.press_key("ctrl+tab")?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.press_key("ctrl+shift+tab")?;
    app.wait_for("id:conversation")?;
    // F9 folds the sidebar away and back.
    app.wait_for("label:Hide Sidebar")?;
    app.press_key("f9")?;
    app.wait_for("label:Show Sidebar")?;
    app.press_key("f9")?;
    app.wait_for("label:Hide Sidebar")?;
    Ok(())
}

#[test]
fn search_in_conversation_finds_a_message_and_closes() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Gnome, WIDE)? else { return Ok(()) };
    app.press(&format!("text:{ROOM}"))?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.press_key("ctrl+f")?;
    app.wait_for("id:find-in-conversation")?;
    let field = "id:find-in-conversation >> label:Search Messages";
    app.type_text(field, "tacos")?;
    app.wait_for_within("id:find-in-conversation >> label:/tacos/", SLOW)?;
    // A typed filter becomes a chip and leaves the words.
    app.clear(field)?;
    app.type_text(field, "from:me ")?;
    app.wait_for_within("id:find-in-conversation >> label:/coffee/", SLOW)?;
    app.press("id:find-in-conversation >> label:Done")?;
    app.wait_for_gone("id:find-in-conversation", SLOW)?;
    Ok(())
}

#[test]
fn phones_search_a_conversation_from_its_header() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Ios, PHONE)? else { return Ok(()) };
    app.press(&format!("text:{ROOM}"))?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.press("label:Search in Conversation")?;
    app.wait_for("id:find-in-conversation")?;
    app.type_text("id:find-in-conversation >> label:Search Messages", "Ewoldsen")?;
    app.wait_for_within("id:find-in-conversation >> label:/Ewoldsen/", SLOW)?;
    Ok(())
}

#[test]
fn browse_rooms_lists_and_searches_the_directory() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Ios, PHONE)? else { return Ok(()) };
    app.press("label:Account")?;
    app.press("text:Browse Rooms")?;
    app.wait_for("id:browse-rooms")?;
    // The local server may refuse to publish rooms; then the directory is empty, and says so.
    app.wait_until("the directory", SLOW, |s| s.shows("Xenia Community") || s.shows("No Public Rooms"))?;
    if app.screen().shows("Xenia Community") {
        app.type_text("id:browse-rooms >> label:Search Rooms", "design")?;
        app.wait_for_within("text:Matrix Design", SLOW)?;
        app.wait_for_gone("text:Xenia Community", SLOW)?;
    }
    // A full address can be joined as typed.
    app.clear("id:browse-rooms >> label:Search Rooms")?;
    app.type_text("id:browse-rooms >> label:Search Rooms", "#nowhere:localhost")?;
    app.wait_for("label:Join #nowhere:localhost")?;
    Ok(())
}

#[test]
fn pins_show_as_photos_and_move() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::MacOs, WIDE)? else { return Ok(()) };
    // A menu the system shows (a Mac's) is read and chosen as a menu; one drawn in views as text.
    fn offers(app: &Headless, label: &str) -> bool {
        match app.menu() {
            Some(entries) => entries.iter().any(|e| e.label == label),
            None => app.screen().shows(label),
        }
    }
    fn choose(app: &mut Headless, label: &str) -> Result<(), String> {
        if app.menu().is_some() { app.choose_menu_item(label) } else { app.press(&format!("text:{label}")) }
    }
    let tile = |name: &str| format!("id:pinned >> label:/^{name}, Pinned/");
    // The list fills in after the pins.
    app.wait_for_within("text:Design Crit", SLOW)?;
    for name in [ROOM, "Design Crit"] {
        if app.screen().count(&tile(name))? == 0 {
            app.right_click(&format!("id:conversation-list >> label:/^{name}/ >> nth=0"))?;
            choose(&mut app, "Pin")?;
            app.wait_for_within(&tile(name), SLOW)?;
        }
    }
    app.right_click(&tile(ROOM))?;
    let step = if offers(&app, "Move Right") { "Move Right" } else { "Move Left" };
    assert!(offers(&app, step), "the pin's menu offers no move");
    choose(&mut app, step)?;
    // The other way is offered now.
    let back = if step == "Move Right" { "Move Left" } else { "Move Right" };
    app.right_click(&tile(ROOM))?;
    assert!(offers(&app, back), "{ROOM} didn't move");
    if app.menu().is_some() {
        app.close_menu()?;
    } else {
        app.press_key("escape")?;
    }
    for name in [ROOM, "Design Crit"] {
        app.right_click(&tile(name))?;
        choose(&mut app, "Unpin")?;
        app.wait_for_gone(&tile(name), SLOW)?;
    }
    Ok(())
}

#[test]
fn arrow_keys_walk_the_list() -> Result<(), String> {
    let Some((mut app, _dir)) = signed_in(Platform::Gnome, WIDE)? else { return Ok(()) };
    app.press(&format!("text:{ROOM}"))?;
    app.wait_for_within(&format!("id:conversation >> text:{ROOM}"), SLOW)?;
    app.press_key("down")?;
    app.wait_for_gone(&format!("id:conversation >> text:{ROOM}"), SLOW)?;
    app.press_key("up")?;
    app.wait_for_within(&format!("id:conversation >> text:{ROOM}"), SLOW)?;
    Ok(())
}

#[test]
fn files_dropped_on_a_row_wait_in_its_composer() -> Result<(), String> {
    let Some((mut app, dir)) = signed_in(Platform::Gnome, WIDE)? else { return Ok(()) };
    let file = dir.path().join("packing-list.txt");
    std::fs::write(&file, "tent, stove").map_err(|e| e.to_string())?;
    let uri = format!("file://{}", file.display());
    app.drop_files(&format!("id:conversation-list >> label:/^{ROOM}/ >> nth=0"), vec![uri])?;
    app.wait_for_within("id:conversation", SLOW)?;
    app.wait_for_within("text:/packing-list/", SLOW)?;
    Ok(())
}
