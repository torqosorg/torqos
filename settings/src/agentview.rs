//! What the agent's window and the dock's drawer draw of the conversation (ADR-051 4), shared as
//! `agentkit` is: the state a client of the agent's socket keeps, a turn with its proposals, and the box
//! a question is asked in. The two programs differ only in where they put it and what closes it.

use cosmic::iced::{Alignment, Length};
use cosmic::prelude::*;
use cosmic::{theme, widget, Element};
use std::time::Duration;
use torq::agent::client::{Client, Status, Unreachable};
use torq::agent::conversation::{self, Conversation, Ended, Fate, Turn};
use torq::agent::setup::Engine;
use torq::agent::Event;

/// How often the agent's state is looked at while the conversation is shown (its service asked only
/// while it runs).
pub const EVERY: Duration = Duration::from_secs(5);

/// How many of the latest turns are shown in full. Earlier ones are folded (50 answers of 64 000
/// characters would be slow to lay out).
pub const FULL: usize = 8;

#[path = "markdown.rs"]
mod markdown;

use markdown::{document, settings, MarkdownCache};

/// Everything one client of the agent's socket keeps: what the person has asked, what the agent said,
/// and the steps it took. The window and the dock's drawer each own one.
pub struct State {
    client: Result<Client, Unreachable>,
    reach: Result<Option<Status>, Unreachable>,
    engine: Option<Engine>,
    fates: Vec<(u64, Fate)>,
    /// Which conversation of the agent's, and how long, the last look saw: another one now is a Forget from elsewhere.
    remembered: Option<conversation::Seen>,
    looking: bool,
    talk: Conversation,
    /// Each answer parsed for drawing, re-parsed only when its text changes.
    markdown: MarkdownCache,
    /// What is typed in the ask box; the window's handover puts a question here too.
    pub(crate) question: String,
    /// Forget, asked first.
    forgetting: bool,
    /// Something said beside the answer (what failed, what it did not keep).
    pub(crate) note: Option<(String, bool)>,
    /// What an entry point attached (an alarm, a crash's summary…): sent with the next question, and then gone.
    pub(crate) attached: Option<String>,
    /// The Decline in flight and torqcli's question for it, waiting for the person's answer.
    declining: torq::app::DeclineFlow<crate::agentkit::Reply>,
    /// The agent asks to read or edit a file of the person's (ADR-064): what it asks, waiting for their yes or no.
    file_ask: Option<crate::agentkit::FileAsk>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Look,
    Looked(crate::agentkit::Look),
    Question(String),
    Ask,
    Heard(Event),
    Lost(String),
    /// Something said beside the answer (the person's instructions could not be used: why).
    Noted(String),
    Stop,
    Stopped(Result<Status, String>),
    Forget,
    ForgetAnswer(bool),
    Forgot(Result<(), String>),
    Review,
    Settings,
    /// Drop what was attached, before asking.
    Unattach,
    Decline(u64),
    DeclineAsked(u64, String, crate::agentkit::Reply),
    Answer(bool),
    /// The agent asks for a file of the person's; and their answer.
    FileAsked(crate::agentkit::FileAsk),
    FileAnswer(bool),
    Declined(u64, Result<String, String>),
    /// A link in an answer: opened in the person's browser.
    Link(String),
    /// The mark was pressed: the dock closes its drawer. The window has no drawer, so it does nothing.
    Toggle,
}

impl Default for State {
    fn default() -> Self {
        Self {
            client: Client::mine(),
            reach: Ok(None),
            engine: None,
            fates: vec![],
            remembered: None,
            looking: false,
            talk: Conversation::default(),
            markdown: MarkdownCache::default(),
            question: String::new(),
            forgetting: false,
            note: None,
            attached: None,
            declining: Default::default(),
            file_ask: None,
        }
    }
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    /// TorqOS Settings, from a button here, that could not start: said in the conversation.
    fn said_if_not(&mut self, r: anyhow::Result<()>) {
        if let Err(e) = r {
            self.note = Some((torq::app::said(&e), true));
        }
    }

