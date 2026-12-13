//! What the agent's window and the dock's drawer draw of the conversation (ADR-051 4), shared as
//! `agentkit` is: the state a client of the agent's socket keeps, a turn with its proposals, and the box
//! a question is asked in. The two programs differ only in where they put it and what closes it.

use cosmic::iced::{Alignment, Length};
use cosmic::prelude::*;
use cosmic::{theme, widget, Element};
use std::time::Duration;
use torq::agent::client::{Client, Sessions, Status, Unreachable};
use torq::agent::conversation::{self, Conversation, Ended, Fate, Turn};
use torq::agent::setup::Engine;
use torq::agent::Session;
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
    /// The conversations kept, newest first, as the service last said them (none: not asked yet).
    sessions: Option<Sessions>,
    /// Which conversation the service said was current: a change is another program's (a switch, or a delete).
    pub(crate) current_id: Option<String>,
    /// The sidebar drawn (the window's: the dock's drawer is too narrow for it).
    sidebar: bool,
    /// The conversation whose Rename/Delete choices are open; and closing them.
    row_menu: Option<String>,
    /// The conversation being renamed, and the words typed.
    renaming: Option<(String, String)>,
    /// The conversation a delete is confirmed for.
    deleting: Option<String>,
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
    /// A conversation picked in the sidebar, a new one, a name, a deletion: and what the service said after.
    Select(String),
    New,
    Selected(Result<Sessions, String>),
    Started(Result<Sessions, String>),
    ToggleSessions,
    RowMenu(String),
    MenuClose,
    RenameOpen(String),
    RenameEdit(String),
    RenameSave,
    RenameCancel,
    Renamed(Result<Sessions, String>),
    DeleteOpen(String),
    DeleteConfirm(bool),
    Deleted(Result<Sessions, String>),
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
            sessions: None,
            current_id: None,
            sidebar: true,
            row_menu: None,
            renaming: None,
            deleting: None,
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

    /// The list after a switch, a new conversation or a delete: this window shows the current one now, its talk
    /// cleared (another conversation's); the look after settles what it is called.
    fn took(&mut self, r: Result<Sessions, String>) -> Result<Sessions, String> {
        let list = r?;
        self.sessions = Some(list.clone());
        self.current_id = Some(list.current.clone());
        self.talk.clear();
        self.sync_markdown();
        self.remembered = Some(conversation::Seen::empty());
        self.note = None;
        Ok(list)
    }

    fn current(&self) -> Option<&Session> {
        let list = self.sessions.as_ref()?;
        list.sessions.iter().find(|s| s.id == list.current)
    }

    /// The window's sidebar: a new conversation, then the ones kept (the current one marked), and what the cap
    /// made the service drop. A row is display only; the … beside it opens Rename and Delete.
    fn sidebar(&self) -> Element<'_, Message> {
        let spacing = theme::spacing();
        let mut col = widget::column::with_capacity(6).spacing(spacing.space_xxs).width(Length::Fill);
        let new = widget::row::with_capacity(2)
            .spacing(spacing.space_xs)
            .align_y(Alignment::Center)
            .push(widget::icon::from_name("list-add-symbolic").size(16))
            .push(widget::text::body("New conversation"));
        col = col.push(widget::button::custom(new).width(Length::Fill).padding([8, 8]).on_press(Message::New));
        col = col.push(widget::divider::horizontal::light());
        match &self.sessions {
            None => col = col.push(widget::text::caption("Looking for your conversations…").width(Length::Fill)),
            Some(list) => {
                if list.removed > 0 {
                    col = col.push(widget::text::caption(format!("Older conversations removed ({} kept)", list.sessions.len())).width(Length::Fill));
                }
                if list.sessions.is_empty() {
                    col = col.push(widget::text::body("No conversations yet. Ask something to begin.").width(Length::Fill));
                }
                for s in &list.sessions {
                    let current = s.id == list.current;
                    let words = widget::column::with_capacity(2)
                        .spacing(spacing.space_xxxs)
                        .push(widget::text::body(crate::agentkit::session_title(s)).width(Length::Fill))
                        .push(widget::text::caption(crate::agentkit::session_caption(s)).width(Length::Fill));
                    let choose = widget::button::custom(words).width(Length::Fill).padding([6, 8]).selected(current).on_press(Message::Select(s.id.clone()));
                    let more = widget::button::icon(widget::icon::from_name("view-more-symbolic")).tooltip("Rename or delete").on_press(Message::RowMenu(s.id.clone()));
                    col = col.push(widget::row::with_capacity(2).spacing(2.0).align_y(Alignment::Center).push(choose).push(more));
                }
            }
        }
        widget::container(widget::scrollable(col).height(Length::Fill))
            .width(Length::Fixed(240.0))
            .height(Length::Fill)
            .padding(spacing.space_xs)
            .into()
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
                let list = l.sessions.as_ref().ok().and_then(|s| s.as_ref()).cloned();
                let now_current = list.as_ref().map(|s| s.current.clone());
                let was = self.current_id.clone();
                // The conversation the service says is current is not this window's: another program switched
                // (the talk is cleared, nothing is said), or deleted it (the note). The generation counter alone
                // moves for both, so the conversations' own list decides.
                if let (Some(list), Some(was), Some(now)) = (&list, &was, &now_current) {
                    if was != now {
                        self.talk.clear();
                        self.sync_markdown();
                        self.remembered = Some(conversation::Seen::empty());
                        self.note = list.sessions.iter().all(|s| &s.id != was).then(|| (torq::agent::FORGOTTEN_ELSEWHERE.into(), false));
                    }
                } else if let Ok(Some(st)) = &l.reach {
                    // An older agent that names no conversations: forgotten when the counter moves.
                    if conversation::at_look(&mut self.remembered, st, self.talk.working()) {
                        self.talk.clear();
                        self.note = Some((torq::agent::FORGOTTEN_ELSEWHERE.into(), false));
                    }
                }
                if let Some(list) = list {
                    self.sessions = Some(list);
                    self.current_id = now_current;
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
            Message::Select(id) => {
                let Ok(client) = self.client.clone() else { return Task::none() };
                self.row_menu = None;
                return cosmic::task::future(async move {
                    Message::Selected(crate::agentkit::off(move || client.select(&id).map_err(|e| e.to_string())).await.and_then(|r| r))
                });
            }
            Message::New => {
                let Ok(client) = self.client.clone() else { return Task::none() };
                return cosmic::task::future(async move {
                    Message::Started(crate::agentkit::off(move || client.new_session().map_err(|e| e.to_string())).await.and_then(|r| r))
                });
            }
            Message::Selected(r) => {
                match r {
                    // The one shown already: its talk is not another conversation's, so it stays.
                    Ok(list) if self.current_id.as_deref() == Some(list.current.as_str()) => {
                        self.sessions = Some(list);
                        self.note = None;
                    }
                    Ok(list) => {
                        let _ = self.took(Ok(list));
                    }
                    Err(e) => self.note = Some((e, true)),
                }
                return self.update(Message::Look);
            }
            Message::Started(r) => {
                match self.took(r) {
                    Ok(_) => self.note = Some(("A new conversation. Ask something to begin.".into(), false)),
                    Err(e) => self.note = Some((e, true)),
                }
                return self.update(Message::Look);
            }
            Message::ToggleSessions => self.sidebar = !self.sidebar,
            Message::RowMenu(id) => self.row_menu = Some(id),
            Message::MenuClose => self.row_menu = None,
            Message::RenameOpen(id) => {
                self.row_menu = None;
                let title = self.sessions.as_ref().and_then(|l| l.sessions.iter().find(|s| s.id == id)).map(|s| s.title.clone()).unwrap_or_default();
                self.renaming = Some((id, title));
            }
            Message::RenameEdit(text) => {
                if let Some((_, typed)) = &mut self.renaming {
                    *typed = text;
                }
            }
            Message::RenameSave => {
                let Some((id, title)) = self.renaming.take() else { return Task::none() };
                let Ok(client) = self.client.clone() else { return Task::none() };
                return cosmic::task::future(async move {
                    Message::Renamed(crate::agentkit::off(move || client.rename(&id, &title).map_err(|e| e.to_string())).await.and_then(|r| r))
                });
            }
            Message::RenameCancel => self.renaming = None,
            Message::Renamed(r) => {
                match r {
                    Ok(list) => {
                        self.sessions = Some(list);
                        self.note = Some(("Named. Your words are kept: the model does not write over them.".into(), false));
                    }
                    Err(e) => self.note = Some((e, true)),
                }
                return self.update(Message::Look);
            }
            Message::DeleteOpen(id) => {
                self.row_menu = None;
                self.deleting = Some(id);
            }
            Message::DeleteConfirm(yes) => {
                let Some(id) = self.deleting.take() else { return Task::none() };
                if !yes {
                    return Task::none();
                }
                let Ok(client) = self.client.clone() else { return Task::none() };
                return cosmic::task::future(async move {
                    Message::Deleted(crate::agentkit::off(move || client.delete(&id).map_err(|e| e.to_string())).await.and_then(|r| r))
                });
            }
            Message::Deleted(r) => {
                match r {
                    // Another conversation went: the one shown, and its talk, stay as they were.
                    Ok(list) if self.current_id.as_deref() == Some(list.current.as_str()) => {
                        self.sessions = Some(list);
                        self.note = Some(("The conversation is deleted.".into(), false));
                    }
                    Ok(list) => {
                        let short: String = list.current.chars().take(8).collect();
                        let _ = self.took(Ok(list));
                        self.note = Some((format!("The conversation is deleted. You are in {short}."), false));
                    }
                    Err(e) => self.note = Some((e, true)),
                }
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
        // What may be done with one conversation (the … beside its row): nothing happens until one is chosen.
        if let Some(id) = &self.row_menu {
            let title = self.sessions.as_ref().and_then(|l| l.sessions.iter().find(|s| &s.id == id)).map(crate::agentkit::session_title).unwrap_or_else(|| "The conversation".into());
            let spacing = theme::spacing();
            let choices = widget::column::with_capacity(3)
                .spacing(spacing.space_xs)
                .push(widget::button::standard("Rename…").on_press(Message::RenameOpen(id.clone())).width(Length::Fill))
                .push(widget::button::destructive("Delete…").on_press(Message::DeleteOpen(id.clone())).width(Length::Fill))
                .push(widget::button::standard("Cancel").on_press(Message::MenuClose).width(Length::Fill));
            return Some(widget::dialog().title(title).control(choices).into());
        }
        if let Some((_, typed)) = &self.renaming {
            return Some(
                widget::dialog()
                    .title("Rename the conversation")
                    .body("Your words, one line: the model never writes over them.")
                    .control(widget::text_input("Its name", typed).on_input(Message::RenameEdit).width(Length::Fill))
                    .primary_action(widget::button::suggested("Save").on_press(Message::RenameSave))
                    .secondary_action(widget::button::standard("Cancel").on_press(Message::RenameCancel))
                    .into(),
            );
        }
        // Deleting the one being answered stops the answer first: one question, then both (ADR-067).
        if let Some(id) = &self.deleting {
            let answering = self.working() && self.current_id.as_deref() == Some(id.as_str());
            let (title, body) = if answering {
                ("Stop the answer and delete this conversation?", "What it has said so far is not kept.")
            } else {
                ("Delete this conversation?", "What is in it is gone; the others are kept.")
            };
            return Some(
                widget::dialog()
                    .title(title)
                    .body(body)
                    .primary_action(widget::button::destructive("Delete").on_press(Message::DeleteConfirm(true)))
                    .secondary_action(widget::button::standard("Cancel").on_press(Message::DeleteConfirm(false)))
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
        if !close_on_mark {
            let list: Element<'_, Message> = widget::button::icon(widget::icon::from_name("view-list-symbolic")).tooltip("Conversations").on_press(Message::ToggleSessions).into();
            head = head.push(list);
        }
        head = head.push(widget::button::text("Open settings").on_press(Message::Settings));
        if close_on_mark {
            let close: Element<'_, Message> = widget::button::icon(widget::icon::from_name("window-close-symbolic")).tooltip("Close").on_press(Message::Toggle).into();
            head = head.push(close);
        }
        page = page.push(head);
        if close_on_mark {
            // The drawer has no room for the sidebar: the current conversation is named here instead.
            if let Some(s) = self.current() {
                page = page.push(widget::text::caption(format!("{} · {}", crate::agentkit::session_title(s), crate::agentkit::session_caption(s))).width(Length::Fill));
            }
        }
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
        let content: Element<'_, Message> = widget::container(page).padding(spacing.space_m).center_x(Length::Fill).into();
        if self.sidebar && !close_on_mark {
            widget::row::with_capacity(2)
                .push(self.sidebar())
                .push(widget::container(content).width(Length::Fill).height(Length::Fill))
                .into()
        } else {
            content
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use torq::agent::TitleFrom;

    fn session(id: &str, title: &str) -> Session {
        Session { id: id.into(), title: title.into(), title_from: TitleFrom::Model, updated_unix: 100, questions: 1, running: false }
    }

    fn listed(current: &str, sessions: Vec<Session>) -> Sessions {
        Sessions { current: current.into(), sessions, removed: 0 }
    }

    fn looked(list: Sessions) -> Message {
        Message::Looked(crate::agentkit::Look {
            client: Err(Unreachable::Broken("a test".into())),
            reach: Ok(None),
            engine: None,
            fates: vec![],
            sessions: Ok(Some(list)),
        })
    }

    /// A list from the service says which conversation is current: another program switched (the window's talk
    /// is cleared, nothing said), or deleted the one it showed (the note). Its own switches land the same way.
    #[test]
    fn a_switch_or_a_delete_from_elsewhere_sets_what_is_shown() {
        let mut state = State::default();
        state.sessions = Some(listed("a", vec![session("a", "A"), session("b", "B")]));
        state.current_id = Some("a".into());
        state.talk.asked("why?");
        state.update(looked(listed("b", vec![session("a", "A"), session("b", "B")])));
        assert_eq!(state.current_id.as_deref(), Some("b"));
        assert_eq!(state.talk.turns().count(), 0, "another conversation's talk is not shown");
        assert!(state.note.is_none(), "a switch says nothing");

        // The conversation it showed is gone: the existing note.
        state.talk.asked("again?");
        state.update(looked(listed("c", vec![session("c", "C")])));
        assert!(state.note.as_ref().is_some_and(|(t, _)| t == torq::agent::FORGOTTEN_ELSEWHERE));

        // Its own switch clears the talk the same way and keeps the current it was given.
        state.talk.asked("still here?");
        state.took(Ok(listed("a", vec![session("a", "A"), session("b", "B")]))).unwrap();
        assert_eq!(state.current_id.as_deref(), Some("a"));
        assert_eq!(state.talk.turns().count(), 0);

        // Picking the one shown, or deleting another, leaves its talk where it was.
        state.talk.asked("kept?");
        state.update(Message::Selected(Ok(listed("a", vec![session("a", "A"), session("b", "B")]))));
        assert_eq!(state.talk.turns().count(), 1, "the same conversation: nothing to clear");
        state.update(Message::Deleted(Ok(listed("a", vec![session("a", "A")]))));
        assert_eq!(state.talk.turns().count(), 1, "another conversation went: this one stays");
    }

    /// Rename and delete are offered per conversation: choosing one asks the question first, cancelling it
    /// leaves everything as it was (and the words typed are the conversation's own name to begin with).
    #[test]
    fn rename_and_delete_ask_first() {
        let mut state = State::default();
        state.sessions = Some(listed("a", vec![session("a", "Wi-Fi drops")]));
        state.update(Message::RowMenu("a".into()));
        assert_eq!(state.row_menu.as_deref(), Some("a"));
        state.update(Message::RenameOpen("a".into()));
        assert_eq!(state.renaming, Some(("a".into(), "Wi-Fi drops".into())));
        state.update(Message::RenameEdit("My own name".into()));
        assert_eq!(state.renaming, Some(("a".into(), "My own name".into())));
        state.update(Message::RenameCancel);
        assert!(state.renaming.is_none());

        state.update(Message::DeleteOpen("a".into()));
        assert_eq!(state.deleting.as_deref(), Some("a"));
        state.update(Message::DeleteConfirm(false));
        assert!(state.deleting.is_none());
        state.update(Message::RowMenu("a".into()));
        state.update(Message::MenuClose);
        assert!(state.row_menu.is_none());
    }
}
