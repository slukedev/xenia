//! Turning the core's timeline into what the rows draw, off the UI thread: day labels, times,
//! rich text with checked links, and which rows are new. Rows whose source didn't change keep
//! their `Arc`, so the UI rebuilds only what changed.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{Local, NaiveDate};
use xenia_core::{
    Body, EncryptionState, MembershipNote, MessageContent, Note, NoteLine, RichBlock, RichSpan, TextKind,
    TimelineMessage, TimelineRow, TimelineUpdate,
};

use super::links;
use crate::theme::{DateStyle, dates};

/// One timeline row, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct RowItem {
    pub id: String,
    pub kind: RowKind,
    /// It arrived while the conversation was open (not history): it animates in once.
    pub arriving: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RowKind {
    Message(Box<MessageItem>),
    Day { label: String },
    Note { text: String },
    NoteGroup { summary: String },
    ReadMarker,
    Start { at_join: bool },
}

/// A message with what its row shows already worked out.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageItem {
    pub message: TimelineMessage,
    pub time: String,
    pub text: Vec<Paragraph>,
    /// What screen readers say for the whole row.
    pub spoken: String,
    /// The quoted line of the message it replies to.
    pub reply_line: Option<String>,
    /// The text copied by Copy.
    pub copy_text: Option<String>,
    /// The first web link of a text message, for its card.
    pub link: Option<String>,
}

/// A block of rich text.
#[derive(Debug, Clone, PartialEq)]
pub struct Paragraph {
    pub kind: ParagraphKind,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParagraphKind {
    Plain,
    Heading(u8),
    Quote,
    Code,
    Item { marker: String, depth: u8 },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<Link>,
    pub mention: bool,
}

/// A link that may be opened: its scheme is one Xenia opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    /// The words name another place than it goes: ask first, showing where.
    pub confirm: bool,
}

/// How close two runs by one person are for the second not to say the name again.
pub const SAME_SENDER_MS: i64 = 5 * 60 * 1000;

/// The timeline as the screen shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub rows: Vec<Arc<RowItem>>,
    /// The rows' ids in order, made with them off the UI thread, for the list's keys.
    pub ids: Arc<Vec<String>>,
    pub is_ready: bool,
    pub is_loading_older: bool,
    pub is_at_start: bool,
    pub is_at_end: bool,
    pub focused_row_id: Option<String>,
    pub encryption: EncryptionState,
}

impl Prepared {
    pub fn empty() -> Self {
        Self {
            rows: Vec::new(),
            ids: Arc::new(Vec::new()),
            is_ready: false,
            is_loading_older: false,
            is_at_start: false,
            is_at_end: true,
            focused_row_id: None,
            encryption: EncryptionState::Unknown,
        }
    }

    /// The newest message's id: read receipts go up to it.
    pub fn newest_message(&self) -> Option<&MessageItem> {
        self.rows.iter().rev().find_map(|r| match &r.kind {
            RowKind::Message(m) => Some(m.as_ref()),
            _ => None,
        })
    }

    /// Whether the message of row `id` starts a run by the same person as the message just
    /// before it, with no day between and within five minutes: its name isn't said again.
    pub fn continues_sender(&self, id: &str) -> bool {
        let Some(at) = self.index_of(id) else { return false };
        let RowKind::Message(this) = &self.rows[at].kind else { return false };
        let before = self.rows[..at].iter().rev().find(|r| !matches!(r.kind, RowKind::ReadMarker));
        match before.map(|r| &r.kind) {
            Some(RowKind::Message(prev)) => {
                prev.message.sender_id == this.message.sender_id
                    && (this.message.timestamp_ms - prev.message.timestamp_ms).abs() <= SAME_SENDER_MS
            }
            _ => false,
        }
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.id == id)
    }

    pub fn index_of_event(&self, event_id: &str) -> Option<usize> {
        self.rows.iter().position(|r| match &r.kind {
            RowKind::Message(m) => m.message.event_id.as_deref() == Some(event_id),
            _ => false,
        })
    }

    pub fn message(&self, id: &str) -> Option<&MessageItem> {
        self.rows.iter().find_map(|r| match &r.kind {
            RowKind::Message(m) if r.id == id => Some(m.as_ref()),
            _ => None,
        })
    }
}

