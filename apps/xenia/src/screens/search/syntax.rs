//! One conversation's search filters, and the ones typed into its field as Slack and Mail take
//! them: `from:maya`, `has:link`, `@me`, `before:2024-05-01`. A finished filter (a space after
//! it, or Return) leaves the words and becomes a chip.

use chrono::{DateTime, Days, Local, Months, NaiveDate, TimeZone};
use xenia_core::{Member, MessageKind, SearchFilters, normalize_for_search};

use crate::theme::{DateStyle, dates};
use crate::ui::Icon;

/// When to search: a span back from today, or days typed as filters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchDate {
    #[default]
    AnyTime,
    Today,
    PastWeek,
    PastMonth,
    PastYear,
    /// From the start of `after` to the start of `before`; either end can be open.
    Range {
        after: Option<NaiveDate>,
        before: Option<NaiveDate>,
    },
}

impl SearchDate {
    pub const PRESETS: [SearchDate; 5] =
        [SearchDate::AnyTime, SearchDate::Today, SearchDate::PastWeek, SearchDate::PastMonth, SearchDate::PastYear];

    /// The first day searched and the day after the last, as days.
    pub fn days(self, today: NaiveDate) -> (Option<NaiveDate>, Option<NaiveDate>) {
        match self {
            SearchDate::AnyTime => (None, None),
            SearchDate::Today => (Some(today), None),
            SearchDate::PastWeek => (today.checked_sub_days(Days::new(7)), None),
            SearchDate::PastMonth => (today.checked_sub_months(Months::new(1)), None),
            SearchDate::PastYear => (today.checked_sub_months(Months::new(12)), None),
            SearchDate::Range { after, before } => (after, before),
        }
    }

    pub fn title(self, style: DateStyle) -> String {
        let day = |d: NaiveDate| dates::full_date(d, style);
        match self {
            SearchDate::AnyTime => "Any Time".into(),
            SearchDate::Today => "Today".into(),
            SearchDate::PastWeek => "Past Week".into(),
            SearchDate::PastMonth => "Past Month".into(),
            SearchDate::PastYear => "Past Year".into(),
            SearchDate::Range { after, before } => {
                let last = before.and_then(|b| b.pred_opt());
                match (after, last) {
                    (Some(a), Some(l)) if a == l => day(a),
                    (Some(a), Some(l)) if a < l => format!("{} to {}", day(a), day(l)),
                    (Some(a), _) => format!("Since {}", day(a)),
                    (None, Some(l)) => format!("Until {}", day(l)),
                    (None, None) => "Any Time".into(),
                }
            }
        }
    }
}

/// The filters chosen for one conversation's search, as its chips show them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Refinements {
    pub sender: Option<Member>,
    pub mentions_me: bool,
    /// In `KINDS` order, so the same choices make the same search.
    pub kinds: Vec<MessageKind>,
    pub date: SearchDate,
}

/// Every kind a search narrows to, in the order the menu lists them.
pub const KINDS: [MessageKind; 6] = [
    MessageKind::Photo,
    MessageKind::Video,
    MessageKind::File,
    MessageKind::Link,
    MessageKind::Audio,
    MessageKind::Poll,
];

impl Refinements {
    pub fn is_empty(&self) -> bool {
        *self == Refinements::default()
    }

    pub fn toggle_kind(&mut self, kind: MessageKind) {
        if let Some(at) = self.kinds.iter().position(|k| *k == kind) {
            self.kinds.remove(at);
        } else {
            self.kinds.push(kind);
            self.kinds.sort_by_key(|k| kind_order(*k));
        }
    }

    pub fn filters(&self) -> SearchFilters {
        self.filters_at(Local::now())
    }

    pub fn filters_at<Tz: TimeZone>(&self, now: DateTime<Tz>) -> SearchFilters {
        let zone = now.timezone();
        let (after, before) = self.date.days(now.date_naive());
        let ms = |day: NaiveDate| {
            day.and_hms_opt(0, 0, 0).and_then(|t| zone.from_local_datetime(&t).earliest()).map(|t| t.timestamp_millis())
        };
        SearchFilters {
            senders: self.sender.iter().map(|m| m.user_id.clone()).collect(),
            mentions_me: self.mentions_me,
            kinds: self.kinds.clone(),
            after_ms: after.and_then(ms),
            before_ms: before.and_then(ms),
        }
    }
}

fn kind_order(kind: MessageKind) -> usize {
    KINDS.iter().position(|k| *k == kind).unwrap_or(KINDS.len())
}

pub fn kind_title(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Photo => "Photos",
        MessageKind::Video => "Videos",
        MessageKind::File => "Files",
        MessageKind::Link => "Links",
        MessageKind::Audio => "Audio",
        MessageKind::Poll => "Polls",
    }
}

pub fn kind_icon(kind: MessageKind) -> Icon {
    match kind {
        MessageKind::Photo => Icon::Photo,
        MessageKind::Video => Icon::Video,
        MessageKind::File => Icon::File,
        MessageKind::Link => Icon::Link,
        MessageKind::Audio => Icon::Mic,
        MessageKind::Poll => Icon::Poll,
    }
}

