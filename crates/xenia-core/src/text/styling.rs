//! XMPP message styling (XEP-0393): the plain-text markup XMPP clients write, as the same
//! blocks and spans Matrix's HTML becomes.
//!
//! Blocks: lines starting with `>` are quotes (deeper `>>` read as one quote), a line starting
//! with three backticks opens a preformatted block that runs to a line of only three backticks
//! (or the end of the message), and everything else is plain text, consecutive lines together.
//! Spans: `*strong*`, `_emphasis_`, `~strike~` and `` `code` ``, which open at the start of a
//! line, after whitespace or after another opening directive, never before whitespace, and close
//! at the first matching directive on the same line that doesn't follow whitespace. Nothing
//! styles inside code. The directives themselves aren't shown.
//!
//! Message text is someone else's: the parser is linear in the message's length (each closing
//! directive is found by binary search, never by rescanning), nests at most four deep (one per
//! kind of span) and never panics, whatever the input.

use super::rich::{RichBlock, RichSpan, linkify};

/// The longest message styled; anything longer is shown as plain text.
const MAX_STYLED_CHARS: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
}

impl Style {
    /// The style inside a span opened by `directive`, or `None` when that kind is already open.
    fn with(self, directive: char) -> Option<Self> {
        let mut next = self;
        let flag = match directive {
            '*' => &mut next.bold,
            '_' => &mut next.italic,
            '~' => &mut next.strike,
            '`' => &mut next.code,
            _ => return None,
        };
        if *flag {
            return None;
        }
        *flag = true;
        Some(next)
    }
}

fn is_directive(c: char) -> bool {
    matches!(c, '*' | '_' | '~' | '`')
}

/// Parses a styled plain body into blocks.
pub fn parse_styling(text: &str) -> Vec<RichBlock> {
    let trimmed = text.trim_matches(|c: char| c == '\n' || c == '\r');
    if trimmed.trim().is_empty() {
        return Vec::new();
    }
    if trimmed.chars().count() > MAX_STYLED_CHARS {
        return super::plain_blocks(trimmed);
    }
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut quote: Vec<&str> = Vec::new();
    let mut lines = trimmed.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).peekable();
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("```") {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            let language = rest.trim();
            let mut code: Vec<&str> = Vec::new();
            for inner in lines.by_ref() {
                if inner.trim_end() == "```" {
                    break;
                }
                code.push(inner);
            }
            blocks.push(RichBlock::Code {
                text: code.join("\n"),
                language: (!language.is_empty() && language.len() <= 32).then(|| language.to_owned()),
            });
        } else if let Some(rest) = line.strip_prefix('>') {
            flush_paragraph(&mut paragraph, &mut blocks);
            // Nested quotes read as one; a space after the markers belongs to them.
            let inner = rest.trim_start_matches('>');
            quote.push(inner.strip_prefix(' ').unwrap_or(inner));
        } else {
            flush_quote(&mut quote, &mut blocks);
            paragraph.push(line);
        }
    }
    flush_paragraph(&mut paragraph, &mut blocks);
    flush_quote(&mut quote, &mut blocks);
    blocks
}

fn flush_paragraph(lines: &mut Vec<&str>, blocks: &mut Vec<RichBlock>) {
    if lines.is_empty() {
        return;
    }
    // Blank lines separate paragraphs.
    let mut current: Vec<&str> = Vec::new();
    for line in lines.drain(..) {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(RichBlock::Paragraph { spans: styled_lines(&current) });
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        blocks.push(RichBlock::Paragraph { spans: styled_lines(&current) });
    }
}

fn flush_quote(lines: &mut Vec<&str>, blocks: &mut Vec<RichBlock>) {
    if lines.is_empty() {
        return;
    }
    let spans = styled_lines(lines);
    lines.clear();
    if !spans.is_empty() {
        blocks.push(RichBlock::Quote { spans });
    }
}