/// What the last preparation saw, to reuse rows that didn't change.
#[derive(Default)]
pub struct Previous {
    rows: HashMap<String, (TimelineRow, Arc<RowItem>)>,
    newest: Option<String>,
    started: bool,
    /// The day the rows' labels were made on: "Today" becomes "Yesterday" at midnight.
    today: Option<NaiveDate>,
}

/// Prepares `update` against `previous`, which it then replaces. `today` is passed in so tests
/// don't depend on the date.
pub fn prepare(update: TimelineUpdate, previous: &mut Previous, style: DateStyle, today: NaiveDate) -> Prepared {
    let mut seen = HashMap::with_capacity(update.rows.len());
    if previous.today != Some(today) {
        // Labels made on another day are made again.
        previous.rows.clear();
        previous.today = Some(today);
    }
    let known_newest = previous.newest.clone();
    // Rows after the newest one seen before are new arrivals, unless this is the first look.
    let mut past_newest = known_newest.is_none();
    let mut rows = Vec::with_capacity(update.rows.len());
    for row in update.rows {
        let id = row.id().to_owned();
        let reused = previous.rows.get(&id).filter(|(source, _)| *source == row).map(|(_, item)| Arc::clone(item));
        let item = match reused {
            Some(item) => item,
            None => {
                let arriving = previous.started && past_newest && !previous.rows.contains_key(&id);
                Arc::new(RowItem {
                    id: id.clone(),
                    kind: kind_of(&row, update.history_starts_at_join, style, today),
                    arriving,
                })
            }
        };
        if known_newest.as_deref() == Some(id.as_str()) {
            past_newest = true;
        }
        seen.insert(id, (row, Arc::clone(&item)));
        rows.push(item);
    }
    // The day comes first, then where I stopped reading inside it.
    for i in 1..rows.len() {
        if matches!(rows[i - 1].kind, RowKind::ReadMarker) && matches!(rows[i].kind, RowKind::Day { .. }) {
            rows.swap(i - 1, i);
        }
    }
    previous.newest = rows.last().map(|r| r.id.clone());
    previous.rows = seen;
    previous.started |= update.is_ready;
    let ids = Arc::new(rows.iter().map(|r| r.id.clone()).collect());
    Prepared {
        rows,
        ids,
        is_ready: update.is_ready,
        is_loading_older: update.is_loading_older,
        is_at_start: update.is_at_start,
        is_at_end: update.is_at_end,
        focused_row_id: update.focused_row_id,
        encryption: update.encryption,
    }
}

fn kind_of(row: &TimelineRow, at_join: bool, style: DateStyle, today: NaiveDate) -> RowKind {
    match row {
        TimelineRow::Message { message } => RowKind::Message(Box::new(message_item(message.clone(), style))),
        TimelineRow::Header { timestamp_ms, .. } => RowKind::Day { label: day_label(*timestamp_ms, today, style) },
        TimelineRow::Note { line } => RowKind::Note { text: note_text(&line.note) },
        TimelineRow::NoteGroup { notes, .. } => RowKind::NoteGroup { summary: note_group(notes) },
        TimelineRow::ReadMarker { .. } => RowKind::ReadMarker,
        TimelineRow::Start { .. } => RowKind::Start { at_join },
    }
}

