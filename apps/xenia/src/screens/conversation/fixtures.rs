//! Made-up conversations for the preview root and tests, and a [`Backend`] that acts on them the
//! way the core would: sends appear at once, then are sent; reactions toggle; older history
//! comes in pages. No account, network or secret is involved.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use tokio::sync::mpsc;
use xenia_core::{
    AccountId, Attachment, ComposedMessage, ConversationRef, Delivery, EditableText, EncryptionProtocol,
    EncryptionState, LinkPreview, MediaInfo, MembershipNote, MessageContent, Note, NoteLine, PollAnswer, Reaction,
    ReadReceipt, ReadReceipts, Reader, ReplyPreview, ReplyState, RichBlock, RichSpan, RunPosition, SendState,
    SenderTrust, TextKind, TimelineMessage, TimelineRow, TimelineUpdate,
};

use super::model::{Backend, Feed, ready};
use crate::engine::Reply;

pub const NOW_MS: i64 = 1_765_100_000_000;

pub fn conversation() -> ConversationRef {
    ConversationRef { account_id: account(), id: "!preview:example.org".into() }
}

/// An account id for made-up data: apps never build one, so it comes through serde.
pub fn account() -> AccountId {
    use serde::{Deserialize, de::IntoDeserializer, de::value::Error};
    let id: serde::de::value::StrDeserializer<'_, Error> = "6F9619FF-8B86-D011-B42D-00C04FC964FF".into_deserializer();
    AccountId::deserialize(id).unwrap_or_else(|_| unreachable!("a string is an account id"))
}

pub fn update(rows: Vec<TimelineRow>) -> TimelineUpdate {
    TimelineUpdate {
        rows,
        is_ready: true,
        is_loading_older: false,
        is_at_start: false,
        history_starts_at_join: false,
        is_at_end: true,
        focused_row_id: None,
        encryption: EncryptionState::Encrypted { protocol: EncryptionProtocol::Megolm },
    }
}

pub fn message(id: &str, sender: &str, own: bool, content: MessageContent) -> TimelineMessage {
    TimelineMessage {
        id: id.into(),
        event_id: Some(format!("$event-{id}")),
        sender_id: format!("@{}:example.org", sender.to_lowercase()),
        sender_name: sender.into(),
        sender_avatar_url: None,
        is_own: own,
        timestamp_ms: NOW_MS,
        content,
        is_edited: false,
        mentions_me: false,
        send_state: SendState::Sent,
        sender_trust: SenderTrust::NotApplicable,
        reactions: Vec::new(),
        reply: None,
        thread: None,
        read_by: Vec::new(),
        can_edit: own,
        can_reply: true,
        can_forward: true,
        can_redact: own,
        is_pinned: false,
        run: RunPosition { is_first: true, is_last: true },
        show_sender: !own,
        delivery: None,
        seen: None,
        is_highlighted: false,
    }
}

pub fn text(body: &str) -> MessageContent {
    MessageContent::Text {
        blocks: vec![RichBlock::Paragraph { spans: vec![RichSpan { text: body.into(), ..RichSpan::default() }] }],
        plain: body.into(),
        kind: TextKind::Normal,
        is_jumbo: false,
    }
}

pub fn text_row(id: &str, sender: &str, body: &str, own: bool) -> TimelineRow {
    TimelineRow::Message { message: message(id, sender, own, text(body)) }
}

fn reader(name: &str) -> Reader {
    Reader { user_id: format!("@{}:example.org", name.to_lowercase()), name: name.into(), avatar_url: None }
}

/// A poll with `answers`, nobody having voted.
pub fn poll_message(
    id: &str,
    sender: &str,
    own: bool,
    question: &str,
    answers: &[String],
    disclosed: bool,
) -> TimelineMessage {
    let answers = answers
        .iter()
        .enumerate()
        .map(|(i, a)| PollAnswer {
            id: format!("answer-{i}"),
            text: a.clone(),
            votes: 0,
            is_mine: false,
            voters: Vec::new(),
            is_winner: false,
        })
        .collect();
    let mut m = message(
        id,
        sender,
        own,
        MessageContent::Poll {
            question: question.into(),
            answers,
            is_disclosed: disclosed,
            max_selections: 1,
            voter_count: 0,
            is_ended: false,
            can_end: own,
        },
    );
    m.can_edit = false;
    m
}

