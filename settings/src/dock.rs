//! `torq-agent-dock`: the person's agent as a rail on the screen's left edge (ADR-065, step 1). One
//! layer-shell surface, no window of its own: a static rail for now, the drawer and the conversation come
//! after this spike. `torq-agent-dock --check` asks the agent's status through the same client and prints
//! it, without a desktop.
//!
//! The person's own program: it talks only to their own agent's socket, through torqcli's client, runs
//! nothing as root and holds no secret.

// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::wayland::commands::layer_surface::{Anchor, KeyboardInteractivity, Layer};
use cosmic::iced::Length;
use cosmic::prelude::*;
use cosmic::surface::action::{app_layer_shell, LiveSettings};
use cosmic::widget;
use torq::agent::client::Client;
use torq::agent::conversation;
use torq::agent::setup;

/// What the compositor knows this surface by, and what a person's own settings name.
const APP_ID: &str = "org.torqos.AgentDock";
const NAMESPACE: &str = "torq-agent-dock";

/// The rail's width, in logical pixels.
const RAIL: u32 = 48;

#[derive(Clone, Debug)]
enum Message {}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check") {
        return check();
    }
    let settings = cosmic::app::Settings::default().no_main_window(true);
    match cosmic::app::run::<Dock>(settings, ()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("torq-agent-dock: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// `--check`: the agent's state through the client the rail uses, in the panel's words; exit 0 only if
/// the person's own service answered. No Wayland, no window.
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
            eprintln!("torq-agent-dock: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

struct Dock {
    core: cosmic::Core,
}

/// The rail: the agent's mark in a button, on the layer surface the compositor gave us. Pressing it opens
/// the drawer; there is nothing to open yet.
fn rail(_: &Dock) -> Element<'_, cosmic::Action<Message>> {
    let mark = widget::button::icon(widget::icon::from_name("torqos"));
    widget::container(mark).padding(8).center_x(Length::Fill).center_y(Length::Fill).into()
}

/// The rail's surface: the left edge from top to bottom, `RAIL` wide, reserving that width.
fn layer() -> SctkLayerSurfaceSettings {
    SctkLayerSurfaceSettings {
        layer: Layer::Top,
        keyboard_interactivity: KeyboardInteractivity::None,
        anchor: Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
        output: IcedOutput::Active,
        namespace: NAMESPACE.into(),
        size: Some((Some(RAIL), None)),
        exclusive_zone: RAIL as i32,
        ..Default::default()
    }
}

impl cosmic::Application for Dock {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(core: cosmic::Core, _flags: ()) -> (Self, Task<cosmic::Action<Message>>) {
        let surface = app_layer_shell(|_: &Dock| LiveSettings::default(), |_: &mut Dock| layer(), Some(Box::new(rail)));
        (Dock { core }, cosmic::task::message(cosmic::Action::Surface(surface)))
    }

    fn update(&mut self, _message: Message) -> Task<cosmic::Action<Message>> {
        Task::none()
    }

    /// No main window: this is never drawn. The surface's view is `rail`.
    fn view(&self) -> Element<'_, Message> {
        widget::column::with_capacity(0).into()
    }
}