pub fn message_item(message: TimelineMessage, style: DateStyle) -> MessageItem {
    let time = time_label(message.timestamp_ms, style);
    let mut text = match &message.content {
        MessageContent::Text { blocks, .. } => paragraphs(blocks),
        _ => Vec::new(),
    };
    if let MessageContent::Text { kind: TextKind::Emote, .. } = &message.content {
        let who = if message.is_own { "You" } else { message.sender_name.as_str() };
        let lead = Span { text: format!("{who} "), italic: true, ..Span::default() };
        match text.first_mut() {
            Some(first) => first.spans.insert(0, lead),
            None => text.push(Paragraph { kind: ParagraphKind::Plain, spans: vec![lead] }),
        }
    }
    let copy_text = match &message.content {
        MessageContent::Text { plain, .. } => Some(plain.clone()),
        MessageContent::Image { caption: Some(c), .. }
        | MessageContent::Video { caption: Some(c), .. }
        | MessageContent::File { caption: Some(c), .. }
        | MessageContent::Audio { caption: Some(c), .. } => Some(c.clone()),
        _ => None,
    };
    let reply_line = message.reply.as_ref().map(|r| match (&r.body, r.state) {
        (Some(body), _) => preview_of(body),
        (None, xenia_core::ReplyState::Loading) => String::new(),
        (None, _) => "Original message unavailable".to_owned(),
    });
    let spoken = spoken(&message, &time);
    let link = match &message.content {
        MessageContent::Text { plain, .. } => first_web_link(&text, plain),
        _ => None,
    };
    MessageItem { message, time, text, spoken, reply_line, copy_text, link }
}

/// The first web link worth a card: a link in the text's formatting, else an address typed in
/// it. `matrix.to` links open in Xenia, so they get none.
pub fn first_web_link(text: &[Paragraph], plain: &str) -> Option<String> {
    let card = |url: &str| -> Option<String> {
        let parsed = url::Url::parse(url).ok()?;
        let web = matches!(parsed.scheme(), "http" | "https");
        let host = parsed.host_str()?.to_ascii_lowercase();
        (web && host != "matrix.to" && links::is_openable(url)).then(|| url.to_owned())
    };
    let formatted = text.iter().flat_map(|p| &p.spans).filter_map(|s| s.link.as_ref()).find_map(|l| card(&l.url));
    formatted.or_else(|| {
        plain.split_whitespace().find_map(|word| {
            let lower = word.to_ascii_lowercase();
            let start = lower.find("https://").or_else(|| lower.find("http://"))?;
            let url = word[start..].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '\'', '"']);
            card(url)
        })
    })
}

fn spoken(message: &TimelineMessage, time: &str) -> String {
    let who = if message.is_own { "You" } else { message.sender_name.as_str() };
    let what = content_line(&message.content);
    let mut s = format!("{who}: {what}");
    if message.is_edited {
        s.push_str(", edited");
    }
    s.push_str(", ");
    s.push_str(time);
    s
}

/// One line for a message's content: quotes, previews, screen readers.
pub fn content_line(content: &MessageContent) -> String {
    match content {
        MessageContent::Text { plain, .. } => plain.clone(),
        MessageContent::Image { caption, .. } => caption.clone().unwrap_or_else(|| "Photo".into()),
        MessageContent::Video { caption, is_gif, .. } => {
            caption.clone().unwrap_or_else(|| if *is_gif { "GIF".into() } else { "Video".into() })
        }
        MessageContent::Audio { is_voice: true, .. } => "Voice Message".into(),
        MessageContent::Audio { caption, filename, .. } => caption.clone().unwrap_or_else(|| filename.clone()),
        MessageContent::File { caption, filename, .. } => caption.clone().unwrap_or_else(|| filename.clone()),
        MessageContent::Sticker { description, .. } => {
            if description.is_empty() {
                "Sticker".into()
            } else {
                description.clone()
            }
        }
        MessageContent::Poll { question, .. } => format!("Poll: {question}"),
        MessageContent::Location { .. } => "Location".into(),
        MessageContent::Deleted => "Message deleted".into(),
        MessageContent::Encrypted => "Waiting for this message".into(),
        MessageContent::Undecryptable => "Unable to decrypt".into(),
        MessageContent::Unsupported => "Message".into(),
    }
}