fn at(mut row: TimelineRow, minutes_ago: i64, first: bool, last: bool) -> TimelineRow {
    if let TimelineRow::Message { message } = &mut row {
        message.timestamp_ms = NOW_MS - minutes_ago * 60_000;
        message.run = RunPosition { is_first: first, is_last: last };
        message.show_sender = !message.is_own && first;
    }
    row
}

/// A group conversation with most of what a timeline shows.
pub fn sample() -> Vec<TimelineRow> {
    let span = |t: &str| RichSpan { text: t.into(), ..RichSpan::default() };
    let rich = MessageContent::Text {
        blocks: vec![
            RichBlock::Paragraph {
                spans: vec![
                    span("The notes are "),
                    RichSpan {
                        text: "here".into(),
                        link: Some("https://example.org/notes".into()),
                        ..RichSpan::default()
                    },
                    span(", and the build needs "),
                    RichSpan { text: "cargo fmt".into(), code: true, ..RichSpan::default() },
                    span(" first."),
                ],
            },
            RichBlock::Quote { spans: vec![span("Ship it when it feels right.")] },
        ],
        plain: "The notes are here, and the build needs cargo fmt first.".into(),
        kind: TextKind::Normal,
        is_jumbo: false,
    };
    let mut reply = message("m6", "You", true, text("Yes, at the café on 5th"));
    reply.reply = Some(ReplyPreview {
        event_id: "$event-m4".into(),
        sender_id: Some("@maya:example.org".into()),
        sender_name: Some("Maya".into()),
        is_own: false,
        body: Some(xenia_core::Body::Text { text: "Are we still on for Friday?".into() }),
        state: ReplyState::Ready,
    });
    reply.delivery = Some(Delivery { is_read: true, readers: vec![reader("Maya")] });
    let mut liked = message("m4", "Maya", false, text("Are we still on for Friday?"));
    liked.reactions = vec![
        Reaction {
            key: "\u{2764}\u{fe0f}".into(),
            count: 2,
            is_mine: true,
            sender_names: vec!["You".into(), "Jonas".into()],
        },
        Reaction { key: "\u{1f44d}".into(), count: 1, is_mine: false, sender_names: vec!["Jonas".into()] },
    ];
    let photo = MessageContent::Image {
        media: MediaInfo {
            source: "fixture:photo".into(),
            thumbnail: None,
            width: 1200,
            height: 800,
            blurhash: None,
            mimetype: Some("image/jpeg".into()),
            size: Some(240_000),
            filename: "harbor.jpg".into(),
        },
        caption: None,
    };
    let file = MessageContent::File {
        source: "fixture:file".into(),
        filename: "Itinerary.pdf".into(),
        size: Some(182_000),
        mimetype: Some("application/pdf".into()),
        caption: None,
    };
    let mut poll = poll_message(
        "p1",
        "Jonas",
        false,
        "Where should we eat after?",
        &["Harbor Café".to_owned(), "Noodle Bar".to_owned(), "Anywhere warm".to_owned()],
        true,
    );
    if let MessageContent::Poll { answers, voter_count, .. } = &mut poll.content {
        answers[0].votes = 2;
        answers[0].voters = vec![reader("Maya"), reader("Jonas")];
        answers[1].votes = 1;
        answers[1].voters = vec![reader("Priya")];
        *voter_count = 3;
    }
    let voice = MessageContent::Audio {
        source: "fixture:voice".into(),
        filename: "Voice message.ogg".into(),
        duration_ms: Some(14_000),
        size: Some(52_000),
        mimetype: Some("audio/ogg".into()),
        is_voice: true,
        caption: None,
    };
    let mut failed = message("m9", "You", true, text("Running five minutes late"));
    failed.send_state = SendState::Failed;
    vec![
        TimelineRow::Start { id: "start".into() },
        TimelineRow::Header { id: "h1".into(), timestamp_ms: NOW_MS - 26 * 60 * 60_000 },
        TimelineRow::Note {
            line: NoteLine {
                id: "n1".into(),
                timestamp_ms: NOW_MS - 26 * 60 * 60_000,
                note: Note::Membership { name: "Jonas".into(), is_you: false, change: MembershipNote::Joined },
            },
        },
        at(text_row("m1", "Jonas", "Morning. Did anyone book the table?", false), 25 * 60, true, true),
        at(TimelineRow::Message { message: message("m2", "Maya", false, rich) }, 24 * 60, true, false),
        at(TimelineRow::Message { message: message("m3", "Maya", false, photo) }, 24 * 60, false, true),
        TimelineRow::Header { id: "h2".into(), timestamp_ms: NOW_MS - 40 * 60_000 },
        at(TimelineRow::Message { message: liked }, 40, true, true),
        at(TimelineRow::Message { message: message("m5", "Jonas", false, file) }, 38, true, true),
        at(TimelineRow::Message { message: poll }, 36, true, true),
        at(TimelineRow::Message { message: message("a1", "Maya", false, voice) }, 35, true, false),
        at(text_row("l1", "Maya", "This one? https://harbor.example/cafe", false), 35, false, true),
        TimelineRow::ReadMarker { id: "read".into() },
        at(TimelineRow::Message { message: reply }, 30, true, false),
        at(text_row("m7", "You", "I booked it for seven", true), 30, false, true),
        at(TimelineRow::Message { message: failed }, 2, true, true),
    ]
}

