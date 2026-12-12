//! What the agent's window draws of the conversation (ADR-051 4), shared as `agentkit` is: a turn with
//! its proposals, and the box a question is asked in. Generic over the program's message, so the dock
//! can draw the same with its own.

use cosmic::iced::{Alignment, Length};
use cosmic::{theme, widget, Element};
use torq::agent::conversation::{Fate, Turn};

/// How many of the latest turns are shown in full. Earlier ones are folded (50 answers of 64 000
/// characters would be slow to lay out).
pub const FULL: usize = 8;

/// A turn: its question; then, said first where it proposed something, that its proposals wait; its
/// answer (only the question and its end for an older turn, `full` false, so a long sitting stays light
/// to lay out); each proposal with its fate, and Review where it waits. `declining` is true while a
/// Decline's question is in flight.
pub fn turn<'a, M: Clone + 'static>(
    t: &'a Turn,
    fates: &[(u64, Fate)],
    full: bool,
    declining: bool,
    review: M,
    decline: impl Fn(u64) -> M + 'a,
) -> Element<'a, M> {
    let spacing = theme::spacing();
    let theme = theme::active();
    let warn: cosmic::iced::Color = theme.cosmic().warning_color().into();
    let mut col = widget::column::with_capacity(6).spacing(spacing.space_xxs);
    col = col.push(widget::text::heading(t.question.clone()).width(Length::Fill));
    if let Some(waits) = t.always_asked() {
        col = col.push(widget::text::body(waits).class(theme::Text::Color(warn)).width(Length::Fill));
    }
    if full {
        if !t.answer.is_empty() {
            // The agent's words, framed and named as its own: they are not the rows TorqOS draws below
            // them, which they could otherwise imitate ("Proposed #57: applied").
            let words = widget::column::with_capacity(2).spacing(spacing.space_xxxs).push(widget::text::caption(crate::agentkit::AGENTS_WORDS)).push(widget::text::body(t.answer.clone()).width(Length::Fill));
            col = col.push(widget::container(words).padding(spacing.space_xs).class(theme::Container::Secondary).width(Length::Fill));
        }
        for e in &t.errors {
            col = col.push(widget::text::body(e.clone()).width(Length::Fill));
        }
    }
    for row in t.proposal_rows(fates) {
        let mut line = widget::row::with_capacity(2).align_y(Alignment::Center).spacing(spacing.space_xs).push(widget::text::body(row.text).width(Length::Fill));
        if row.review {
            line = line.push(widget::button::standard("Review").on_press(review.clone()));
            line = line.push(widget::button::destructive("Decline…").on_press_maybe((!declining).then(|| decline(row.seq))));
        }
        col = col.push(line);
    }
    col = col.push(widget::text::caption(if full { t.state() } else { format!("{} · an earlier question: its answer is not shown here any more", t.state()) }));
    widget::container(col).padding(spacing.space_s).class(theme::Container::Card).width(Length::Fill).into()
}

/// The box a question is asked in: the input, **Ask**, **Stop** while it works, and **Forget…** (asked
/// first).
pub fn ask_box<'a, M: Clone + 'static>(
    question: &'a str,
    working: bool,
    on_input: impl Fn(String) -> M + 'a,
    ask: M,
    stop: M,
    forget: M,
) -> Element<'a, M> {
    let spacing = theme::spacing();
    let entered = ask.clone();
    let mut row = widget::row::with_capacity(4).spacing(spacing.space_xs).align_y(Alignment::Center);
    row = row.push(
        widget::text_input("Ask your agent…", question)
            .on_input(on_input)
            .on_submit_maybe((!working).then(move || {
                let entered = entered.clone();
                move |_| entered.clone()
            }))
            .width(Length::Fill),
    );
    row = row.push(widget::button::suggested("Ask").on_press_maybe((!working).then_some(ask)));
    if working {
        row = row.push(widget::button::destructive("Stop").on_press(stop));
    }
    row = row.push(widget::button::standard("Forget…").on_press_maybe((!working).then_some(forget)));
    row.into()
}
