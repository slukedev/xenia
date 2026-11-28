#![recursion_limit = "256"]
//! A headless run of the core against the local test server: signs in, waits for the list, opens
//! the first chat and sends a file, printing what the app would be told.
//!
//!   cargo run -p xenia-core --example smoke -- <path to a file to send>
//!
//! Uses a throwaway data folder and removes the account at the end.

#[path = "common/mod.rs"]
mod common;

use std::{sync::Arc, time::Duration};

use xenia_core::*;

struct Rows;

impl TimelineListener for Rows {
    fn on_update(&self, update: TimelineUpdate) {
        if let Some(TimelineRow::Message { message }) =
            update.rows.iter().rev().find(|r| matches!(r, TimelineRow::Message { .. }))
        {
            println!("newest: {:?} {:?}", message.send_state, std::mem::discriminant(&message.content));
        }
    }
    fn on_typing(&self, _: Vec<Reader>) {}
}

#[tokio::main]
async fn main() {
    let file = std::env::args().nth(1).expect("a file to send");
    let dir = tempfile::tempdir().unwrap();
    let (messenger, heard) =
        common::messenger(common::config(dir.path(), "smoke"), Arc::new(common::Memory::default()));
    messenger.clone().start().await;
    let account =
        messenger.clone().add_account(common::matrix("luke", "relay-dev-password"), common::plain()).await.unwrap();

    let rooms = heard.conversations(|rooms| rooms.iter().any(|r| r.is_dm)).await;
    let room = rooms.into_iter().find(|r| r.is_dm).unwrap();
    println!("sending to {}", room.name);
    let conversation = ConversationRef { account_id: room.account_id.clone(), id: room.id.clone() };
    let timeline = messenger.timeline(conversation, TimelineFocus::Live, Arc::new(Rows)).await.unwrap();
    let size = std::fs::metadata(&file).unwrap().len();
    let mime = if file.ends_with(".png") { "image/png" } else { "image/jpeg" };
    timeline
        .send_attachment(
            Attachment {
                path: file.clone(),
                filename: std::path::Path::new(&file).file_name().unwrap().to_string_lossy().into(),
                mimetype: mime.into(),
                size: Some(size),
                width: None,
                height: None,
                duration_ms: None,
                blurhash: None,
                caption: None,
                thumbnail_path: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    messenger.remove_account(account.id).await.unwrap();
}