/// One line for a quoted or previewed body.
pub fn preview_of(body: &Body) -> String {
    match body {
        Body::Text { text } | Body::Notice { text } | Body::Emote { text } => text.clone(),
        Body::Image { caption } => caption.clone().unwrap_or_else(|| "Photo".into()),
        Body::Video { caption } => caption.clone().unwrap_or_else(|| "Video".into()),
        Body::Audio { caption } => caption.clone().unwrap_or_else(|| "Audio".into()),
        Body::Voice => "Voice Message".into(),
        Body::File { name, caption } => caption.clone().unwrap_or_else(|| name.clone()),
        Body::Sticker { description } => {
            if description.is_empty() {
                "Sticker".into()
            } else {
                description.clone()
            }
        }
        Body::Poll { question } => format!("Poll: {question}"),
        Body::Location => "Location".into(),
        Body::Gallery { count } => {
            if *count == 1 {
                "1 Photo".into()
            } else {
                format!("{count} Photos")
            }
        }
        Body::Deleted => "Message deleted".into(),
        Body::Encrypted => "Encrypted message".into(),
        Body::Unsupported => "Message".into(),
        Body::Invite => "Invited you".into(),
    }
}

fn paragraphs(blocks: &[RichBlock]) -> Vec<Paragraph> {
    blocks
        .iter()
        .map(|block| match block {
            RichBlock::Paragraph { spans } => Paragraph { kind: ParagraphKind::Plain, spans: spans_of(spans) },
            RichBlock::Heading { level, spans } => {
                Paragraph { kind: ParagraphKind::Heading(*level), spans: spans_of(spans) }
            }
            RichBlock::Quote { spans } => Paragraph { kind: ParagraphKind::Quote, spans: spans_of(spans) },
            RichBlock::Code { text, .. } => Paragraph {
                kind: ParagraphKind::Code,
                spans: vec![Span { text: text.clone(), code: true, ..Span::default() }],
            },
            RichBlock::ListItem { marker, depth, spans } => Paragraph {
                kind: ParagraphKind::Item { marker: marker.clone(), depth: *depth },
                spans: spans_of(spans),
            },
            RichBlock::Rule => Paragraph { kind: ParagraphKind::Rule, spans: Vec::new() },
        })
        .collect()
}

fn spans_of(spans: &[RichSpan]) -> Vec<Span> {
    spans
        .iter()
        .map(|s| Span {
            text: s.text.clone(),
            bold: s.bold,
            italic: s.italic,
            strike: s.strike,
            code: s.code,
            link: s
                .link
                .as_deref()
                .filter(|url| links::is_openable(url))
                .map(|url| Link { url: url.to_owned(), confirm: s.link_mismatch }),
            mention: s.mention.is_some(),
        })
        .collect()
}

/// A message's time: "9:41 PM" or "21:41".
pub fn time_label(timestamp_ms: i64, style: DateStyle) -> String {
    dates::clock(timestamp_ms, style)
}

/// A day's heading with its time, as of `today`: "Today 9:41 PM", "Yesterday", a weekday this
/// week, then the date in the locale's order. Made again once `today` is over.
pub fn day_label(timestamp_ms: i64, today: NaiveDate, style: DateStyle) -> String {
    dates::day_and_time_on(timestamp_ms, today, style)
}

/// When someone read a message: the time today, else the day with the time.
pub fn receipt_time(timestamp_ms: i64, style: DateStyle) -> String {
    let at = chrono::DateTime::from_timestamp_millis(timestamp_ms).map(|t| t.with_timezone(&Local).date_naive());
    if at == Some(today()) { time_label(timestamp_ms, style) } else { day_label(timestamp_ms, today(), style) }
}

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

pub fn note_text(note: &Note) -> String {
    match note {
        Note::Membership { name, is_you, change } => membership(name, *is_you, *change),
        Note::Renamed { old_name, new_name } => format!("{old_name} is now {new_name}"),
        Note::RoomNamed { by, by_you, name } => {
            format!("{} named the conversation \u{201c}{name}\u{201d}", who(by, *by_you))
        }
        Note::TopicChanged { by, by_you } => format!("{} changed the topic", who(by, *by_you)),
        Note::PhotoChanged { by, by_you } => format!("{} changed the conversation photo", who(by, *by_you)),
        Note::EncryptionEnabled => "Messages in this conversation are end-to-end encrypted".into(),
        Note::Created { by, by_you } => format!("{} started the conversation", who(by, *by_you)),
        Note::CallStarted { by, by_you } => format!("{} started a call", who(by, *by_you)),
    }
}

