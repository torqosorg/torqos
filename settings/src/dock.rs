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

/// The drawer's width, in logical pixels (the agent's window's smallest width).
const DRAWER: u32 = 420;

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

/// The edge the dock is on. Only the left is built; the type widens when the right edge is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Left,
}

/// The surface's geometry, before the compositor's own settings: what the unit test compares, and the
/// one conversion below turns into `SctkLayerSurfaceSettings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Surface {
    layer: Layer,
    anchor: Anchor,
    size: (u32, Option<u32>),
    exclusive_zone: i32,
    keyboard_interactivity: KeyboardInteractivity,
}

/// The rail closed, or the drawer open over it. `width` is the drawer's width. The rail's width stays
/// reserved (nothing when auto-hide is on): the drawer overlays what the rail reserves.
fn surface(edge: Edge, auto_hide: bool, open: bool, width: u32) -> Surface {
    let size = if open { width } else { RAIL };
    Surface {
        layer: Layer::Top,
        anchor: match edge {
            Edge::Left => Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
        },
        size: (size, None),
        exclusive_zone: if auto_hide { 0 } else { RAIL as i32 },
        keyboard_interactivity: if open { KeyboardInteractivity::OnDemand } else { KeyboardInteractivity::None },
    }
}

/// The one place the plain geometry becomes the compositor's settings.
fn layer(s: Surface) -> SctkLayerSurfaceSettings {
    SctkLayerSurfaceSettings {
        layer: s.layer,
        keyboard_interactivity: s.keyboard_interactivity,
        anchor: s.anchor,
        output: IcedOutput::Active,
        namespace: NAMESPACE.into(),
        size: Some((Some(s.size.0), s.size.1)),
        exclusive_zone: s.exclusive_zone,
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
        let shell = app_layer_shell(|_: &Dock| LiveSettings::default(), |_: &mut Dock| layer(surface(Edge::Left, false, false, DRAWER)), Some(Box::new(rail)));
        (Dock { core }, cosmic::task::message(cosmic::Action::Surface(shell)))
    }

    fn update(&mut self, _message: Message) -> Task<cosmic::Action<Message>> {
        Task::none()
    }

    /// No main window: this is never drawn. The surface's view is `rail`.
    fn view(&self) -> Element<'_, Message> {
        widget::column::with_capacity(0).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rail_is_the_left_edge_and_reserves_its_width() {
        let s = surface(Edge::Left, false, false, DRAWER);
        assert_eq!(s.layer, Layer::Top);
        assert_eq!(s.anchor, Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM);
        assert_eq!(s.size, (RAIL, None));
        assert_eq!(s.exclusive_zone, RAIL as i32);
        assert_eq!(s.keyboard_interactivity, KeyboardInteractivity::None);
    }

    #[test]
    fn the_drawer_opens_over_the_rail_and_takes_the_keyboard_on_demand() {
        let s = surface(Edge::Left, false, true, DRAWER);
        assert_eq!(s.anchor, Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM);
        assert_eq!(s.size, (DRAWER, None));
        assert_eq!(s.exclusive_zone, RAIL as i32);
        assert_eq!(s.keyboard_interactivity, KeyboardInteractivity::OnDemand);
    }

    #[test]
    fn auto_hide_reserves_nothing() {
        let s = surface(Edge::Left, true, false, DRAWER);
        assert_eq!(s.size, (RAIL, None));
        assert_eq!(s.exclusive_zone, 0);
        assert_eq!(s.keyboard_interactivity, KeyboardInteractivity::None);
    }
}
