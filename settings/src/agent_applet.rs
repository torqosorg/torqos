//! `torq-agent-applet`: the person's agent in COSMIC's panel (ADR-051 4), beside TorqOS's own. Its mark is
//! quiet while the agent is idle, in the accent while it works, in the warning colour when something is
//! wrong. Its popup: the agent's state and what answers (the engine, and where what it reads goes), a question box whose answer streams
//! below, the proposals the answer made with **Review** (TorqOS Settings' Proposals page), **Stop** while it
//! works, and **Open** (the agent's window). It is the person's own program: it talks only to their own
//! agent's socket, through torqcli's client, runs nothing as root and holds no secret.

// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

mod agentkit;
mod markdown;

use cosmic::applet::token::subscription::{activation_token_subscription, TokenRequest, TokenUpdate};
use cosmic::cctk::sctk::reexports::calloop::channel::Sender as TokenSender;
use cosmic::iced::window::Id;
use cosmic::iced::{Alignment, Length, Rectangle, Subscription};
use cosmic::prelude::*;
use cosmic::surface::action::{app_popup, destroy_popup};
use cosmic::widget;
use std::time::Duration;
use torq::agent::client::{Client, Sessions, Status, Unreachable};
use torq::agent::conversation::{self, Conversation, Fate};
use torq::agent::setup::Engine;
use torq::agent::Event;

fn main() -> cosmic::iced::Result {
    // Through the wrapper the panel starts it by (`torq-applet-run`): it ends with it, and not on its own if the wrapper is gone.
    if !torq::app::with_wrapper() {
        return Ok(());
    }
    cosmic::applet::run::<Applet>(())
}

/// How often the agent is looked at (its service is asked only when it runs: a look never starts it).
const EVERY: Duration = Duration::from_secs(10);
/// How often while the popup is open.
const OPEN: Duration = Duration::from_secs(2);
/// The most of an answer the popup shows; the window has it all.
const SHOWN: usize = 4000;
/// The agent's window, by absolute path (torq::app::system_program).
const WINDOW: &str = "torq-agent-ui";

struct Applet {
    core: cosmic::Core,
    popup: Option<Id>,
    /// The person's own agent, or why they have none.
    client: Result<Client, Unreachable>,
    /// What its service said when last asked (`None`: not running, not asked).
    reach: Result<Option<Status>, Unreachable>,
    engine: Option<Engine>,
    /// What became of the proposals its answers made, by the ledger.
    fates: Vec<(u64, Fate)>,
    /// A look under way: no second while it is.
    looking: bool,
    /// The questions asked here.
    talk: Conversation,
    /// Each answer parsed for drawing, re-parsed only when its text changes.
    markdown: markdown::MarkdownCache,
    question: String,
    /// What a Stop or the like said, until the next action.
    note: Option<String>,
    /// Which conversation of the agent's the last look saw: another one now is a Forget from elsewhere.
    remembered: Option<conversation::Seen>,
    /// The compositor's activation tokens, so the window opened is raised, not left behind.
    tokens: Option<TokenSender<TokenRequest>>,
    /// The Decline in flight and torqcli's question for it, waiting for the person's answer.
    declining: torq::app::DeclineFlow<agentkit::Reply>,
    /// The agent asks to read or edit a file of the person's (ADR-064): waiting for their yes or no.
    file_ask: Option<agentkit::FileAsk>,
    /// The conversations kept, newest first, and which one the service says is current (ADR-067).
    sessions: Option<Sessions>,
    current_id: Option<String>,
}

#[derive(Debug, Clone)]
enum Message {
    Look,
    Looked(agentkit::Look),
    Question(String),
    Ask,
    Heard(Event),
    Lost(String),
    /// Something said beside the answer (the person's instructions could not be used: why).
    Noted(String),
    Stop,
    Stopped(Result<Status, String>),
    Open,
    Review,
    /// Decline a proposal: torqcli's line; its question, the person's answer, what it said.
    Decline(u64),
    DeclineAsked(u64, String, agentkit::Reply),
    Answer(bool),
    FileAsked(agentkit::FileAsk),
    FileAnswer(bool),
    Declined(u64, Result<String, String>),
    /// A conversation picked in the popup: and the service's list after it.
    Select(String),
    Selected(Result<Sessions, String>),
    /// A link in an answer: opened in the person's browser.
    Link(String),
    Settings,
    Token(TokenUpdate),
    PopupClosed(Id),
    Surface(cosmic::surface::Action<Message>),
}

