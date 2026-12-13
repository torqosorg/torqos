//! The agent's answers are Markdown, and so are TorqOS's Markdown documents: this is the one place
//! that parses and draws them, for the agent's window, the dock's drawer, the panel's applet
//! (ADR-051 4) and `torq-markdown` (ADR-066). It is inside `agentview`'s framed "the agent's words"
//! container, so a heading or a list can never pass for one of TorqOS's own rows; raw HTML is not
//! rendered (pulldown-cmark's own rule), and a link is a message the person opens, not markup.
//!
//! A document may show images from its own folder: the caller loads them (ADR-066, `markdown_doc`),
//! and this draws them; a URL with no handle is the alternative text, so nothing is ever fetched.

use cosmic::iced::theme::Base as _;
use cosmic::iced::widget::{container, rich_text};
use cosmic::widget::markdown;
use cosmic::Element;

/// The parsed items, and what the viewer and its tests use of iced's Markdown module: the one place
/// that keeps parsing and drawing together.
pub type Item = markdown::Item;
pub type Uri = cosmic::widget::markdown::Uri;
pub type Settings = cosmic::widget::markdown::Settings;
pub type Text = cosmic::widget::markdown::Text;

/// Answers parsed once for a conversation, by turn: a turn is re-parsed only when its text changes (a
/// streamed answer arrives in pieces, and is parsed as it grows). A document is one turn, its file.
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

/// One document: what an answer and a file are both drawn as — headings, emphasis, lists, tables,
/// inline code, fenced code in monospace — with a document's own images shown. `image` is asked for
/// each image URL and answers the widget it should draw, if any (a URL it does not answer draws its
/// alternative text): a remote image is never one, and nothing is fetched here.
pub fn document<'a>(
    items: &'a [Item],
    settings: Settings,
    image: impl Fn(&str) -> Option<Element<'a, Uri>> + 'a,
) -> Element<'a, Uri> {
    struct Document<'a, F> {
        image: F,
        marker: std::marker::PhantomData<&'a ()>,
    }

    impl<'a, F: Fn(&str) -> Option<Element<'a, Uri>> + 'a> markdown::Viewer<'a, Uri, cosmic::Theme, cosmic::Renderer> for Document<'a, F> {
        fn on_link_click(url: Uri) -> Uri {
            url
        }

        fn image(&self, settings: Settings, url: &'a Uri, _title: &'a str, alt: &Text) -> Element<'a, Uri> {
            (self.image)(url).unwrap_or_else(|| {
                container(
                    rich_text(alt.spans(settings.style))
                        .on_link_click(<Self as markdown::Viewer<'a, Uri, cosmic::Theme, cosmic::Renderer>>::on_link_click),
                )
                .padding(settings.spacing.0)
                .class(<cosmic::Theme as markdown::Catalog>::code_block())
                .into()
            })
        }
    }

    markdown::view_with(items, settings, &Document { image, marker: std::marker::PhantomData })
}

/// Markdown's look in TorqOS's theme, at the given base text size (code blocks are monospace).
pub fn settings(text_size: u16) -> Settings {
    let theme = cosmic::theme::active();
    let palette = theme.palette().unwrap_or_else(|| cosmic::iced::Theme::Dark.palette());
    Settings::with_text_size(text_size, markdown::Style::from_palette(palette))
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
