//! `torq-agent-ui`: the person's agent in a window of its own (ADR-051 4), "TorqOS Agent" in the menu. The
//! conversation — each question, its answer as it streams, what it did on the way and, said plainly, that
//! what it proposes waits for the person — a box to ask in, **Stop**, **Forget** (asked first), and the proposals
//! it made, each with **Review** (TorqOS Settings' Proposals page). One window per person: started again (by
//! the applet's **Open**, or the menu), it raises the one that runs. `torq-agent-ui --check` asks the agent's
//! status through the same client and prints it, without a window.
//!
//! The person's own program: it talks only to their own agent's socket, through torqcli's client, runs
//! nothing as root and holds no secret.

// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

mod agentkit;
mod agentview;

use agentview::{Message, State};
use cosmic::iced::Subscription;
use cosmic::prelude::*;
use torq::agent::client::Client;
use torq::agent::conversation;
use torq::agent::handoff;
use torq::agent::setup;

/// `--ask <file>`: open with a question and what it is about, handed over in a file of the person's own
/// (`torq::agent::handoff`). Started again, the arguments go to the window that is open (an action of its).
#[derive(Clone, Debug, Default)]
struct Flags {
    action: Option<String>,
    args: Vec<String>,
}

impl cosmic::app::CosmicFlags for Flags {
    type SubCommand = String;
    type Args = Vec<String>;

    fn action(&self) -> Option<&String> {
        self.action.as_ref()
    }

    fn args(&self) -> Vec<&str> {
        self.args.iter().map(String::as_str).collect()
    }
}

/// The action a handoff is.
const ASK: &str = "ask";

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check") {
        return check();
    }
    let flags = match args.as_slice() {
        [flag, file] if flag == "--ask" => Flags { action: Some(ASK.into()), args: vec![file.clone()] },
        _ => Flags::default(),
    };
    let settings = cosmic::app::Settings::default().size_limits(cosmic::iced::Limits::NONE.min_width(420.0).min_height(360.0));
    match cosmic::app::run_single_instance::<Window>(settings, flags) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("torq-agent-ui: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// `--check`: the agent's state through the client the window uses, in the panel's words; exit 0 only if
/// the person's own service answered.
fn check() -> std::process::ExitCode {
    let reach = Client::mine().and_then(|c| c.status()).map(Some);
    let (line, _) = conversation::glance(&reach, None);
    println!("{line}");
    if let Some(e) = setup::engine() {
        println!("{}", e.line());
    }
    match reach {
        Ok(_) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("torq-agent-ui: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// A key of the window's own (ADR-067).
#[derive(Clone, Copy)]
enum Key {
    New,
    Rename,
}

/// The window's keys: `Ctrl+N` starts a new conversation, `F2` names the one it shows.
fn keys(current: Option<String>) -> Subscription<Message> {
    cosmic::iced::event::listen_with(|event, _, _| match event {
        cosmic::iced::Event::Keyboard(cosmic::iced::keyboard::Event::KeyPressed { key, modifiers, .. }) => match key {
            cosmic::iced::keyboard::Key::Character(c) if modifiers.control() && c.eq_ignore_ascii_case("n") => Some(Key::New),
            cosmic::iced::keyboard::Key::Named(cosmic::iced::keyboard::key::Named::F2) => Some(Key::Rename),
            _ => None,
        },
        _ => None,
    })
    // `with` carries the shown conversation out of the subscription's recipe: `map` may not capture it.
    .with(current)
    .map(|(current, key)| match (key, current) {
        (Key::New, _) => Message::New,
        (Key::Rename, Some(id)) => Message::RenameOpen(id),
        // Nothing is shown to rename: nothing to do (MenuClose closes a menu that is not open).
        (Key::Rename, None) => Message::MenuClose,
    })
}

struct Window {
    core: cosmic::Core,
    state: State,
}

impl Window {
    /// A question handed over in a file (`--ask <file>`): put in the box with what it is about attached, for
    /// the person to read and ask: nothing is sent by itself.
    fn handed(&mut self, files: &[String]) -> Task<cosmic::Action<Message>> {
        let Some(file) = files.first() else { return Task::none() };
        match handoff::take(std::path::Path::new(file)) {
            Ok(h) => {
                // A half-typed question is not lost without a word: the one handed over takes the box, and what
                // was there is said, to copy back.
                let typed = std::mem::replace(&mut self.state.question, h.question);
                self.state.attached = h.context;
                self.state.note = (!typed.trim().is_empty() && typed != self.state.question).then(|| (format!("Question handed over. Unsent text: {}", typed.trim()), false));
            }
            Err(e) => self.state.note = Some((torq::app::said(&e), true)),
        }
        Task::none()
    }
}

impl cosmic::Application for Window {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.torqos.AgentWindow";

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(core: cosmic::Core, flags: Flags) -> (Self, Task<cosmic::Action<Message>>) {
        let mut app = Window { core, state: State::new() };
        let title = match app.core.main_window_id() {
            Some(id) => app.set_window_title("TorqOS Agent".into(), id),
            None => Task::none(),
        };
        let look = app.state.update(Message::Look);
        let handed = app.handed(&flags.args);
        (app, Task::batch([title, look, handed]))
    }

    /// Started again (the applet's Open, the menu): this window raised. With the compositor's token, COSMIC's
    /// toolkit activates it itself; without one, it is asked for focus.
    fn dbus_activation(&mut self, msg: cosmic::dbus_activation::Message) -> Task<cosmic::Action<Message>> {
        // Said in its journal: started again, the window handed over here.
        eprintln!("torq-agent-ui: started again: this window raised");
        // With a question handed over (the key, the launcher, an Ask the agent): put in the box, what is attached shown
        // above it; never asked by itself (any of the person's programs can write a handoff): the person asks.
        let handed = match msg.msg {
            cosmic::dbus_activation::Details::ActivateAction { action, args } if action == ASK => self.handed(&args),
            _ => Task::none(),
        };
        let focus = match self.core.main_window_id() {
            Some(id) => cosmic::iced::window::gain_focus(id),
            None => Task::none(),
        };
        Task::batch([focus, handed])
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([cosmic::iced::time::every(agentview::EVERY).map(|_| Message::Look), keys(self.state.current_id.clone())])
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        self.state.dialog()
    }

    fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        self.state.update(message)
    }

    fn view(&self) -> Element<'_, Message> {
        self.state.view(false)
    }
}
