//! Opens a conversation as someone who joined after it started, in a room that shows its history
//! only to members, and asks for older messages the way scrolling to the top does. Prints how
//! many requests it took for the timeline to say there's nothing more to load.
//!
//!   cargo run -p xenia-core --example history_start -- <user> <password> <room id>
//!
//! Uses a throwaway data folder and removes the account at the end.

#![recursion_limit = "256"]

#[path = "common/mod.rs"]
mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use xenia_core::*;

#[derive(Default)]
struct Rows(Mutex<Option<TimelineUpdate>>);

impl TimelineListener for Rows {
    fn on_update(&self, update: TimelineUpdate) {
        *self.0.lock().unwrap() = Some(update);
    }
    fn on_typing(&self, _: Vec<Reader>) {}
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let (user, password, room_id) = (args.next().unwrap(), args.next().unwrap(), args.next().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let (messenger, heard) =
        common::messenger(common::config(dir.path(), "history check"), Arc::new(common::Memory::default()));
    messenger.clone().start().await;
    let account = messenger.clone().add_account(common::matrix(&user, &password), common::plain()).await.unwrap();
    heard.conversations(|rooms| rooms.iter().any(|r| r.id == room_id)).await;

    let rows = Arc::new(Rows::default());
    let conversation = ConversationRef { account_id: account.id.clone(), id: room_id };
    let timeline = messenger.timeline(conversation, TimelineFocus::Live, rows.clone()).await.unwrap();
    let mut requests = 0;
    let started = std::time::Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let Some(update) = rows.0.lock().unwrap().clone() else { continue };
        if update.is_at_start || requests >= 60 {
            let messages = update.rows.iter().filter(|r| matches!(r, TimelineRow::Message { .. })).count();
            println!(
                "requests {requests}, at start {}, starts at join {}, {messages} messages shown, {:.1}s",
                update.is_at_start,
                update.history_starts_at_join,
                started.elapsed().as_secs_f32()
            );
            break;
        }
        if update.is_ready && !update.is_loading_older {
            requests += 1;
            timeline.load_older().await;
        }
    }
    messenger.remove_account(account.id).await.unwrap();
}
