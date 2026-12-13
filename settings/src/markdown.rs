//! The agent's answers are Markdown: this is the one place that parses and draws them, for the agent's
//! window, the dock's drawer and the panel's applet (ADR-051 4). It is inside `agentview`'s framed "the
//! agent's words" container, so a heading or a list can never pass for one of TorqOS's own rows; raw HTML
//! is not rendered (pulldown-cmark's own rule), and a link is a message the person opens, not markup.

use cosmic::iced::theme::Base as _;
use cosmic::widget::markdown;
use cosmic::Element;

/// One parsed item (iced's own).
pub type Item = markdown::Item;

/// Answers parsed once for a conversation, by turn: a turn is re-parsed only when its text changes (a
/// streamed answer arrives in pieces, and is parsed as it grows).
#[derive(Default)]
pub struct MarkdownCache {
    turns: std::collections::HashMap<usize, (String, Vec<markdown::Item>)>,
}

impl MarkdownCache {
    /// Parse each turn whose text is not what was parsed before. Returns how many were parsed (the rest
    /// kept their items): a test reads this, and a caller may ignore it.
    pub fn sync<'a>(&mut self, turns: impl Iterator<Item = (usize, &'a str)>) -> usize {
        let mut parsed = 0;
        for (at, text) in turns {
            if self.turns.get(&at).is_none_or(|(was, _)| was != text) {
                self.turns.insert(at, (text.to_string(), markdown::parse(text).collect()));
                parsed += 1;
            }
        }
        parsed
    }

    /// The parsed items of one turn, if it has been synced.
    pub fn items(&self, at: usize) -> Option<&[Item]> {
        self.turns.get(&at).map(|(_, items)| items.as_slice())
    }

    /// What one turn's items are drawn from, for a test: the text the items were parsed from.
    #[cfg(test)]
    pub fn source(&self, at: usize) -> Option<&str> {
        self.turns.get(&at).map(|(text, _)| text.as_str())
    }
}

/// One answer, drawn as iced draws Markdown: headings, emphasis, lists, tables, inline code, fenced code
/// in monospace. A link is the message's URI; the caller opens it.
pub fn answer<'a>(items: &'a [Item]) -> Element<'a, markdown::Uri> {
    let theme = cosmic::theme::active();
    let palette = theme.palette().unwrap_or_else(|| cosmic::iced::Theme::Dark.palette());
    markdown::view(items, markdown::Settings::with_text_size(14, markdown::Style::from_palette(palette)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parsed once per text: an unchanged turn keeps its items, and a changed (streamed) one is parsed
    /// again, so a frame draws no parse of its own.
    #[test]
    fn a_turn_is_parsed_when_its_text_changes_and_not_before() {
        let mut cache = MarkdownCache::default();
        assert_eq!(cache.sync([(0, "**bold** and `code`")].into_iter()), 1);
        assert_eq!(cache.items(0).map(<[markdown::Item]>::len), Some(1));
        assert_eq!(cache.sync([(0, "**bold** and `code`")].into_iter()), 0, "unchanged: kept");
        assert_eq!(cache.sync([(0, "## heading")].into_iter()), 1, "streamed: parsed again");
        assert_eq!(cache.source(0), Some("## heading"));
        assert!(matches!(cache.items(0).unwrap()[0], markdown::Item::Heading(..)));
    }
}