impl Applet {
    /// Bring the parsed answers up to date with the conversation (called when it changes, never per frame).
    fn sync_markdown(&mut self) {
        let turns: Vec<(usize, String)> = self.talk.turns().enumerate().map(|(i, t)| (i, conversation::shown(&t.answer, SHOWN))).collect();
        self.markdown.sync(turns.iter().map(|(i, t)| (*i, t.as_str())));
    }

    fn working(&self) -> bool {
        self.talk.working() || matches!(self.reach, Ok(Some(Status { running: true, .. })))
    }

    fn popup_view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let mut col = widget::column::with_capacity(8).spacing(spacing.space_s).padding(spacing.space_s).width(Length::Fill).height(Length::Fill);
        col = col.push(widget::text::heading("TorqOS Agent"));
        let (line, _) = conversation::glance(&self.reach, self.talk.last());
        col = col.push(widget::text::body(line).width(Length::Fill));
        if let Err(e) = &self.client {
            // No agent of their own here: where to set one up.
            col = col.push(widget::text::caption(e.to_string()).width(Length::Fill));
            col = col.push(widget::divider::horizontal::default());
            col = col.push(widget::button::text("Agent settings").on_press(Message::Settings));
            return self.core.applet.popup_container(col).into();
        }
        if let Some(e) = &self.engine {
            col = col.push(widget::text::caption(e.line()).width(Length::Fill));
        }
        // The current conversation, and the last three to switch to (ADR-067): one current conversation for the
        // person, whichever of their programs asks. A click is that selection.
        if let Some(list) = &self.sessions {
            if let Some(s) = list.sessions.iter().find(|s| s.id == list.current) {
                col = col.push(widget::text::caption(format!("{} · {}", agentkit::session_title(s), agentkit::session_caption(s))).width(Length::Fill));
            }
            if !list.sessions.is_empty() {
                let mut rows = widget::column::with_capacity(3).spacing(spacing.space_xxxs);
                for s in list.sessions.iter().take(3) {
                    let current = s.id == list.current;
                    let title = if current { format!("• {}", agentkit::session_title(s)) } else { agentkit::session_title(s) };
                    rows = rows.push(widget::button::text(title).width(Length::Fill).on_press_maybe((!current).then(|| Message::Select(s.id.clone()))));
                }
                col = col.push(rows);
            }
        }
        // The conversation scrolls; the ask box stays pinned under it.
        let mut talk = widget::column::with_capacity(10).spacing(spacing.space_s).width(Length::Fill);
        if let Some(t) = self.talk.last() {
            talk = talk.push(widget::text::caption(t.question.clone()).width(Length::Fill));
            // Said before the answer, never scrolled out of sight: what it proposes waits for the person.
            if let Some(waits) = t.always_asked() {
                let theme = cosmic::theme::active();
                talk = talk.push(widget::text::caption(waits).class(cosmic::theme::Text::Color(theme.cosmic().warning_color().into())).width(Length::Fill));
            }
            let mut answer = widget::column::with_capacity(4).spacing(spacing.space_xxs);
            if !t.answer.is_empty() {
                // Named as the agent's own words, apart from the rows TorqOS draws.
                answer = answer.push(widget::text::caption(crate::agentkit::AGENTS_WORDS));
                let at = self.talk.turns().count().saturating_sub(1);
                let drawn: Element<'_, Message> = match self.markdown.items(at) {
                    Some(items) if !items.is_empty() => markdown::document(items, markdown::settings(14), |_| None).map(Message::Link).into(),
                    _ => widget::text::body(conversation::shown(&t.answer, SHOWN)).width(Length::Fill).into(),
                };
                answer = answer.push(drawn);
            }
            for e in &t.errors {
                answer = answer.push(widget::text::caption(e.clone()).width(Length::Fill));
            }
            answer = answer.push(widget::text::caption(t.state()));
            talk = talk.push(widget::container(answer).padding(spacing.space_xs).class(cosmic::theme::Container::Secondary));
            for row in t.proposal_rows(&self.fates) {
                let mut line = widget::row::with_capacity(2).align_y(Alignment::Center).push(widget::text::body(row.text).width(Length::Fill));
                if row.review {
                    line = line.push(widget::button::standard("Review").on_press(Message::Review));
                    line = line.push(widget::button::destructive("Decline").on_press_maybe((!self.declining.busy()).then_some(Message::Decline(row.seq))));
                }
                talk = talk.push(line);
            }
        }
        // A Decline's question, as torqcli asks it: the proposal, then yes or no.
        if let Some(q) = self.declining.question() {
            talk = talk.push(widget::container(widget::scrollable(widget::text::monotext(q.trim_end().to_string()).width(Length::Fill))).max_height(200.0));
            talk = talk.push(
                widget::row::with_capacity(2)
                    .spacing(spacing.space_xs)
                    .push(widget::button::destructive("Decline it").on_press(Message::Answer(true)))
                    .push(widget::button::standard("Keep it").on_press(Message::Answer(false))),
            );
        }
        // The agent asks for a file of the person's: exactly what, and why; nothing happens without their yes.
        if let Some(f) = &self.file_ask {
            talk = talk.push(widget::text::heading("File request"));
            talk = talk.push(widget::container(widget::scrollable(widget::text::monotext(f.summary.clone()).width(Length::Fill))).max_height(200.0));
            talk = talk.push(
                widget::row::with_capacity(2)
                    .spacing(spacing.space_xs)
                    .push(widget::button::suggested("Allow").on_press(Message::FileAnswer(true)))
                    .push(widget::button::standard("Deny").on_press(Message::FileAnswer(false))),
            );
        }
        if let Some(n) = &self.note {
            talk = talk.push(widget::text::caption(n.clone()).width(Length::Fill));
        }
        col = col.push(widget::scrollable(talk).height(Length::Fill));
        col = col.push(widget::divider::horizontal::default());
        let mut ask = widget::row::with_capacity(3).spacing(spacing.space_xs).align_y(Alignment::Center);
        ask = ask.push(
            widget::text_input("Ask your agent…", &self.question)
                .on_input(Message::Question)
                .on_submit_maybe((!self.working()).then_some(|_| Message::Ask))
                .width(Length::Fill),
        );
        ask = ask.push(widget::button::suggested("Ask").on_press_maybe((!self.working()).then_some(Message::Ask)));
        if self.working() {
            ask = ask.push(widget::button::destructive("Stop").on_press(Message::Stop));
        }
        col = col.push(ask);
        let mut buttons = widget::row::with_capacity(2).spacing(spacing.space_xs);
        buttons = buttons.push(widget::button::text("Open window").on_press(Message::Open));
        col = col.push(buttons);
        self.core.applet.popup_container(col).into()
    }

    /// A program of the person's, raised if it runs: with an activation token when the compositor gives one. One that
    /// cannot start is said in the popup.
    fn launch(&mut self, exec: &str) {
        let asked = self.tokens.as_ref().is_some_and(|tx| tx.send(TokenRequest { app_id: <Self as cosmic::Application>::APP_ID.to_string(), exec: exec.to_string() }).is_ok());
        // No token to be had (none asked for, or its subscription gone): started without one.
        if !asked {
            self.said_if_not(spawn(exec, None));
        }
    }

    fn said_if_not(&mut self, r: std::io::Result<()>) {
        if let Err(e) = r {
            self.note = Some(format!("Could not start it: {e}"));
        }
    }
}

