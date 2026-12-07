//! A message's rich text, from the spans prepared off the UI thread: emphasis, code, quotes,
//! lists, mentions and links that open only where they say.

use std::rc::Rc;

use nsh_core::prelude::*;

use super::prep::{Paragraph, ParagraphKind, Span};
use crate::theme::{Role, TextRole, Typeset, color, tone};

/// What pressing a link does: open it, or ask first.
pub type OnLink = Rc<dyn Fn(String, bool)>;

/// The paragraphs in the bubble's ink, `jumbo` for a message of only a few emoji.
pub fn rich_text(paragraphs: &[Paragraph], mine: bool, jumbo: bool, on_link: OnLink) -> AnyElement {
    let role = if jumbo { TextRole::Display } else { TextRole::Body };
    view().gap_1().children(paragraphs.iter().map(|p| paragraph(p, mine, role, on_link.clone()))).into_element()
}

fn paragraph(p: &Paragraph, mine: bool, role: TextRole, on_link: OnLink) -> AnyElement {
    let line = || {
        text(SharedString::default())
            .typeset(role)
            .select_text()
            .children(p.spans.iter().map(|s| span(s, mine, on_link.clone())))
    };
    match &p.kind {
        ParagraphKind::Plain => line().into_element(),
        ParagraphKind::Heading(level) => {
            let role = if *level <= 2 { TextRole::Headline } else { TextRole::Callout };
            line().typeset_weight(role, FontWeight::SEMIBOLD).role(AccessibilityRole::Header).into_element()
        }
        ParagraphKind::Quote => view()
            .flex_row()
            .gap_2()
            .child(view().w(px(3.0)).rounded_full().bg(tone(Role::MutedForeground)).opacity(0.5))
            .child(line().flex_1().opacity(0.85))
            .into_element(),
        ParagraphKind::Code => view()
            .px_2()
            .py_1()
            .rounded(px(6.0))
            .bg(tone(Role::Muted))
            .child(line().font_family("monospace").typeset(TextRole::Footnote).text_color(tone(Role::Foreground)))
            .into_element(),
        ParagraphKind::Item { marker, depth } => view()
            .flex_row()
            .gap_1()
            .pl(px(f32::from(*depth) * 16.0))
            .child(text(marker.clone()).typeset(role).tabular_nums())
            .child(line().flex_1())
            .into_element(),
        ParagraphKind::Rule => view().h(px(1.0)).my_1().bg(tone(Role::Separator)).into_element(),
    }
}

fn span(s: &Span, mine: bool, on_link: OnLink) -> AnyElement {
    let mut t = text(s.text.clone());
    if s.bold {
        t = t.font_weight(FontWeight::BOLD);
    }
    if s.italic {
        t = t.italic();
    }
    if s.strike {
        t = t.line_through();
    }
    if s.code {
        t = t.font_family("monospace").bg(tone(Role::Muted));
    }
    if s.mention {
        t = t
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || if mine { color(Role::PrimaryForeground) } else { color(Role::Link) });
    }
    if let Some(link) = &s.link {
        let (url, confirm) = (link.url.clone(), link.confirm);
        t = t
            .underline()
            .text_color(move || if mine { color(Role::PrimaryForeground) } else { color(Role::Link) })
            .role(AccessibilityRole::Link)
            .on_press(move || on_link(url.clone(), confirm));
    }
    t.into_element()
}