/// A one-to-one conversation's history, `n` messages, for scrolling.
pub fn history(prefix: &str, n: usize) -> Vec<TimelineRow> {
    (0..n)
        .map(|i| {
            let own = i % 3 == 0;
            at(
                text_row(
                    &format!("{prefix}{i}"),
                    if own { "You" } else { "Maya" },
                    &format!("Earlier message {i}"),
                    own,
                ),
                (n - i) as i64 * 60 + 600,
                true,
                true,
            )
        })
        .collect()
}

/// Acts on made-up rows as the core would.
pub struct FakeBackend {
    rows: RefCell<Vec<TimelineRow>>,
    older: RefCell<Vec<Vec<TimelineRow>>>,
    feed: mpsc::UnboundedSender<Feed>,
    next: Cell<u32>,
    /// What was asked of it, in order.
    pub calls: RefCell<Vec<String>>,
    /// Sends fail while set.
    pub failing: Cell<bool>,
    /// What the timeline says of its encryption.
    pub encryption: Cell<EncryptionState>,
}

impl FakeBackend {
    pub fn new(rows: Vec<TimelineRow>, older: Vec<Vec<TimelineRow>>, feed: mpsc::UnboundedSender<Feed>) -> Rc<Self> {
        let this = Rc::new(Self {
            rows: RefCell::new(rows),
            older: RefCell::new(older),
            feed,
            next: Cell::new(0),
            calls: RefCell::new(Vec::new()),
            failing: Cell::new(false),
            encryption: Cell::new(EncryptionState::Encrypted { protocol: EncryptionProtocol::Megolm }),
        });
        this.publish();
        this
    }

    fn publish(&self) {
        let mut update = update(self.rows.borrow().clone());
        update.is_at_start = self.older.borrow().is_empty();
        update.encryption = self.encryption.get();
        let _ = self.feed.send(Feed::Update(update));
    }

    pub fn push(&self, rows: Vec<TimelineRow>) {
        self.rows.borrow_mut().extend(rows);
        self.publish();
    }

    /// Says the conversation isn't encrypted, as a public room's timeline does.
    pub fn set_plain(&self) {
        self.encryption.set(EncryptionState::NotEncrypted);
        self.publish();
    }