/// `exec` (a program and its words, none with spaces), with the token that lets it raise its window.
fn spawn(exec: &str, token: Option<String>) -> std::io::Result<()> {
    let mut words = exec.split(' ');
    let Some(program) = words.next() else { return Err(std::io::Error::other("nothing to start")) };
    let mut c = std::process::Command::new(program);
    c.args(words);
    if let Some(t) = token {
        c.env("XDG_ACTIVATION_TOKEN", &t).env("DESKTOP_STARTUP_ID", &t);
    }
    // Waited for on a thread of its own: it leaves no zombie behind.
    let mut child = c.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

impl cosmic::Application for Applet {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = "org.torqos.Agent";

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(core: cosmic::Core, _flags: ()) -> (Self, Task<cosmic::Action<Message>>) {
        let client = Client::mine();
        let app = Applet { core, popup: None, client: client.clone(), reach: Ok(None), engine: None, fates: vec![], looking: true, talk: Conversation::default(), markdown: markdown::MarkdownCache::default(), question: String::new(), note: None, remembered: None, tokens: None, declining: Default::default(), file_ask: None, sessions: None, current_id: None };
        (app, cosmic::task::future(async move { Message::Looked(agentkit::look(client, vec![], vec![]).await) }))
    }

    fn on_close_requested(&self, id: Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn subscription(&self) -> Subscription<Message> {
        // Sooner while the popup is open: what it shows is looked at.
        let every = if self.popup.is_some() { OPEN } else { EVERY };
        Subscription::batch([cosmic::iced::time::every(every).map(|_| Message::Look), activation_token_subscription(0).map(Message::Token)])
    }

    fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        match message {
            Message::Look => {
                if self.looking {
                    return Task::none();
                }
                self.looking = true;
                // The service asked only while it runs: looking never starts it.
                let (client, seqs, known) = (self.client.clone(), self.talk.proposals(), self.fates.clone());
                return cosmic::task::future(async move { Message::Looked(agentkit::look(client, seqs, known).await) });
            }
            Message::Looked(l) => {
                self.looking = false;
                let list = l.sessions.as_ref().ok().and_then(|s| s.as_ref()).cloned();
                let now_current = list.as_ref().map(|s| s.current.clone());
                let was = self.current_id.clone();
                // The current conversation changed elsewhere: a switch (the talk is cleared, nothing said) or a
                // delete (the note). The generation counter alone moves for both; the list decides.
                if let (Some(list), Some(was), Some(now)) = (&list, &was, &now_current) {
                    if was != now {
                        self.talk.clear();
                        self.sync_markdown();
                        self.remembered = Some(conversation::Seen::empty());
                        self.note = list.sessions.iter().all(|s| &s.id != was).then(|| torq::agent::FORGOTTEN_ELSEWHERE.into());
                    }
                } else if let Ok(Some(st)) = &l.reach {
                    if conversation::at_look(&mut self.remembered, st, self.talk.working()) {
                        self.talk.clear();
                        self.sync_markdown();
                        self.note = Some(torq::agent::FORGOTTEN_ELSEWHERE.into());
                    }
                }
                self.client = l.client;
                self.reach = l.reach;
                self.engine = l.engine;
                if let Some(list) = list {
                    self.sessions = Some(list);
                    self.current_id = now_current;
                }
                self.fates = l.fates;
                self.sync_markdown();
            }
            Message::Select(id) => {
                let Ok(client) = self.client.clone() else { return Task::none() };
                return cosmic::task::future(async move {
                    Message::Selected(agentkit::off(move || client.select(&id).map_err(|e| e.to_string())).await.and_then(|r| r))
                });
            }
            Message::Selected(r) => {
                match r {
                    Ok(list) => {
                        self.talk.clear();
                        self.sync_markdown();
                        self.remembered = Some(conversation::Seen::empty());
                        self.current_id = Some(list.current.clone());
                        self.sessions = Some(list);
                        self.note = None;
                    }
                    Err(e) => self.note = Some(e),
                }
                return self.update(Message::Look);
            }
            Message::Question(s) => self.question = s,
            Message::Ask => {
                let Ok(client) = self.client.clone() else { return Task::none() };
                let Some(q) = torq::app::question_to_ask(&self.question, self.working()) else { return Task::none() };
                self.question.clear();
                self.note = None;
                self.talk.asked(&q);
                return agentkit::ask(client, q, None, Message::Heard, Message::Lost, Message::Noted, Message::FileAsked);
            }
            Message::FileAsked(f) => {
                if let Some(old) = self.file_ask.replace(f) {
                    old.reply.send(false);
                }
                self.note = Some("File request: open the panel to answer.".into());
            }
            Message::FileAnswer(yes) => {
                if let Some(f) = self.file_ask.take() {
                    f.reply.send(yes);
                }
                self.note = None;
            }
            Message::Heard(e) => {
                let over = matches!(e, Event::Done { .. });
                self.talk.heard(e);
                self.sync_markdown();
                if over {
                    return self.update(Message::Look);
                }
            }
            Message::Noted(text) => self.note = Some(text),
            Message::Lost(why) => {
                self.talk.lost(&why);
                self.sync_markdown();
                return self.update(Message::Look);
            }
            Message::Stop => {
                let Ok(client) = self.client.clone() else { return Task::none() };
                self.note = Some("Stopping…".into());
                return cosmic::task::future(async move { Message::Stopped(agentkit::off(move || client.stop().map_err(|e| e.to_string())).await.and_then(|r| r)) });
            }
            Message::Stopped(r) => {
                self.note = match r {
                    Ok(_) => None,
                    Err(e) => Some(e),
                };
                return self.update(Message::Look);
            }
            Message::Decline(seq) => {
                if !self.declining.press(seq) {
                    return Task::none();
                }
                self.note = None;
                return agentkit::decline(seq, Message::DeclineAsked, Message::Declined);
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
                    Ok(said) => conversation::shown(said.trim(), 300),
                    Err(e) => e,
                });
                // Its row then says "declined", from the ledger.
                return self.update(Message::Look);
            }
            Message::Open => self.launch(&torq::app::system_program(WINDOW)),
            Message::Review => self.launch(&format!("{} proposals", torq::app::system_program("torq-settings"))),
            Message::Link(url) => {
                if let Err(e) = torq::app::open_url(&url) {
                    self.note = Some(torq::app::said(&e));
                }
            }
            Message::Settings => self.launch(&format!("{} agent", torq::app::system_program("torq-settings"))),
            Message::Token(TokenUpdate::Init(tx)) => self.tokens = Some(tx),
            Message::Token(TokenUpdate::Finished) => self.tokens = None,
            Message::Token(TokenUpdate::ActivationToken { token, exec }) => self.said_if_not(spawn(&exec, token)),
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                }
            }
            Message::Surface(a) => return cosmic::task::message(cosmic::Action::Surface(a)),
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let open = self.popup;
        let (line, mood) = conversation::glance(&self.reach, self.talk.last());
        // At a symbolic icon's size, as the panel's other status icons are (the tunnels applet's way, ADR-050).
        let (w, h) = self.core.applet.suggested_size(true);
        let glyph = widget::icon(agentkit::mark(mood)).width(Length::Fixed(w as f32)).height(Length::Fixed(h as f32));
        let button = self.core.applet.button_from_element(glyph, true).on_press_with_rectangle(move |offset, bounds| {
            if let Some(id) = open {
                return Message::Surface(destroy_popup(id));
            }
            Message::Surface(app_popup::<Applet>(
                |_| Default::default(),
                move |state: &mut Applet| {
                    let id = Id::unique();
                    state.popup = Some(id);
                    let mut settings = state.core.applet.get_popup_settings(state.core.main_window_id().unwrap(), id, Some((480, 720)), None, None);
                    settings.positioner.size_limits = settings.positioner.size_limits
                        .min_width(360.0).min_height(300.0)
                        .max_width(480.0).max_height(720.0);
                    settings.positioner.anchor_rect = Rectangle {
                        x: (bounds.x - offset.x) as i32,
                        y: (bounds.y - offset.y) as i32,
                        width: bounds.width as i32,
                        height: bounds.height as i32,
                    };
                    settings
                },
                Some(Box::new(|state: &Applet| state.popup_view().map(cosmic::Action::App))),
            ))
        });
        self.core.applet.applet_tooltip::<Message>(button, format!("TorqOS Agent: {line}"), self.popup.is_some(), Message::Surface, None).into()
    }

    fn view_window(&self, _id: Id) -> Element<'_, Message> {
        self.popup_view()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}