fn who(name: &str, you: bool) -> &str {
    if you { "You" } else { name }
}

fn membership(name: &str, you: bool, change: MembershipNote) -> String {
    use MembershipNote as M;
    let (mine, theirs) = match change {
        M::Joined => ("You joined", "joined"),
        M::Left => ("You left", "left"),
        M::Invited => ("You were invited", "was invited"),
        M::DeclinedInvite => ("You declined the invitation", "declined the invitation"),
        M::InviteWithdrawn => ("Your invitation was withdrawn", "\u{2019}s invitation was withdrawn"),
        M::Removed => ("You were removed", "was removed"),
        M::Banned => ("You were banned", "was banned"),
        M::RemovedAndBanned => ("You were removed and banned", "was removed and banned"),
        M::Unbanned => ("You were unbanned", "was unbanned"),
        M::AskedToJoin => ("You asked to join", "asked to join"),
    };
    if you {
        mine.to_owned()
    } else if theirs.starts_with('\u{2019}') {
        format!("{name}{theirs}")
    } else {
        format!("{name} {theirs}")
    }
}

fn note_group(notes: &[NoteLine]) -> String {
    let Some(first) = notes.first() else { return String::new() };
    let lead = note_text(&first.note);
    match notes.len() - 1 {
        0 => lead,
        n => format!("{lead}, and {n} more"),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::screens::conversation::fixtures;

    const TEST_STYLE: DateStyle = DateStyle { twelve_hour: true, month_first: true };

    fn update(rows: Vec<TimelineRow>) -> TimelineUpdate {
        fixtures::update(rows)
    }

    #[test]
    fn unchanged_rows_keep_their_arc() {
        let mut previous = Previous::default();
        let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap_or_default();
        let a = fixtures::text_row("a", "Maya", "Hello", false);
        let b = fixtures::text_row("b", "You", "Hi", true);
        let first = prepare(update(vec![a.clone(), b.clone()]), &mut previous, TEST_STYLE, today);
        let mut b2 = b.clone();
        if let TimelineRow::Message { message } = &mut b2 {
            message.is_edited = true;
        }
        let second = prepare(update(vec![a, b2]), &mut previous, TEST_STYLE, today);
        assert!(Arc::ptr_eq(&first.rows[0], &second.rows[0]));
        assert!(!Arc::ptr_eq(&first.rows[1], &second.rows[1]));
    }

    #[test]
    fn only_new_rows_at_the_end_arrive() {
        let mut previous = Previous::default();
        let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap_or_default();
        let b = fixtures::text_row("b", "Maya", "Hello", false);
        let first = prepare(update(vec![b.clone()]), &mut previous, TEST_STYLE, today);
        assert!(!first.rows[0].arriving, "the first look is history");
        let a = fixtures::text_row("a", "Maya", "Older", false);
        let c = fixtures::text_row("c", "Maya", "Newer", false);
        let second = prepare(update(vec![a, b, c]), &mut previous, TEST_STYLE, today);
        assert!(!second.rows[0].arriving, "older history doesn't animate");
        assert!(second.rows[2].arriving);
    }

    #[test]
    fn the_day_comes_before_new_messages() {
        let mut previous = Previous::default();
        let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap_or_default();
        let rows = vec![
            fixtures::text_row("a", "Maya", "Earlier", false),
            TimelineRow::ReadMarker { id: "marker".into() },
            TimelineRow::Header { id: "header:b".into(), timestamp_ms: 0 },
            fixtures::text_row("b", "Maya", "New", false),
        ];
        let prepared = prepare(update(rows), &mut previous, TEST_STYLE, today);
        let ids: Vec<&str> = prepared.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["a", "header:b", "marker", "b"]);
    }

    #[test]
    fn unsafe_links_are_plain_text() {
        assert!(links::is_openable("https://example.org"));
        assert!(links::is_openable("matrix:u/maya:example.org"));
        assert!(!links::is_openable("javascript:alert(1)"));
        assert!(!links::is_openable("file:///etc/passwd"));
    }

    #[test]
    fn day_labels() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap_or_default();
        let noon = |d: NaiveDate| {
            Local
                .from_local_datetime(&d.and_hms_opt(12, 0, 0).unwrap_or_default())
                .single()
                .map(|t| t.timestamp_millis())
                .unwrap_or_default()
        };
        let style = DateStyle { twelve_hour: false, month_first: false };
        assert_eq!(day_label(noon(today), today, style), "Today 12:00");
        assert_eq!(day_label(noon(today.pred_opt().unwrap_or(today)), today, style), "Yesterday 12:00");
        let us = DateStyle { twelve_hour: true, month_first: true };
        let earlier = NaiveDate::from_ymd_opt(2026, 11, 27).unwrap_or_default();
        assert_eq!(day_label(noon(earlier), today, us), "Fri, Nov 27 12:00 PM");
        assert_eq!(day_label(noon(earlier), today, style), "Fri 27 Nov 12:00");
    }

    #[test]
    fn a_group_of_notes_reads_as_its_first_and_a_count() {
        assert_eq!(note_group(&[]), "");
    }

    #[test]
    fn a_name_is_said_once_for_close_runs_by_one_person() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap_or_default();
        let at = |id: &str, sender: &str, ms: i64| {
            let mut row = fixtures::text_row(id, sender, "Hi", false);
            if let TimelineRow::Message { message } = &mut row {
                message.timestamp_ms = ms;
            }
            row
        };
        let rows = vec![
            at("a", "Maya", 0),
            at("b", "Maya", 60_000),
            at("c", "Jonas", 120_000),
            at("d", "Jonas", 120_000 + SAME_SENDER_MS + 1),
        ];
        let prepared = prepare(update(rows), &mut Previous::default(), TEST_STYLE, today);
        assert!(!prepared.continues_sender("a"));
        assert!(prepared.continues_sender("b"));
        assert!(!prepared.continues_sender("c"));
        assert!(!prepared.continues_sender("d"));
    }

    #[test]
    fn labels_are_made_again_after_midnight() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap_or_default();
        let tomorrow = today.succ_opt().unwrap_or(today);
        let at = Local
            .from_local_datetime(&today.and_hms_opt(12, 0, 0).unwrap_or_default())
            .single()
            .map(|t| t.timestamp_millis())
            .unwrap_or_default();
        let header = || update(vec![TimelineRow::Header { id: "d1".into(), timestamp_ms: at }]);
        let mut previous = Previous::default();
        let first = prepare(header(), &mut previous, TEST_STYLE, today);
        let second = prepare(header(), &mut previous, TEST_STYLE, tomorrow);
        let label = |p: &Prepared| match &p.rows[0].kind {
            RowKind::Day { label } => label.clone(),
            _ => String::new(),
        };
        assert!(label(&first).starts_with("Today"), "{}", label(&first));
        assert!(label(&second).starts_with("Yesterday"), "{}", label(&second));
        assert_eq!(*second.ids, vec!["d1".to_owned()]);
    }

    #[test]
    fn a_card_goes_with_the_first_web_link() {
        assert_eq!(
            first_web_link(&[], "see https://example.org/a, and http://b.example"),
            Some("https://example.org/a".to_owned())
        );
        assert_eq!(first_web_link(&[], "https://matrix.to/#/@maya:example.org"), None);
        assert_eq!(first_web_link(&[], "matrix:u/maya:example.org and nothing else"), None);
        assert_eq!(first_web_link(&[], "https://evil.example\\@bank.example"), None);
    }
}