    pub fn push_typing(&self, names: &[&str]) {
        let _ = self.feed.send(Feed::Typing(names.iter().map(|n| reader(n)).collect()));
    }

    fn log(&self, call: String) {
        self.calls.borrow_mut().push(call);
    }

    fn change(&self, row_id: &str, change: impl FnOnce(&mut TimelineMessage)) {
        if let Some(TimelineRow::Message { message }) = self.rows.borrow_mut().iter_mut().find(|r| r.id() == row_id) {
            change(message);
        }
        self.publish();
    }
}

impl Backend for FakeBackend {
    fn load_older(&self) {
        self.log("load_older".into());
        let page = self.older.borrow_mut().pop();
        if let Some(page) = page {
            let mut rows = self.rows.borrow_mut();
            let rest = std::mem::take(&mut *rows);
            *rows = page.into_iter().chain(rest).collect();
        }
        self.publish();
    }

    fn send(&self, message: ComposedMessage, reply_to: Option<String>) -> Reply<()> {
        self.log(format!("send {} reply={}", message.body, reply_to.clone().unwrap_or_default()));
        let n = self.next.get() + 1;
        self.next.set(n);
        let mut row = self::message(&format!("local{n}"), "You", true, text(&message.body));
        row.timestamp_ms = NOW_MS;
        row.send_state = if self.failing.get() { SendState::Failed } else { SendState::Sent };
        row.reply = reply_to.map(|event_id| ReplyPreview {
            event_id,
            sender_id: None,
            sender_name: Some("Maya".into()),
            is_own: false,
            body: None,
            state: ReplyState::Loading,
        });
        self.push(vec![TimelineRow::Message { message: row }]);
        ready(Ok(()))
    }

    fn send_attachment(&self, attachment: Attachment, _reply_to: Option<String>) -> Reply<()> {
        self.log(format!("attach {}", attachment.filename));
        ready(Ok(()))
    }

    fn edit(&self, row_id: String, message: ComposedMessage) -> Reply<()> {
        self.log(format!("edit {row_id} {}", message.body));
        let body = message.body.clone();
        self.change(&row_id, move |m| {
            m.content = text(&body);
            m.is_edited = true;
        });
        ready(Ok(()))
    }

    fn delete(&self, row_id: String) -> Reply<()> {
        self.log(format!("delete {row_id}"));
        self.change(&row_id, |m| m.content = MessageContent::Deleted);
        ready(Ok(()))
    }

    fn toggle_reaction(&self, row_id: String, key: String) -> Reply<()> {
        self.log(format!("react {row_id} {key}"));
        self.change(&row_id, move |m| match m.reactions.iter().position(|r| r.key == key) {
            Some(i) if m.reactions[i].is_mine => {
                m.reactions[i].count -= 1;
                m.reactions[i].is_mine = false;
                if m.reactions[i].count == 0 {
                    m.reactions.remove(i);
                }
            }
            Some(i) => {
                m.reactions[i].count += 1;
                m.reactions[i].is_mine = true;
            }
            None => m.reactions.push(Reaction { key, count: 1, is_mine: true, sender_names: vec!["You".into()] }),
        });
        ready(Ok(()))
    }

    fn retry(&self, row_id: String) -> Reply<()> {
        self.log(format!("retry {row_id}"));
        self.change(&row_id, |m| m.send_state = SendState::Sent);
        ready(Ok(()))
    }

    fn set_pinned(&self, row_id: String, pinned: bool) -> Reply<()> {
        self.log(format!("pin {row_id} {pinned}"));
        self.change(&row_id, move |m| m.is_pinned = pinned);
        ready(Ok(()))
    }

    fn editable_text(&self, row_id: String) -> Reply<Option<EditableText>> {
        let found = self.rows.borrow().iter().find(|r| r.id() == row_id).and_then(|r| match r {
            TimelineRow::Message { message } => match &message.content {
                MessageContent::Text { plain, .. } => Some(EditableText { text: plain.clone(), mentions: Vec::new() }),
                _ => None,
            },
            _ => None,
        });
        ready(Ok(found))
    }