/// "Photos", "Photos or Links", "Photos, Links or Files".
pub fn kinds_title(kinds: &[MessageKind]) -> String {
    let names: Vec<&str> = kinds.iter().map(|k| kind_title(*k)).collect();
    match names.as_slice() {
        [] => "Type".into(),
        [one] => (*one).into(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// What typing did to a search: the words left and the filters with the typed ones added.
#[derive(Debug, Clone, PartialEq)]
pub struct Absorbed {
    pub query: String,
    pub refinements: Refinements,
}

/// The words left and the filters with any typed ones added, or `None` when nothing typed is a
/// filter. The word being typed isn't finished until a space follows it; `finishing` (Return)
/// takes it too. A one-to-one chat has no Mentions filter: everything there is to you.
pub fn absorb(
    query: &str,
    into: &Refinements,
    members: &[Member],
    is_direct: bool,
    finishing: bool,
    today: NaiveDate,
) -> Option<Absorbed> {
    let mut words: Vec<&str> = query.split(' ').collect();
    let last = if finishing { words.len() } else { words.len().saturating_sub(1) };
    let mut result = into.clone();
    // In the order typed (a later date filter narrows an earlier one), then out of the words.
    let taken: Vec<usize> =
        (0..last).filter(|&index| apply(words[index], &mut result, members, is_direct, today)).collect();
    let changed = !taken.is_empty();
    for index in taken.into_iter().rev() {
        words.remove(index);
    }
    changed.then(|| Absorbed { query: words.join(" ").trim_start_matches(' ').to_owned(), refinements: result })
}

fn apply(token: &str, refinements: &mut Refinements, members: &[Member], is_direct: bool, today: NaiveDate) -> bool {
    let lower = token.to_lowercase();
    if !is_direct && matches!(lower.as_str(), "@me" | "mentions:me" | "is:mention") {
        refinements.mentions_me = true;
        return true;
    }
    let Some((key, value)) = token.split_once(':') else { return false };
    if value.is_empty() {
        return false;
    }
    match key.to_lowercase().as_str() {
        "from" => match member_named(value, members) {
            Some(member) => refinements.sender = Some(member.clone()),
            None => return false,
        },
        "has" | "is" | "type" => match kind_named(&value.to_lowercase()) {
            Some(kind) if !refinements.kinds.contains(&kind) => refinements.toggle_kind(kind),
            Some(_) => {}
            None => return false,
        },
        key @ ("before" | "after" | "on" | "during") => match day(value, today) {
            Some(day) => refinements.date = date_filter(key, day, refinements.date, today),
            None => return false,
        },
        _ => return false,
    }
    true
}

/// `me`, a Matrix ID with or without its server, or the start of one person's name (only when
/// it picks out one person).
pub fn member_named<'a>(value: &str, members: &'a [Member]) -> Option<&'a Member> {
    let wanted = normalize_for_search(value.strip_prefix('@').unwrap_or(value));
    if wanted.is_empty() {
        return None;
    }
    if wanted == "me" {
        return members.iter().find(|m| m.is_you);
    }
    let exact = members.iter().find(|m| {
        let id = normalize_for_search(&m.user_id);
        id == format!("@{wanted}") || id.starts_with(&format!("@{wanted}:"))
    });
    if exact.is_some() {
        return exact;
    }
    let mut by_name = members
        .iter()
        .filter(|m| normalize_for_search(&m.name).split(' ').any(|word| word.starts_with(wanted.as_str())));
    match (by_name.next(), by_name.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    }
}

fn kind_named(value: &str) -> Option<MessageKind> {
    Some(match value {
        "photo" | "photos" | "image" | "images" | "picture" | "pictures" => MessageKind::Photo,
        "video" | "videos" => MessageKind::Video,
        "file" | "files" | "document" | "documents" => MessageKind::File,
        "link" | "links" | "url" | "urls" => MessageKind::Link,
        "audio" | "voice" | "voicemessage" | "recording" => MessageKind::Audio,
        "poll" | "polls" => MessageKind::Poll,
        _ => return None,
    })
}

/// A day as `2024-05-01`, `today` or `yesterday`. Typed dates are ISO dates whatever calendar
/// the device uses.
fn day(value: &str, today: NaiveDate) -> Option<NaiveDate> {
    match value.to_lowercase().as_str() {
        "today" => Some(today),
        "yesterday" => today.pred_opt(),
        _ => NaiveDate::parse_from_str(value, "%Y-%m-%d").ok(),
    }
}

/// `before:` and `after:` keep the other end of a range already typed, unless it would leave
/// nothing between them.
fn date_filter(key: &str, day: NaiveDate, current: SearchDate, today: NaiveDate) -> SearchDate {
    let (after, before) = current.days(today);
    let next = day.succ_opt();
    match key {
        "before" => SearchDate::Range { after: after.filter(|a| *a < day), before: Some(day) },
        "after" => SearchDate::Range { after: next, before: before.filter(|b| next.is_none_or(|n| *b > n)) },
        _ => SearchDate::Range { after: Some(day), before: next },
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, NaiveDate, TimeZone};
    use xenia_core::{Member, MessageKind};

    use super::*;

    fn member(id: &str, name: &str, you: bool) -> Member {
        Member {
            user_id: id.into(),
            name: name.into(),
            avatar_url: None,
            is_invited: false,
            is_admin: false,
            is_you: you,
        }
    }

    fn people() -> Vec<Member> {
        vec![
            member("@luke:localhost", "Luke", true),
            member("@maya:localhost", "Maya Okafor", false),
            member("@sam:localhost", "Sam Reed", false),
            member("@samira:localhost", "Samira Haddad", false),
        ]
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 7).unwrap_or_default()
    }

    fn absorb_all(query: &str, finishing: bool) -> Option<Absorbed> {
        absorb(query, &Refinements::default(), &people(), false, finishing, today())
    }

    #[test]
    fn finished_filters_leave_the_words_and_the_one_being_typed_waits() {
        let typed = absorb_all("lunch from:maya ", false).unwrap_or_else(|| panic!("absorbed"));
        assert_eq!(typed.query, "lunch ");
        assert_eq!(typed.refinements.sender.map(|m| m.user_id), Some("@maya:localhost".into()));
        assert!(absorb_all("lunch from:maya", false).is_none());
        let finished = absorb_all("from:maya", true).unwrap_or_else(|| panic!("absorbed on Return"));
        assert_eq!(finished.query, "");
    }

    #[test]
    fn people_are_found_by_id_by_me_and_by_a_name_only_one_has() {
        let all = people();
        assert_eq!(member_named("me", &all).map(|m| m.name.as_str()), Some("Luke"));
        assert_eq!(member_named("@sam", &all).map(|m| m.name.as_str()), Some("Sam Reed"));
        assert_eq!(member_named("sam:localhost", &all).map(|m| m.name.as_str()), Some("Sam Reed"));
        assert_eq!(member_named("okafor", &all).map(|m| m.name.as_str()), Some("Maya Okafor"));
        // "sam" starts two names, but it is Sam's ID: the ID wins. "sa" is nobody in particular.
        assert!(member_named("sa", &all).is_none());
        assert!(member_named("nobody", &all).is_none());
        assert!(absorb_all("from:nobody ", false).is_none());
    }

    #[test]
    fn kinds_mentions_and_dates_become_filters() {
        let typed =
            absorb_all("has:links is:photo @me before:2026-05-01 ", false).unwrap_or_else(|| panic!("absorbed"));
        assert_eq!(typed.query, "");
        let r = &typed.refinements;
        assert_eq!(r.kinds, vec![MessageKind::Photo, MessageKind::Link]);
        assert!(r.mentions_me);
        assert_eq!(r.date, SearchDate::Range { after: None, before: NaiveDate::from_ymd_opt(2026, 5, 1) });
        // A chat with one person has no Mentions filter.
        let direct = absorb("@me ", &Refinements::default(), &people(), true, false, today());
        assert!(direct.is_none());
        assert!(absorb_all("has:nothing ", false).is_none());
        assert!(absorb_all("before:2026-13-01 ", false).is_none());
    }

    #[test]
    fn a_range_keeps_its_other_end_unless_it_would_be_empty() {
        let after = absorb_all("after:2026-03-01 before:2026-04-01 ", false).unwrap_or_else(|| panic!("absorbed"));
        assert_eq!(
            after.refinements.date,
            SearchDate::Range {
                after: NaiveDate::from_ymd_opt(2026, 3, 2),
                before: NaiveDate::from_ymd_opt(2026, 4, 1)
            }
        );
        let flipped = absorb_all("before:2026-03-01 after:2026-04-01 ", false).unwrap_or_else(|| panic!("absorbed"));
        assert_eq!(
            flipped.refinements.date,
            SearchDate::Range { after: NaiveDate::from_ymd_opt(2026, 4, 2), before: None }
        );
        let on = absorb_all("on:yesterday ", false).unwrap_or_else(|| panic!("absorbed"));
        let day_first = DateStyle { twelve_hour: false, month_first: false };
        let month_first = DateStyle { twelve_hour: true, month_first: true };
        assert_eq!(on.refinements.date.title(day_first), "6 Dec 2026");
        assert_eq!(on.refinements.date.title(month_first), "Dec 6, 2026");
    }

    #[test]
    fn filters_use_the_local_day_boundaries() {
        let zone = FixedOffset::east_opt(3600).unwrap_or_else(|| unreachable!());
        let now = zone.with_ymd_and_hms(2026, 12, 7, 15, 0, 0).single().unwrap_or_else(|| unreachable!());
        let r = Refinements { date: SearchDate::Today, ..Refinements::default() };
        let start = zone.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).single().map(|t| t.timestamp_millis());
        assert_eq!(r.filters_at(now).after_ms, start);
        assert_eq!(r.filters_at(now).before_ms, None);
        assert_eq!(kinds_title(&[MessageKind::Photo, MessageKind::Link, MessageKind::File]), "Photos, Links or Files");
    }
}