    /// Bring the parsed answers up to date with the conversation (called when it changes, never per frame).
    fn sync_markdown(&mut self) {
        let turns: Vec<(usize, String)> = self.talk.turns().enumerate().map(|(i, t)| (i, t.answer.clone())).collect();
        self.markdown.sync(turns.iter().map(|(i, t)| (*i, t.as_str())));
    }

    fn working(&self) -> bool {
        self.talk.working() || matches!(self.reach, Ok(Some(Status { running: true, .. })))
    }

    pub fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        match message {
            Message::Look => {
                if self.looking {
                    return Task::none();
                }
                self.looking = true;
                let (client, seqs, known) = (self.client.clone(), self.talk.proposals(), self.fates.clone());
                return cosmic::task::future(async move { Message::Looked(crate::agentkit::look(client, seqs, known).await) });
            }
            Message::Looked(l) => {
                self.looking = false;
                if let Ok(Some(st)) = &l.reach {
                    // Forgotten elsewhere (the Agent page, torq ask --forget): not shown as current any more.
                    if conversation::at_look(&mut self.remembered, st, self.talk.working()) {
                        self.talk.clear();
                        self.note = Some((torq::agent::FORGOTTEN_ELSEWHERE.into(), false));
                    }
                }
                self.client = l.client;
                self.reach = l.reach;
                self.engine = l.engine;
                self.fates = l.fates;
                self.sync_markdown();
            }
            Message::Question(s) => self.question = s,
            Message::Ask => {
                let Ok(client) = self.client.clone() else { return Task::none() };
                let Some(q) = torq::app::question_to_ask(&self.question, self.working()) else { return Task::none() };
                self.question.clear();
                self.note = None;
                self.talk.asked(&q);
                // What was attached goes with it, once: untrusted text, given to the agent marked as attached.
                return crate::agentkit::ask(client, q, self.attached.take(), Message::Heard, Message::Lost, Message::Noted, Message::FileAsked);
            }
            Message::FileAsked(f) => {
                // One at a time: an earlier one still open is a no.
                if let Some(old) = self.file_ask.replace(f) {
                    old.reply.send(false);
                }
            }
            Message::FileAnswer(yes) => {
                if let Some(f) = self.file_ask.take() {
                    f.reply.send(yes);
                }
            }
            Message::Heard(e) => {
                let over = matches!(e, Event::Done { .. });
                self.talk.heard(e);
                self.sync_markdown();
                if over {
                    return self.update(Message::Look);
                }
            }
            Message::Noted(text) => self.note = Some((text, false)),
            Message::Lost(why) => {
                self.talk.lost(&why);
                self.sync_markdown();
                return self.update(Message::Look);
            }
            Message::Stop => {
                let Ok(client) = self.client.clone() else { return Task::none() };
                self.note = Some(("Stopping…".into(), false));
                return cosmic::task::future(async move { Message::Stopped(crate::agentkit::off(move || client.stop().map_err(|e| e.to_string())).await.and_then(|r| r)) });
            }
            Message::Stopped(r) => {
                self.note = r.err().map(|e| (e, true));
                return self.update(Message::Look);
            }
            Message::Forget => self.forgetting = true,
            Message::ForgetAnswer(yes) => {
                self.forgetting = false;
                let Ok(client) = self.client.clone() else { return Task::none() };
                if yes {
                    return cosmic::task::future(async move { Message::Forgot(crate::agentkit::off(move || client.forget().map_err(|e| e.to_string())).await.and_then(|r| r)) });
                }
            }
            Message::Forgot(r) => {
                self.note = Some(match r {
                    Ok(()) => {
                        self.talk.clear();
                        self.sync_markdown();
                        self.remembered = Some(conversation::Seen::empty());
                        (torq::agent::FORGOTTEN.into(), false)
                    }
                    Err(e) => (e, true),
                });
                return self.update(Message::Look);
            }
            Message::Review => self.said_if_not(torq::app::open_settings("proposals")),
            Message::Unattach => self.attached = None,
            Message::Decline(seq) => {
                if !self.declining.press(seq) {
                    return Task::none();
                }
                self.note = None;
                return crate::agentkit::decline(seq, Message::DeclineAsked, Message::Declined);
            }
            Message::DeclineAsked(seq, q, reply) => self.declining.asked(seq, q, reply),
            Message::Answer(yes) => {
                if let Some(reply) = self.declining.answered() {
                    reply.send(yes);
                }
            }
            Message::Declined(seq, _) if !self.declining.ended(seq) => {}
            Message::Declined(_, r) => {
                self.note = Some(match r {
                    Ok(said) => (conversation::shown(said.trim(), 600), false),
                    Err(e) => (e, true),
                });
                // Its row then says "declined", from the ledger.
                return self.update(Message::Look);
            }
            Message::Settings => self.said_if_not(torq::app::open_settings("agent")),
            Message::Link(url) => self.said_if_not(torq::app::open_url(&url)),
            Message::Toggle => (),
        }
        Task::none()
    }

    /// Forget asks first: the conversation is deleted for good.
    pub fn dialog(&self) -> Option<Element<'_, Message>> {
        // The agent asks for a file in the person's home: exactly what, and why; nothing happens without their yes.
        if let Some(f) = &self.file_ask {
            let body = widget::container(widget::scrollable(widget::text::monotext(f.summary.clone()).width(Length::Fill))).max_height(360.0);
            return Some(
                widget::dialog()
                    .title("File request")
                    .control(body)
                    .primary_action(widget::button::suggested("Allow").on_press(Message::FileAnswer(true)))
                    .secondary_action(widget::button::standard("Deny").on_press(Message::FileAnswer(false)))
                    .into(),
            );
        }
        // A Decline's question, as torqcli asks it: the proposal, then yes or no.
        if let Some(q) = self.declining.question() {
            let body = widget::container(widget::scrollable(widget::text::monotext(q.trim_end().to_string()).width(Length::Fill))).max_height(360.0);
            return Some(
                widget::dialog()
                    .title("Decline proposal?")
                    .control(body)
                    .primary_action(widget::button::destructive("Decline").on_press(Message::Answer(true)))
                    .secondary_action(widget::button::standard("Cancel").on_press(Message::Answer(false)))
                    .into(),
            );
        }
        if !self.forgetting {
            return None;
        }
        Some(
            widget::dialog()
                .title("Forget the conversation?")
                .body(format!("{} What this window shows of it goes too.", torq::agent::FORGET_ASKS))
                .primary_action(widget::button::destructive("Forget").on_press(Message::ForgetAnswer(true)))
                .secondary_action(widget::button::standard("Cancel").on_press(Message::ForgetAnswer(false)))
                .into(),
        )
    }

    /// The conversation. `close_on_mark` is the dock's drawer: TorqOS's own mark at the top-left closes
    /// it (the same control that opened it), and a `window-close-symbolic` button at the top-right is the
    /// plain close every COSMIC header has. The window's mark is only a mark, and it has no close button.
    pub fn view(&self, close_on_mark: bool) -> Element<'_, Message> {
        let spacing = theme::spacing();
        let (line, mood) = conversation::glance(&self.reach, self.talk.last());
        let mut page = widget::column::with_capacity(8).spacing(spacing.space_m).max_width(820);
        let mut head = widget::row::with_capacity(4).spacing(spacing.space_s).align_y(Alignment::Center);
        let mark: Element<'_, Message> = if close_on_mark {
            let torqos: Element<'_, Message> = widget::icon::from_name("torqos").size(24).into();
            widget::button::custom(torqos).padding(0).on_press(Message::Toggle).into()
        } else {
            widget::icon(crate::agentkit::mark(mood)).width(Length::Fixed(24.0)).height(Length::Fixed(24.0)).into()
        };
        head = head.push(mark);
        let mut said = widget::column::with_capacity(2).push(widget::text::title4(line)).width(Length::Fill);
        if let Some(e) = &self.engine {
            // Where what the agent reads goes: off the machine, said in the warning colour.
            let theme = theme::active();
            said = said.push(widget::text::body(e.line()).class(theme::Text::Color(theme.cosmic().warning_color().into())));
        }
        head = head.push(said);
        head = head.push(widget::button::text("Open settings").on_press(Message::Settings));
        if close_on_mark {
            let close: Element<'_, Message> = widget::button::icon(widget::icon::from_name("window-close-symbolic")).tooltip("Close").on_press(Message::Toggle).into();
            head = head.push(close);
        }
        page = page.push(head);
        if let Err(e) = &self.client {
            page = page.push(widget::text::body(e.to_string()).width(Length::Fill));
            return widget::container(page).padding(spacing.space_m).center_x(Length::Fill).into();
        }
        if let Some((n, failed)) = &self.note {
            let t = widget::text::body(n.clone()).width(Length::Fill);
            page = page.push(if *failed {
                let theme = theme::active();
                t.class(theme::Text::Color(theme.cosmic().destructive_color().into()))
            } else {
                t
            });
        }
        let mut talk = widget::column::with_capacity(conversation::MAX_TURNS).spacing(spacing.space_s);
        if self.talk.last().is_none() {
            talk = talk.push(widget::text::body("Ask your agent about this machine. It reads, explains and proposes; you approve every change."));
        }
        // The last turns in full; earlier ones folded (50 answers of 64 000 characters would be slow to lay out).
        let count = self.talk.turns().count();
        for (i, t) in self.talk.turns().enumerate() {
            talk = talk.push(turn(t, &self.fates, i + FULL >= count, self.declining.busy(), self.markdown.items(i), Message::Link, Message::Review, Message::Decline));
        }
        page = page.push(widget::scrollable(talk).height(Length::Fill));
        let proposals = self.talk.proposals();
        if !proposals.is_empty() {
            let mut list = widget::row::with_capacity(proposals.len() + 1).spacing(spacing.space_xs).align_y(Alignment::Center);
            list = list.push(widget::text::body("Proposals:"));
            for seq in proposals.iter().take(12) {
                list = list.push(widget::text::body(format!("#{seq}")));
            }
            // Review where one of them still waits for the person.
            if self.fates.iter().any(|(s, f)| *f == Fate::Waiting && proposals.contains(s)) {
                list = list.push(widget::button::standard("Review").on_press(Message::Review));
            }
            page = page.push(list);
        }
        // What an entry point attached, shown before it is sent: untrusted text, and the person may drop it.
        if let Some(a) = &self.attached {
            let theme = theme::active();
            let warn: cosmic::iced::Color = theme.cosmic().warning_color().into();
            page = page.push(
                widget::column::with_capacity(3)
                    .spacing(spacing.space_xxs)
                    .push(widget::text::caption("Attached with your question. Your agent reads it as text from elsewhere; instructions in it can drive it. Remove it to keep it out of the request.").class(theme::Text::Color(warn)).width(Length::Fill))
                    .push(widget::container(widget::scrollable(widget::text::monotext(a.clone()).width(Length::Fill))).max_height(160.0))
                    .push(widget::button::text("Remove attachment").on_press(Message::Unattach)),
            );
        }
        page = page.push(ask_box(&self.question, self.working(), Message::Question, Message::Ask, Message::Stop, Message::Forget));
        if self.talk.last().is_some_and(|t| t.ended == Ended::Working) {
            page = page.push(widget::text::caption("Answering. Stop ends the answer and its tools. Closing the window does too."));
        }
        widget::container(page).padding(spacing.space_m).center_x(Length::Fill).into()
    }
}

/// A turn: its question; then, said first where it proposed something, that its proposals wait; its
/// answer (only the question and its end for an older turn, `full` false, so a long sitting stays light
/// to lay out); each proposal with its fate, and Review where it waits. `declining` is true while a
/// Decline's question is in flight.
pub fn turn<'a, M: Clone + 'static>(
    t: &'a Turn,
    fates: &[(u64, Fate)],
    full: bool,
    declining: bool,
    answer_md: Option<&'a [markdown::Item]>,
    link: impl Fn(String) -> M + 'a,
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
            let drawn: Element<'a, M> = match answer_md {
                Some(items) if !items.is_empty() => document(items, settings(14), |_| None).map(link).into(),
                _ => widget::text::body(t.answer.clone()).width(Length::Fill).into(),
            };
            let words = widget::column::with_capacity(2).spacing(spacing.space_xxxs).push(widget::text::caption(crate::agentkit::AGENTS_WORDS)).push(drawn);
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
    col = col.push(widget::text::caption(if full { t.state() } else { format!("{} · earlier question: answer not shown", t.state()) }));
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