    fn expand_notes(&self, group_id: String) {
        self.log(format!("expand {group_id}"));
    }

    fn set_typing(&self, typing: bool) {
        self.log(format!("typing {typing}"));
    }

    fn mark_read(&self) {
        self.log("mark_read".into());
    }

    fn forward(&self, row_id: String, to: ConversationRef) -> Reply<()> {
        self.log(format!("forward {row_id} {}", to.id));
        ready(Ok(()))
    }

    fn permalink(&self, row_id: String) -> Reply<String> {
        ready(Ok(format!("https://matrix.to/#/!preview:example.org/$event-{row_id}")))
    }

    fn vote(&self, row_id: String, answer_ids: Vec<String>) -> Reply<()> {
        self.log(format!("vote {row_id} {}", answer_ids.join(",")));
        self.change(&row_id, move |m| {
            if let MessageContent::Poll { answers, voter_count, .. } = &mut m.content {
                let had = answers.iter().any(|a| a.is_mine);
                for a in answers.iter_mut() {
                    let chosen = answer_ids.contains(&a.id);
                    if a.is_mine && !chosen {
                        a.votes -= 1;
                        a.voters.retain(|r| r.name != "You");
                    } else if !a.is_mine && chosen {
                        a.votes += 1;
                        a.voters.push(reader("You"));
                    }
                    a.is_mine = chosen;
                }
                let has = answers.iter().any(|a| a.is_mine);
                match (had, has) {
                    (false, true) => *voter_count += 1,
                    (true, false) => *voter_count -= 1,
                    _ => {}
                }
            }
        });
        ready(Ok(()))
    }

    fn end_poll(&self, row_id: String) -> Reply<()> {
        self.log(format!("end_poll {row_id}"));
        self.change(&row_id, |m| {
            if let MessageContent::Poll { answers, is_ended, can_end, .. } = &mut m.content {
                *is_ended = true;
                *can_end = false;
                let most = answers.iter().map(|a| a.votes).max().unwrap_or(0);
                for a in answers.iter_mut() {
                    a.is_winner = most > 0 && a.votes == most;
                }
            }
        });
        ready(Ok(()))
    }

    fn create_poll(&self, question: String, answers: Vec<String>, max_selections: u32, disclosed: bool) -> Reply<()> {
        self.log(format!("poll {question} [{}] max={max_selections} disclosed={disclosed}", answers.join(",")));
        let n = self.next.get() + 1;
        self.next.set(n);
        let mut row = poll_message(&format!("local{n}"), "You", true, &question, &answers, disclosed);
        row.timestamp_ms = NOW_MS;
        if let MessageContent::Poll { max_selections: max, .. } = &mut row.content {
            *max = max_selections;
        }
        self.push(vec![TimelineRow::Message { message: row }]);
        ready(Ok(()))
    }

    fn report(&self, row_id: String, reason: Option<String>) -> Reply<()> {
        self.log(format!("report {row_id} {}", reason.unwrap_or_default()));
        ready(Ok(()))
    }

    fn link_preview(&self, url: String) -> Reply<Option<LinkPreview>> {
        self.log(format!("link_preview {url}"));
        ready(Ok(Some(LinkPreview {
            url,
            title: Some("Harbor Café, a table by the water".into()),
            description: None,
            site_name: Some("Harbor Café".into()),
            image: Some("fixture:link".into()),
            image_width: 1200,
            image_height: 630,
        })))
    }

    fn block(&self, user_id: String) -> Reply<()> {
        self.log(format!("block {user_id}"));
        ready(Ok(()))
    }

    fn read_receipts(&self, _row_id: String) -> Reply<ReadReceipts> {
        let read = vec![ReadReceipt { reader: reader("Maya"), timestamp_ms: Some(NOW_MS) }];
        ready(Ok(ReadReceipts { read, unread: vec![reader("Jonas")] }))
    }
}