/// Lines styled one by one and joined with line breaks.
fn styled_lines(lines: &[&str]) -> Vec<RichSpan> {
    let mut out: Vec<RichSpan> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            push(&mut out, "\n", Style::default(), None);
        }
        let chars: Vec<char> = line.chars().collect();
        spans_of(&chars, Style::default(), &mut out);
    }
    out
}

/// For each kind of directive, where it may close a span on this line, in order.
struct Closers {
    positions: [Vec<usize>; 4],
}

impl Closers {
    fn of(chars: &[char]) -> Self {
        let mut positions: [Vec<usize>; 4] = Default::default();
        for (j, &c) in chars.iter().enumerate() {
            if j > 0
                && !chars[j - 1].is_whitespace()
                && let Some(kind) = kind_index(c)
            {
                positions[kind].push(j);
            }
        }
        Self { positions }
    }

    /// The first closer for `directive` at or after `from`.
    fn first(&self, directive: char, from: usize) -> Option<usize> {
        let list = &self.positions[kind_index(directive)?];
        list.get(list.partition_point(|&p| p < from)).copied()
    }
}

fn kind_index(c: char) -> Option<usize> {
    match c {
        '*' => Some(0),
        '_' => Some(1),
        '~' => Some(2),
        '`' => Some(3),
        _ => None,
    }
}

/// Styles one line (or the inside of a span) into `out`.
fn spans_of(chars: &[char], style: Style, out: &mut Vec<RichSpan>) {
    if style.code {
        push(out, &chars.iter().collect::<String>(), style, None);
        return;
    }
    let closers = Closers::of(chars);
    let mut plain_from = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let opens = is_directive(c)
            && (i == 0 || chars[i - 1].is_whitespace() || is_directive(chars[i - 1]))
            && chars.get(i + 1).is_some_and(|next| !next.is_whitespace());
        if opens
            && let Some(inner_style) = style.with(c)
            && let Some(close) = closers.first(c, i + 2)
        {
            emit_plain(&chars[plain_from..i], style, out);
            spans_of(&chars[i + 1..close], inner_style, out);
            i = close + 1;
            plain_from = i;
            continue;
        }
        i += 1;
    }
    emit_plain(&chars[plain_from..], style, out);
}

/// Text outside code, with its links found.
fn emit_plain(chars: &[char], style: Style, out: &mut Vec<RichSpan>) {
    if chars.is_empty() {
        return;
    }
    let text: String = chars.iter().collect();
    for segment in linkify(&text) {
        push(out, &segment.text, style, segment.url);
    }
}

