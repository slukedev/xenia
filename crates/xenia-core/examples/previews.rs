#![recursion_limit = "256"]
//! Signs in to the local test server from a fresh data folder and prints the conversation list's
//! preview for every room, as a first launch would show it. Sends nothing.
//!
//!   cargo run -p xenia-core --example previews
//!
//! Uses a throwaway data folder and removes the account at the end.

#[path = "common/mod.rs"]
mod common;

use std::{sync::Arc, time::Duration};

use xenia_core::*;

fn describe(preview: &RoomPreview) -> String {
    match preview {
        RoomPreview::Invite { inviter } => format!("invite from {inviter:?}"),
        RoomPreview::Empty { .. } => "EMPTY (No messages yet)".into(),
        RoomPreview::Message { sender, body, .. } => {
            format!("message {sender:?}: {}", body.text().unwrap_or("(media)"))
        }
        RoomPreview::Note { note } => format!("note {note:?}"),
    }
}

#[tokio::main]
async fn main() {
    let dir = tempfile::tempdir().unwrap();
    let (messenger, heard) =
        common::messenger(common::config(dir.path(), "previews check"), Arc::new(common::Memory::default()));
    messenger.clone().start().await;
    let account =
        messenger.clone().add_account(common::matrix("luke", "relay-dev-password"), common::plain()).await.unwrap();
    heard.conversations(|_| true).await;
    // Give late previews (found by looking further back) a moment to arrive.
    tokio::time::sleep(Duration::from_secs(5)).await;

    let rooms = heard.conversations(|_| true).await;
    for room in &rooms {
        println!("{:<28} {}", room.name, describe(&room.preview));
    }
    let empty = rooms.iter().filter(|r| matches!(r.preview, RoomPreview::Empty { .. })).count();
    println!("{} rooms, {empty} without a preview", rooms.len());
    messenger.remove_account(account.id).await.unwrap();
}
