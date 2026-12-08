//! The words lists put the core's values in: a row's preview, its time, filters, the connection.

use xenia_core::{
    Body, ConnectionState, ConversationSummary, ListFilter, MembershipNote, Note, PreviewSender, RoomPreview, Scope,
};

use crate::ui::Icon;

/// One line for a list, a quote or a notification. `sender` prefixes emotes ("Maya waves").
pub fn body_preview(body: &Body, sender: Option<&str>) -> String {
    match body {
        Body::Text { text } | Body::Notice { text } => text.clone(),
        Body::Emote { text } => sender.map_or_else(|| text.clone(), |s| format!("{s} {text}")),
        Body::Image { caption } => caption.clone().unwrap_or_else(|| "Photo".into()),
        Body::Video { caption } => caption.clone().unwrap_or_else(|| "Video".into()),
        Body::Audio { caption } => caption.clone().unwrap_or_else(|| "Audio".into()),
        Body::Voice => "Voice Message".into(),
        Body::File { name, caption } => caption.clone().unwrap_or_else(|| name.clone()),
        Body::Sticker { description } if description.is_empty() => "Sticker".into(),
        Body::Sticker { description } => description.clone(),
        Body::Poll { question } => format!("Poll: {question}"),
        Body::Location => "Location".into(),
        Body::Gallery { count } if *count == 1 => "1 Photo".into(),
        Body::Gallery { count } => format!("{count} Photos"),
        Body::Deleted => "Message deleted".into(),
        Body::Encrypted => "Encrypted message".into(),
        Body::Unsupported => "Message".into(),
        Body::Invite => "Invited you".into(),
    }
}

/// The glyph that stands in for media in previews.
pub fn body_icon(body: &Body) -> Option<Icon> {
    Some(match body {
        Body::Image { .. } | Body::Gallery { .. } => Icon::Photo,
        Body::Video { .. } => Icon::Video,
        Body::Audio { .. } | Body::Voice => Icon::Mic,
        Body::File { .. } => Icon::File,
        Body::Location => Icon::Location,
        Body::Poll { .. } => Icon::Poll,
        Body::Encrypted => Icon::Lock,
        _ => return None,
    })
}

pub fn note(note: &Note) -> String {
    let by = |by: &str, you: bool| if you { "You".to_owned() } else { by.to_owned() };
    match note {
        Note::Membership { name, is_you, change } => membership(name, *is_you, *change),
        Note::Renamed { old_name, new_name } => format!("{old_name} is now {new_name}"),
        Note::RoomNamed { by: who, by_you, name } => {
            format!("{} named the conversation \u{201c}{name}\u{201d}", by(who, *by_you))
        }
        Note::TopicChanged { by: who, by_you } => format!("{} changed the topic", by(who, *by_you)),
        Note::PhotoChanged { by: who, by_you } => format!("{} changed the conversation photo", by(who, *by_you)),
        Note::EncryptionEnabled => "Messages in this conversation are end-to-end encrypted".into(),
        Note::Created { by: who, by_you } => format!("{} started the conversation", by(who, *by_you)),
        Note::CallStarted { by: who, by_you } => format!("{} started a call", by(who, *by_you)),
    }
}

fn membership(name: &str, you: bool, change: MembershipNote) -> String {
    let who = if you { "You" } else { name };
    match change {
        MembershipNote::Joined => format!("{who} joined"),
        MembershipNote::Left => format!("{who} left"),
        MembershipNote::Invited if you => "You were invited".into(),
        MembershipNote::Invited => format!("{name} was invited"),
        MembershipNote::DeclinedInvite => format!("{who} declined the invitation"),
        MembershipNote::InviteWithdrawn if you => "Your invitation was withdrawn".into(),
        MembershipNote::InviteWithdrawn => format!("{name}\u{2019}s invitation was withdrawn"),
        MembershipNote::Removed if you => "You were removed".into(),
        MembershipNote::Removed => format!("{name} was removed"),
        MembershipNote::Banned if you => "You were banned".into(),
        MembershipNote::Banned => format!("{name} was banned"),
        MembershipNote::RemovedAndBanned if you => "You were removed and banned".into(),
        MembershipNote::RemovedAndBanned => format!("{name} was removed and banned"),
        MembershipNote::Unbanned if you => "You were unbanned".into(),
        MembershipNote::Unbanned => format!("{name} was unbanned"),
        MembershipNote::AskedToJoin => format!("{who} asked to join"),
    }
}

/// A row's second line, and the glyph for its media.
pub fn row_preview(room: &ConversationSummary) -> (String, Option<Icon>) {
    match &room.preview {
        RoomPreview::Invite { inviter } => {
            let who = inviter.clone().or_else(|| room.inviter_id.clone());
            (who.map_or_else(|| "You were invited".into(), |w| format!("{w} invited you")), None)
        }
        RoomPreview::Empty { is_encrypted: true } => ("Encrypted conversation".into(), None),
        RoomPreview::Empty { is_encrypted: false } => ("No messages yet".into(), None),
        RoomPreview::Note { note: n } => (note(n), None),
        RoomPreview::Message { sender, body, .. } => {
            let emote = matches!(body, Body::Emote { .. });
            let (prefix, name) = match sender {
                Some(PreviewSender::You) => (Some("You:".to_owned()), "You".to_owned()),
                Some(PreviewSender::Other { first_name }) => (Some(format!("{first_name}:")), first_name.clone()),
                None => (None, room.name.clone()),
            };
            let text = body_preview(body, Some(&name));
            let line = match prefix.filter(|_| !emote) {
                Some(prefix) => format!("{prefix} {text}"),
                None => text,
            };
            (line, body_icon(body))
        }
    }
}

/// A list's notice while the connection isn't normal; nothing when all is well.
pub fn connection(state: ConnectionState) -> Option<&'static str> {
    match state {
        ConnectionState::Connected => None,
        ConnectionState::Connecting => Some("Connecting\u{2026}"),
        ConnectionState::Offline => Some("Offline. Messages send when you reconnect."),
        ConnectionState::Error => Some("Can\u{2019}t reach your server right now"),
    }
}

pub fn filter_name(filter: ListFilter) -> &'static str {
    match filter {
        ListFilter::All => "All",
        ListFilter::Unread => "Unread",
        ListFilter::Pinned => "Pinned",
        ListFilter::Archived => "Archived",
    }
}

pub fn filter_icon(filter: ListFilter) -> Icon {
    match filter {
        ListFilter::All => Icon::Inbox,
        ListFilter::Unread => Icon::Chat,
        ListFilter::Pinned => Icon::Pin,
        ListFilter::Archived => Icon::Archive,
    }
}

pub fn kind_name(kind: Scope) -> &'static str {
    match kind {
        Scope::Chats => "Chats",
        Scope::Rooms => "Rooms",
    }
}

pub fn kind_icon(kind: Scope) -> Icon {
    match kind {
        Scope::Chats => Icon::Chats,
        Scope::Rooms => Icon::Hash,
    }
}

/// "3 conversations, 1 unread".
pub fn archived(count: u32, unread: u32) -> String {
    let total = if count == 1 { "1 conversation".to_owned() } else { format!("{count} conversations") };
    if unread > 0 { format!("{total}, {unread} unread") } else { total }
}