fn push(out: &mut Vec<RichSpan>, text: &str, style: Style, link: Option<String>) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.bold == style.bold
        && last.italic == style.italic
        && last.strike == style.strike
        && last.code == style.code
        && last.link == link
        && last.mention.is_none()
    {
        last.text.push_str(text);
        return;
    }
    out.push(RichSpan {
        text: text.to_owned(),
        bold: style.bold,
        italic: style.italic,
        strike: style.strike,
        code: style.code,
        link,
        link_mismatch: false,
        mention: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> RichSpan {
        RichSpan { text: text.into(), ..RichSpan::default() }
    }

    fn spans(text: &str) -> Vec<RichSpan> {
        match parse_styling(text).as_slice() {
            [RichBlock::Paragraph { spans }] => spans.clone(),
            other => panic!("expected one paragraph, got {other:?}"),
        }
    }

    #[test]
    fn styles_each_kind_of_span() {
        assert_eq!(
            spans("a *bold* b"),
            vec![plain("a "), RichSpan { text: "bold".into(), bold: true, ..RichSpan::default() }, plain(" b")]
        );
        assert_eq!(spans("_it_")[0], RichSpan { text: "it".into(), italic: true, ..RichSpan::default() });
        assert_eq!(spans("~no~")[0], RichSpan { text: "no".into(), strike: true, ..RichSpan::default() });
        assert_eq!(spans("`x`")[0], RichSpan { text: "x".into(), code: true, ..RichSpan::default() });
    }

    #[test]
    fn spans_nest_across_kinds() {
        let s = spans("*bold _both_*");
        assert_eq!(s[0], RichSpan { text: "bold ".into(), bold: true, ..RichSpan::default() });
        assert_eq!(s[1], RichSpan { text: "both".into(), bold: true, italic: true, ..RichSpan::default() });
    }

    #[test]
    fn nothing_styles_inside_code() {
        assert_eq!(
            spans("`*not bold*`"),
            vec![RichSpan { text: "*not bold*".into(), code: true, ..RichSpan::default() }]
        );
    }

    #[test]
    fn directives_need_the_right_neighbours() {
        assert_eq!(spans("a * b * c"), vec![plain("a * b * c")]);
        assert_eq!(spans("2*3*4"), vec![plain("2*3*4")]);
        assert_eq!(spans("*a *"), vec![plain("*a *")]);
        assert_eq!(spans("**"), vec![plain("**")]);
        assert_eq!(spans("snake_case_name"), vec![plain("snake_case_name")]);
    }

    #[test]
    fn spans_never_cross_lines() {
        let s = spans("*one\ntwo*");
        assert_eq!(s, vec![plain("*one\ntwo*")]);
    }

    #[test]
    fn quotes_and_preformatted_blocks() {
        let blocks = parse_styling("> quoted *word*\n>> deeper\nreply\n```rust\nlet *x* = 1;\n```\nafter");
        assert_eq!(blocks.len(), 4);
        let RichBlock::Quote { spans } = &blocks[0] else { panic!("quote first: {blocks:?}") };
        assert_eq!(spans.iter().map(|s| s.text.as_str()).collect::<String>(), "quoted word\ndeeper");
        assert!(spans.iter().any(|s| s.bold && s.text == "word"));
        assert_eq!(blocks[1], RichBlock::Paragraph { spans: vec![plain("reply")] });
        assert_eq!(blocks[2], RichBlock::Code { text: "let *x* = 1;".into(), language: Some("rust".into()) });
        assert_eq!(blocks[3], RichBlock::Paragraph { spans: vec![plain("after")] });
    }

    #[test]
    fn an_unclosed_preformatted_block_runs_to_the_end() {
        assert_eq!(parse_styling("```\ncode"), vec![RichBlock::Code { text: "code".into(), language: None }]);
    }

    #[test]
    fn links_are_found_outside_code() {
        let s = spans("see https://example.org and `https://not.a.link`");
        assert_eq!(s[1].link.as_deref(), Some("https://example.org"));
        assert!(s.iter().filter(|s| s.code).all(|s| s.link.is_none()));
    }

    #[test]
    fn blank_lines_separate_paragraphs() {
        assert_eq!(parse_styling("one\n\ntwo").len(), 2);
        assert!(parse_styling("\n\n  \n").is_empty());
    }

    #[test]
    fn hostile_input_stays_fast_and_whole() {
        let started = std::time::Instant::now();
        let openers = "*_~`a ".repeat(10_000);
        let blocks = parse_styling(&openers);
        let unstyled = "* ".repeat(30_000);
        parse_styling(&unstyled);
        let many_quotes = ">".repeat(50_000);
        parse_styling(&many_quotes);
        let fences = "```\n".repeat(20_000);
        parse_styling(&fences);
        let closers = format!("*{}", "a*".repeat(30_000));
        parse_styling(&closers);
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "took {:?}", started.elapsed());
        let text: String = blocks.iter().flat_map(|b| b.spans().iter().map(|s| s.text.clone())).collect();
        assert!(!text.is_empty());
    }

    #[test]
    fn odd_characters_never_panic() {
        for input in ["*\u{0301}*", "`\u{200d}`", "_🏳️‍🌈_", "~\r~", ">\r\n>", "*a*b*c*", "```\u{0}", "\u{feff}*x*"]
        {
            parse_styling(input);
        }
    }

    #[test]
    fn text_is_kept_except_directives() {
        let s = spans("*a* _b_ ~c~ `d` e");
        assert_eq!(s.iter().map(|s| s.text.as_str()).collect::<String>(), "a b c d e");
    }
}
