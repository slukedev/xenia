//! Whether a message answers a query, how well, and which of its words to mark.
//!
//! Words are runs of letters and digits (with their accents, and an apostrophe inside: "don't"),
//! compared without case or accents. Chinese and Japanese characters are a word each, since
//! those scripts don't put spaces between words. Every word of a query must start a word of the
//! message. A query's last word may be half typed, so any word starting with it counts; earlier
//! words of one or two letters ("a", "to") must be whole words, or they'd match almost anything.

use std::ops::Range;

use unicode_normalization::{
    UnicodeNormalization,
    char::{canonical_combining_class, is_combining_mark},
};

use crate::text::TextMark;

/// A query's words, folded, in the order typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Terms {
    words: Vec<String>,
}

/// How a message answered: its rank, and where in its text the match is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub score: u32,
    /// Byte ranges of the text to mark, in order, never overlapping.
    pub marks: Vec<Range<usize>>,
}

/// The query's words side by side, in order.
const PHRASE: u32 = 1_000;
/// The phrase is the whole message.
const WHOLE: u32 = 200;
/// Per query word found as a whole word, or only as the start of one.
const EXACT: u32 = 10;
const PREFIX: u32 = 4;

/// Characters before the first match that a snippet keeps, and how much it keeps in all.
const LEAD: usize = 28;
const LENGTH: usize = 280;

#[derive(Debug, Clone)]
struct Word {
    range: Range<usize>,
    folded: String,
}

impl Terms {
    pub(crate) fn new(query: &str) -> Terms {
        Terms { words: words(query).into_iter().map(|w| w.folded).collect() }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// How `text` answers, or `None` when a word is missing.
    pub(crate) fn answer(&self, text: &str) -> Option<Answer> {
        if self.words.is_empty() {
            return None;
        }
        let found = words(text);
        let mut score = 0;
        for (index, term) in self.words.iter().enumerate() {
            let best = found.iter().filter_map(|word| self.fit(index, term, &word.folded)).max()?;
            score += best;
        }
        let n = self.words.len();
        let phrases: Vec<usize> = (0..found.len().saturating_sub(n - 1))
            .filter(|&start| {
                self.words.iter().enumerate().all(|(i, term)| self.fit(i, term, &found[start + i].folded).is_some())
            })
            .collect();
        let marks = if phrases.is_empty() {
            found
                .iter()
                .filter(|word| self.words.iter().enumerate().any(|(i, term)| self.fit(i, term, &word.folded).is_some()))
                .map(|word| word.range.clone())
                .collect()
        } else {
            score += PHRASE;
            if found.len() == n {
                score += WHOLE;
            }
            let mut marks: Vec<Range<usize>> = Vec::new();
            for start in phrases {
                let range = found[start].range.start..found[start + n - 1].range.end;
                match marks.last_mut() {
                    Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                    _ => marks.push(range),
                }
            }
            marks
        };
        Some(Answer { score, marks })
    }

    /// How well a word of the message answers the query's word at `index`.
    fn fit(&self, index: usize, term: &str, word: &str) -> Option<u32> {
        if word == term {
            return Some(EXACT);
        }
        let may_be_partial = index + 1 == self.words.len() || term.chars().count() >= 3;
        (may_be_partial && word.starts_with(term)).then_some(PREFIX)
    }

    /// What to ask this device's index (tantivy's query syntax): every word required, the last
    /// one also as the start of a word right after the one before it. The index can't find
    /// letters inside a word, or a lone half-typed word; what it returns is checked again here.
    /// `None` when it has nothing it could look for.
    pub(crate) fn index_query(query: &str) -> Option<String> {
        // The index lowercases but keeps accents: ask for the word as typed and without them.
        let typed: Vec<(String, String)> = words(query)
            .into_iter()
            .filter(|w| !w.folded.chars().any(is_cjk))
            .map(|w| (query[w.range].to_lowercase().replace('\u{2019}', "'"), w.folded))
            .collect();
        let either = |(typed, folded): &(String, String)| {
            if typed == folded { format!("\"{folded}\"") } else { format!("(\"{typed}\" \"{folded}\")") }
        };
        let (last, before) = typed.split_last()?;
        let mut parts: Vec<String> = before.iter().map(|w| format!("+{}", either(w))).collect();
        match before.last() {
            Some((previous, _)) => parts.push(format!("+({} \"{previous} {}\"*)", either(last), last.0)),
            None => parts.push(format!("+{}", either(last))),
        }
        Some(parts.join(" "))
    }
}

/// The text on one line, cut to start a little before the first match and to end after a few
/// lines, with each match marked. Ellipses show where it was cut.
pub(crate) fn snippet(text: &str, terms: &Terms) -> Vec<TextMark> {
    let flat = crate::content::one_line(text);
    let marks = terms.answer(&flat).map(|answer| answer.marks).unwrap_or_default();
    let first = marks.first().map_or(0, |m| m.start);
    let start = if flat[..first].chars().count() <= LEAD {
        0
    } else {
        let target = flat.floor_char_boundary(first.saturating_sub(LEAD));
        // From the start of a word, unless the word reaches into the match.
        flat[target..first].find(' ').map_or(target, |space| target + space + 1)
    };
    let end = match flat[start..].char_indices().nth(LENGTH) {
        Some((at, _)) => {
            let cut = start + at;
            let cut = flat[..cut].rfind(' ').filter(|&space| space > first).unwrap_or(cut);
            // Never in the middle of a match.
            marks.iter().find(|m| m.start < cut && cut < m.end).map_or(cut, |m| m.end)
        }
        None => flat.len(),
    };
    let mut out = Vec::new();
    if start > 0 {
        out.push(TextMark { text: "…".to_owned(), is_match: false });
    }
    let mut at = start;
    for mark in marks.iter().filter(|m| m.end > start && m.start < end) {
        let (from, to) = (mark.start.max(start), mark.end.min(end));
        if from > at {
            out.push(TextMark { text: flat[at..from].to_owned(), is_match: false });
        }
        out.push(TextMark { text: flat[from..to].to_owned(), is_match: true });
        at = to;
    }
    if end > at {
        out.push(TextMark { text: flat[at..end].to_owned(), is_match: false });
    }
    if end < flat.len() {
        out.push(TextMark { text: "…".to_owned(), is_match: false });
    }
    // Neighbors of one kind read as one run.
    out.dedup_by(|next, previous| {
        let same = next.is_match == previous.is_match;
        if same {
            previous.text.push_str(&next.text);
        }
        same
    });
    out
}

/// Chinese characters and Japanese kana: a word each.
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        | 0xFF66..=0xFF9F | 0x20000..=0x2FA1F)
}

fn is_apostrophe(c: char) -> bool {
    c == '\'' || c == '\u{2019}'
}

/// Lowercase, without accents, Hebrew points or Arabic vowel marks (anything that sits on a
/// letter), apostrophes straight. Kana keep their voicing marks: か and が are different words.
fn fold(word: &str) -> String {
    word.nfd()
        .filter(|&c| canonical_combining_class(c) == 0 || matches!(c, '\u{3099}' | '\u{309A}'))
        .nfc()
        .collect::<String>()
        .to_lowercase()
        .replace('\u{2019}', "'")
}

fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut chars = text.char_indices().peekable();
    let close = |out: &mut Vec<Word>, start: &mut Option<usize>, end: usize| {
        if let Some(from) = start.take() {
            let folded = fold(&text[from..end]);
            if !folded.is_empty() {
                out.push(Word { range: from..end, folded });
            }
        }
    };
    while let Some((at, c)) = chars.next() {
        let next_is_letter = chars.peek().is_some_and(|&(_, n)| n.is_alphanumeric() && !is_cjk(n));
        if is_cjk(c) {
            close(&mut out, &mut start, at);
            let end = at + c.len_utf8();
            // A mark on a kana (゙) stays with it.
            let end = chars.peek().filter(|&&(_, n)| is_combining_mark(n)).map_or(end, |&(i, n)| i + n.len_utf8());
            if end > at + c.len_utf8() {
                chars.next();
            }
            out.push(Word { range: at..end, folded: fold(&text[at..end]) });
        } else if c.is_alphanumeric() || (start.is_some() && is_combining_mark(c)) {
            start.get_or_insert(at);
        } else if start.is_some() && is_apostrophe(c) && next_is_letter {
            // Inside a word: "don't".
        } else {
            close(&mut out, &mut start, at);
        }
    }
    close(&mut out, &mut start, text.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(text: &str, query: &str) -> Vec<String> {
        let answer = Terms::new(query).answer(text).expect("matches");
        answer.marks.into_iter().map(|m| text[m].to_owned()).collect()
    }

    fn joined(marks: &[TextMark]) -> String {
        marks.iter().map(|m| m.text.as_str()).collect()
    }

    fn matched(marks: &[TextMark]) -> Vec<&str> {
        marks.iter().filter(|m| m.is_match).map(|m| m.text.as_str()).collect()
    }

    const GRIND: &str = "I switched to a finer grind";

    #[test]
    fn every_word_must_start_a_word_of_the_message() {
        let terms = Terms::new(GRIND);
        assert!(terms.answer("I switched to a finer grind and it made a huge difference (#400)").is_some());
        assert!(terms.answer("Is 7 too early for you, or should I book for 7:30?").is_none());
        assert!(terms.answer("Thank you, that's really kind! Happy to send over the slides.").is_none());
        assert!(terms.answer("Anyone want to split a bag of the Colombian beans?").is_none());
    }

    #[test]
    fn short_words_are_whole_words_until_the_last_one() {
        // "to" doesn't stand for "too", but a last word being typed stands for any it starts.
        assert!(Terms::new("to early").answer("Is 7 too early").is_none());
        assert!(Terms::new("early to").answer("Is 7 too early").is_some());
        assert!(Terms::new("fin").answer("a finer grind").is_some());
        assert!(Terms::new("switch grind").answer("I switched to a finer grind").is_some());
    }

    #[test]
    fn the_phrase_is_marked_whole_not_its_letters() {
        assert_eq!(
            marked("I switched to a finer grind and it made a huge difference", GRIND),
            vec!["I switched to a finer grind"]
        );
    }

    #[test]
    fn without_the_phrase_each_word_is_marked_whole() {
        assert_eq!(
            marked("The grind is finer now, I switched to a new one", GRIND),
            vec!["grind", "finer", "I", "switched", "to", "a"]
        );
        // Letters inside other words are never marked.
        assert_eq!(
            marked("Thank you to a friend: finer grind, I switched", GRIND),
            vec!["to", "a", "finer", "grind", "I", "switched"]
        );
    }

    #[test]
    fn phrase_beats_scattered_words_and_whole_messages_beat_both() {
        let terms = Terms::new("finer grind");
        let whole = terms.answer("Finer grind!").unwrap().score;
        let phrase = terms.answer("I switched to a finer grind today").unwrap().score;
        let scattered = terms.answer("grind it finer").unwrap().score;
        let partial = terms.answer("finest grinder").map(|a| a.score);
        assert!(whole > phrase && phrase > scattered);
        assert_eq!(partial, None, "\"finer\" is a whole word to find, not the start of one");
        assert!(Terms::new("finer grind").answer("my finer grinders").unwrap().score < phrase);
    }

    #[test]
    fn case_accents_and_curly_apostrophes_dont_matter() {
        assert_eq!(marked("Lunch at the CAFÉ on Friday", "cafe friday"), vec!["CAFÉ", "Friday"]);
        assert_eq!(marked("Zoë said hi", "ZOE"), vec!["Zoë"]);
        assert_eq!(marked("Don’t forget", "don't"), vec!["Don’t"]);
        assert!(Terms::new("\"lunch\" noon?").answer("lunch at noon").is_some());
        assert!(Terms::new("?! 🎉").is_empty());
    }

    #[test]
    fn emoji_beside_words_stay_out_of_the_marks() {
        let text = "🎉🎉 Party at Maya’s 👨‍👩‍👧 tonight 🇯🇵";
        assert_eq!(marked(text, "party tonight"), vec!["Party", "tonight"]);
        let snip = snippet(text, &Terms::new("tonight"));
        assert_eq!(joined(&snip), text);
        assert_eq!(matched(&snip), vec!["tonight"]);
    }

    #[test]
    fn chinese_and_japanese_match_inside_a_run_of_characters() {
        assert_eq!(marked("明日東京に行きます", "東京"), vec!["東京"]);
        assert_eq!(marked("カフェで会いましょう", "カフェ"), vec!["カフェ"]);
        assert!(Terms::new("大阪").answer("明日東京に行きます").is_none());
        assert!(Terms::new("か").answer("がんばって").is_none());
    }

    #[test]
    fn right_to_left_scripts_match_with_and_without_their_marks() {
        // Hebrew and Arabic, the second with its vowel marks.
        assert_eq!(marked("נפגשים בבית קפה מחר", "קפה"), vec!["קפה"]);
        assert_eq!(marked("مرحبًا بالعالم", "مرحبا"), vec!["مرحبًا"]);
    }

    #[test]
    fn a_snippet_starts_near_the_match_and_says_where_it_was_cut() {
        let text = format!("{} I switched to a finer grind {}", "word ".repeat(30), "tail ".repeat(80));
        let snip = snippet(&text, &Terms::new(GRIND));
        assert!(joined(&snip).starts_with('…') && joined(&snip).ends_with('…'));
        assert_eq!(matched(&snip), vec!["I switched to a finer grind"]);
        let before = joined(&snip).split("I switched").next().unwrap().chars().count();
        assert!(before <= LEAD + 2, "{before} characters before the match");
        assert!(joined(&snip).chars().count() <= LENGTH + 2);
    }

    #[test]
    fn a_short_message_is_its_own_snippet() {
        let snip = snippet("short\n\npineapple   here", &Terms::new("pineapple"));
        assert_eq!(joined(&snip), "short pineapple here");
        assert_eq!(matched(&snip), vec!["pineapple"]);
    }

    #[test]
    fn a_match_is_never_cut() {
        let long = "y".repeat(400);
        let snip = snippet(&format!("a {long} b"), &Terms::new("yyy"));
        assert_eq!(matched(&snip), vec![long.as_str()]);
        assert_eq!(joined(&snip), format!("a {long}…"));
    }

    #[test]
    fn the_index_finds_only_messages_with_every_word() {
        use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, OwnedEventId, UInt, owned_user_id, room_id};
        use matrix_sdk_search::index::{IndexableEvent, RoomIndexOperation, builder::RoomIndexBuilder};

        let messages = [
            "I switched to a finer grind and it made a huge difference",
            "Is 7 too early for you, or should I book for 7:30?",
            "Thank you, that's really kind! Happy to send over the slides.",
            "Anyone want to split a bag of the Colombian beans?",
            "So I switched to a finer grinder",
            "Lunch at the café?",
        ];
        let index = RoomIndexBuilder::new_in_memory(room_id!("!r:x")).build();
        let id = |i: usize| OwnedEventId::try_from(format!("$e{i}")).unwrap();
        let adds = messages.iter().enumerate().map(|(i, body)| {
            let at = MilliSecondsSinceUnixEpoch(UInt::from(i as u32));
            RoomIndexOperation::Add(IndexableEvent::new(
                id(i),
                id(i),
                owned_user_id!("@maya:x"),
                Some(at),
                (*body).to_owned(),
            ))
        });
        index.bulk_execute(adds.collect()).unwrap();
        let found = |query: &str| -> Vec<&str> {
            let asked = Terms::index_query(query).unwrap();
            let result = index.search(&asked, 50, None).unwrap();
            let mut bodies: Vec<&str> =
                result.events.iter().map(|(_, e)| messages[e.as_str()[2..].parse::<usize>().unwrap()]).collect();
            bodies.sort_unstable();
            bodies
        };
        assert_eq!(
            found(GRIND),
            vec!["I switched to a finer grind and it made a huge difference", "So I switched to a finer grinder"]
        );
        assert_eq!(found("café"), vec!["Lunch at the café?"]);
        assert!(found("finer early").is_empty());
    }

    #[test]
    fn the_index_is_asked_for_every_word_and_the_last_as_a_prefix() {
        assert_eq!(Terms::index_query("finer grind").as_deref(), Some("+\"finer\" +(\"grind\" \"finer grind\"*)"));
        assert_eq!(Terms::index_query("Café").as_deref(), Some("+(\"café\" \"cafe\")"));
        assert_eq!(Terms::index_query("don’t \"x\" (y):").as_deref(), Some("+\"don't\" +\"x\" +(\"y\" \"x y\"*)"));
        assert_eq!(Terms::index_query("東京"), None);
        assert_eq!(Terms::index_query("  ?! "), None);
    }
}
