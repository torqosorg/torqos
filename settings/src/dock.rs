//! `torq-agent-dock`: the person's agent as a floating pill on the screen's left edge (ADR-065), shaped
//! and timed like COSMIC's own dock: its size, padding, corner radius, gap and opacity are read from
//! COSMIC's dock config, and it follows that config while it runs. It auto-hides by default, leaving a
//! handle at the edge; `--no-auto-hide` keeps it shown. `torq-agent-dock --check` asks the agent's
//! status through the same client and prints it, without a desktop.
//!
//! The person's own program: it talks only to their own agent's socket, through torqcli's client, runs
//! nothing as root and holds no secret.

// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

mod agentkit;
mod agentview;

use agentview::State;
use cosmic::cosmic_config::{self, Config, ConfigGet, ConfigSet, CosmicConfigEntry};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::wayland::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, set_anchor, set_exclusive_zone, set_keyboard_interactivity, set_layer, set_margin, set_size,
};
use cosmic::iced::window::Id;
use cosmic::iced::{Alignment, Length, Subscription};
use cosmic::prelude::*;
use cosmic::surface::action::{app_layer_shell, LiveSettings};
use cosmic::widget;
use serde::Deserialize;
use std::time::{Duration, Instant};
use torq::agent::client::{Client, Unreachable};
use torq::agent::conversation;
use torq::agent::setup;

/// What the compositor knows this surface by.
const APP_ID: &str = "org.torqos.AgentDock";
const NAMESPACE: &str = "torq-agent-dock";

/// COSMIC's own dock, which this one is shaped after: its id and version in cosmic-config.
const DOCK_CONFIG: &str = "com.system76.CosmicPanel.Dock";
const DOCK_VERSION: u64 = 1;

/// The drawer's width, in logical pixels (the agent's window's smallest width).
const DRAWER_WIDTH: u32 = 420;
/// The hidden handle's height: a strip tall enough to find and to aim at.
const HANDLE_HEIGHT: u32 = 64;

/// The action `--open` is: the running dock opens its drawer (none running: it starts opened).
const OPEN: &str = "open";

/// How often the auto-hide state is advanced while it runs: a frame's step, so the pill's resize is smooth.
const TICK: Duration = Duration::from_millis(16);

#[derive(Clone, Debug)]
enum Message {
    /// The pointer is on the surface, or has left it: auto-hide's own input.
    Entered,
    Left,
    /// A frame of a wait or a transition.
    Tick,
    /// COSMIC's dock settings, watched while this runs.
    Configured(DockConfig),
    /// The mark was pressed: the drawer opens, or closes.
    Toggle,
    /// Escape: the drawer closes.
    Escape,
    /// The conversation's own messages, from `agentview`.
    Agent(agentview::Message),
}

/// `--open`: the drawer, for a dock already running (an action of its); `--no-auto-hide`: keep the pill
/// shown (the tree's own setting passes it, plan commit 5).
#[derive(Clone, Debug, Default)]
struct Flags {
    action: Option<String>,
    args: Vec<String>,
    auto_hide: bool,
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

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check") {
        return check();
    }
    // No agent account: nothing to show. Exit 0, so the user unit's Restart=on-failure does not loop.
    if let Err(Unreachable::NoAgent(agent)) = Client::mine() {
        eprintln!("torq-agent-dock: no agent account on this machine ({agent})");
        return std::process::ExitCode::SUCCESS;
    }
    // Hidden by default; a tree that wants it shown starts it with this (plan commit 5 passes it).
    let auto_hide = !args.iter().any(|a| a == "--no-auto-hide");
    let open = args.iter().any(|a| a == "--open");
    let flags = Flags { action: open.then(|| OPEN.to_string()), args: vec![], auto_hide };
    let settings = cosmic::app::Settings::default().no_main_window(true);
    match cosmic::app::run_single_instance::<Dock>(settings, flags) {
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

/// A panel size, as COSMIC writes it; the icon sizes are COSMIC's (`PanelSize::get_applet_icon_size`,
/// cosmic-panel 3ce6ce1 cosmic-panel-config/src/panel_config.rs:145-169).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
enum PanelSize {
    XS,
    S,
    M,
    L,
    XL,
    Custom(u32),
}

impl Default for PanelSize {
    fn default() -> Self {
        Self::M
    }
}

impl PanelSize {
    /// The app icon's size in pixels, for a colour icon (what ours is), exactly as COSMIC's dock sizes
    /// its applets. `Custom` follows COSMIC's `s.max(16) / 4 * 4 * 7 / 10`.
    fn icon(self) -> u32 {
        match self {
            Self::XS => 24,
            Self::S => 32,
            Self::M => 40,
            Self::L => 48,
            Self::XL => 56,
            Self::Custom(s) => (s.max(16) / 4 * 4) * 7 / 10,
        }
    }
}

/// Layer as COSMIC's dock config spells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
enum LayerSetting {
    Background,
    Bottom,
    #[default]
    Top,
    Overlay,
}

impl From<LayerSetting> for Layer {
    fn from(value: LayerSetting) -> Self {
        match value {
            LayerSetting::Background => Self::Background,
            LayerSetting::Bottom => Self::Bottom,
            LayerSetting::Top => Self::Top,
            LayerSetting::Overlay => Self::Overlay,
        }
    }
}

/// COSMIC's auto-hide timings, as its dock writes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
struct AutoHideBehavior {
    #[serde(default = "AutoHideBehavior::wait")]
    wait_time: u32,
    #[serde(default = "AutoHideBehavior::transition")]
    transition_time: u32,
    #[serde(default = "AutoHideBehavior::handle")]
    handle_size: u32,
}

impl AutoHideBehavior {
    const fn wait() -> u32 {
        1000
    }
    const fn transition() -> u32 {
        200
    }
    const fn handle() -> u32 {
        4
    }
}

impl Default for AutoHideBehavior {
    fn default() -> Self {
        Self { wait_time: Self::wait(), transition_time: Self::transition(), handle_size: Self::handle() }
    }
}

/// The parts of COSMIC's dock config this program follows. Each key is read on its own, so one that is
/// missing or unparsable keeps COSMIC's default (cosmic-panel 3ce6ce1 cosmic-panel-config/src/panel_config.rs:503-531)
/// and the rest still apply.
#[derive(Clone, Debug, PartialEq)]
struct DockConfig {
    anchor_gap: bool,
    autohide_behavior: AutoHideBehavior,
    autohover_delay_ms: Option<u32>,
    border_radius: u32,
    border_width: f32,
    layer: LayerSetting,
    margin: u16,
    opacity: f32,
    padding: u32,
    size: PanelSize,
}

fn read<T: serde::de::DeserializeOwned>(config: &Config, key: &'static str, errors: &mut Vec<cosmic_config::Error>, into: &mut T) {
    match config.get::<T>(key) {
        Ok(value) => *into = value,
        Err(why) => {
            if why.is_err() {
                errors.push(why);
            }
        }
    }
}

fn reread<T: serde::de::DeserializeOwned + PartialEq>(config: &Config, key: &'static str, errors: &mut Vec<cosmic_config::Error>, keys: &mut Vec<&'static str>, into: &mut T) {
    match config.get::<T>(key) {
        Ok(value) => {
            if *into != value {
                keys.push(key);
            }
            *into = value;
        }
        Err(why) => {
            if why.is_err() {
                errors.push(why);
            }
        }
    }
}

impl CosmicConfigEntry for DockConfig {
    const VERSION: u64 = DOCK_VERSION;

    /// Required by the trait; never called: the dock only reads COSMIC's dock settings, it never writes them.
    fn write_entry(&self, config: &Config) -> Result<(), cosmic_config::Error> {
        config.set("anchor_gap", self.anchor_gap)?;
        config.set("autohide_behavior", self.autohide_behavior)?;
        config.set("autohover_delay_ms", self.autohover_delay_ms)?;
        config.set("border_radius", self.border_radius)?;
        config.set("border_width", self.border_width)?;
        config.set("layer", self.layer)?;
        config.set("margin", self.margin)?;
        config.set("opacity", self.opacity)?;
        config.set("padding", self.padding)?;
        config.set("size", self.size)?;
        Ok(())
    }

    fn get_entry(config: &Config) -> Result<Self, (Vec<cosmic_config::Error>, Self)> {
        let mut out = Self::default();
        let mut errors = Vec::new();
        read(config, "anchor_gap", &mut errors, &mut out.anchor_gap);
        read(config, "autohide_behavior", &mut errors, &mut out.autohide_behavior);
        read(config, "autohover_delay_ms", &mut errors, &mut out.autohover_delay_ms);
        read(config, "border_radius", &mut errors, &mut out.border_radius);
        read(config, "border_width", &mut errors, &mut out.border_width);
        read(config, "layer", &mut errors, &mut out.layer);
        read(config, "margin", &mut errors, &mut out.margin);
        read(config, "opacity", &mut errors, &mut out.opacity);
        read(config, "padding", &mut errors, &mut out.padding);
        read(config, "size", &mut errors, &mut out.size);
        if errors.is_empty() { Ok(out) } else { Err((errors, out)) }
    }

    fn update_keys<T: AsRef<str>>(&mut self, config: &Config, changed: &[T]) -> (Vec<cosmic_config::Error>, Vec<&'static str>) {
        let mut errors = Vec::new();
        let mut keys = Vec::new();
        for key in changed {
            match key.as_ref() {
                "anchor_gap" => reread(config, "anchor_gap", &mut errors, &mut keys, &mut self.anchor_gap),
                "autohide_behavior" => reread(config, "autohide_behavior", &mut errors, &mut keys, &mut self.autohide_behavior),
                "autohover_delay_ms" => reread(config, "autohover_delay_ms", &mut errors, &mut keys, &mut self.autohover_delay_ms),
                "border_radius" => reread(config, "border_radius", &mut errors, &mut keys, &mut self.border_radius),
                "border_width" => reread(config, "border_width", &mut errors, &mut keys, &mut self.border_width),
                "layer" => reread(config, "layer", &mut errors, &mut keys, &mut self.layer),
                "margin" => reread(config, "margin", &mut errors, &mut keys, &mut self.margin),
                "opacity" => reread(config, "opacity", &mut errors, &mut keys, &mut self.opacity),
                "padding" => reread(config, "padding", &mut errors, &mut keys, &mut self.padding),
                "size" => reread(config, "size", &mut errors, &mut keys, &mut self.size),
                _ => (),
            }
        }
        (errors, keys)
    }
}

impl DockConfig {
    /// COSMIC's dock config as it is now; a missing or unreadable one is COSMIC's defaults.
    fn read() -> Self {
        let config = match Config::new(DOCK_CONFIG, DOCK_VERSION) {
            Ok(config) => config,
            Err(e) => {
                eprintln!("torq-agent-dock: COSMIC's dock config: {e}");
                return Self::default();
            }
        };
        match DockConfig::get_entry(&config) {
            Ok(config) => config,
            Err((errors, fallback)) => {
                for e in errors {
                    eprintln!("torq-agent-dock: COSMIC's dock config: {e}");
                }
                fallback
            }
        }
    }
}

impl Default for DockConfig {
    fn default() -> Self {
        // COSMIC's defaults, cosmic-panel-config/src/panel_config.rs:503-531.
        Self {
            anchor_gap: false,
            autohide_behavior: AutoHideBehavior::default(),
            autohover_delay_ms: Some(500),
            border_radius: 8,
            border_width: 0.0,
            layer: LayerSetting::Top,
            margin: 4,
            opacity: 0.8,
            padding: 4,
            size: PanelSize::M,
        }
    }
}

/// The dock's look, worked out from COSMIC's dock config.
#[derive(Clone, Debug)]
struct Look {
    icon: u32,
    width: u32,
    margin: i32,
    radius: u32,
    border_radius: u32,
    border_width: f32,
    opacity: f32,
    padding: u16,
    layer: Layer,
    wait: Duration,
    transition: Duration,
    handle: u32,
    hover: Duration,
}

impl Look {
    fn new(config: DockConfig) -> Self {
        let icon = config.size.icon();
        let width = icon + 2 * config.padding;
        // COSMIC's dock does not let the radius exceed a circle (its own compositor clamps too, but a
        // 160 radius on a 48 px pill is what the owner saw asked for).
        let radius = config.border_radius.min(width / 2);
        Self {
            icon,
            width,
            margin: if config.anchor_gap { config.margin as i32 } else { 0 },
            radius,
            border_radius: config.border_radius,
            border_width: config.border_width,
            opacity: config.opacity.clamp(0.0, 1.0),
            padding: config.padding.min(u16::MAX as u32) as u16,
            layer: config.layer.into(),
            wait: Duration::from_millis(config.autohide_behavior.wait_time.into()),
            transition: Duration::from_millis(config.autohide_behavior.transition_time.into()),
            handle: config.autohide_behavior.handle_size.max(1),
            hover: Duration::from_millis(config.autohover_delay_ms.unwrap_or(0).into()),
        }
    }

    fn height(&self) -> u32 {
        self.width
    }
}

/// The edge the dock is on. Only the left is built; the type widens when the right edge is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Left,
}

/// The surface's geometry, before the compositor's own settings: what the unit test compares, and the
/// one conversion below turns into `SctkLayerSurfaceSettings`. It is an overlay: `exclusive_zone` is 0,
/// so no work area is reserved.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Surface {
    layer: Layer,
    anchor: Anchor,
    size: (u32, Option<u32>),
    exclusive_zone: i32,
    keyboard_interactivity: KeyboardInteractivity,
    margin: (i32, i32, i32, i32),
}

/// The pill at one moment of its show/hide transition: the icon plus padding, vertically centred and
/// `margin` from the edge when COSMIC's dock has `anchor_gap`; hidden, the handle at the edge. No edge on
/// the vertical axis is anchored, so the compositor centres it.
fn pill_at(edge: Edge, look: &Look, width: u32, height: u32, margin: i32) -> Surface {
    Surface {
        layer: look.layer,
        anchor: match edge {
            Edge::Left => Anchor::LEFT,
        },
        size: (width, Some(height)),
        exclusive_zone: 0,
        keyboard_interactivity: KeyboardInteractivity::None,
        margin: (0, 0, 0, margin),
    }
}

fn surface(edge: Edge, look: &Look, shown: bool) -> Surface {
    if shown {
        pill_at(edge, look, look.width, look.height(), look.margin)
    } else {
        pill_at(edge, look, look.handle, HANDLE_HEIGHT, 0)
    }
}

/// The drawer at one moment of its open/close transition: left, top and bottom, `margin` from each when
/// COSMIC's dock has `anchor_gap`, and the keyboard exclusively. Exclusive, not OnDemand: wlr-layer-shell's
/// OnDemand gives the surface the keyboard only after a click, and the person must be able to press
/// Escape the moment the drawer opens. Closing sets it to None, so the desktop gets the keyboard back.
fn drawer_at(edge: Edge, look: &Look, width: u32) -> Surface {
    let gap = look.margin;
    Surface {
        layer: look.layer,
        anchor: match edge {
            Edge::Left => Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
        },
        size: (width, None),
        exclusive_zone: 0,
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        margin: (gap, 0, gap, gap),
    }
}

fn drawer(edge: Edge, look: &Look) -> Surface {
    drawer_at(edge, look, DRAWER_WIDTH)
}

/// The one place the plain geometry becomes the compositor's settings.
fn layer(id: Id, s: Surface) -> SctkLayerSurfaceSettings {
    SctkLayerSurfaceSettings {
        id,
        layer: s.layer,
        keyboard_interactivity: s.keyboard_interactivity,
        anchor: s.anchor,
        output: IcedOutput::Active,
        namespace: NAMESPACE.into(),
        margin: cosmic::iced::platform_specific::runtime::wayland::layer_surface::IcedMargin {
            top: s.margin.0,
            right: s.margin.1,
            bottom: s.margin.2,
            left: s.margin.3,
        },
        size: Some((Some(s.size.0), s.size.1)),
        exclusive_zone: s.exclusive_zone,
        ..Default::default()
    }
}

struct Dock {
    core: cosmic::Core,
    id: Id,
    look: Look,
    auto_hide: bool,
    shown: bool,
    /// The pill's or the drawer's width, height and gap as a transition has them now.
    width: u32,
    height: u32,
    margin: i32,
    /// A show, hide, open or close under way, and where it started.
    animating: Option<Animation>,
    /// When the pointer has been on a hidden handle long enough to show it.
    show_at: Option<Instant>,
    /// When the pointer left a shown pill long enough ago to hide it.
    hide_at: Option<Instant>,
    /// Whether the pointer is on the surface now (it may leave while a transition runs).
    hovering: bool,
    /// The conversation, while the drawer is open.
    drawer: Option<State>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transition {
    Show,
    Hide,
    Open,
    Close,
}

#[derive(Clone, Copy, Debug)]
struct Animation {
    transition: Transition,
    start: Instant,
    from_width: u32,
    from_height: u32,
    from_margin: i32,
}

/// The theme's panel background at the dock's opacity, its border and a radius: the pill and the drawer
/// wear the same surface, only the radius differs.
fn panel<'a>(app: &Dock, radius: u32, opacity: f32, content: Element<'a, cosmic::Action<Message>>) -> Element<'a, cosmic::Action<Message>> {
    let radius = [radius as f32; 4].into();
    let (border_width, padding) = (app.look.border_width, app.look.padding);
    widget::container(content)
        .padding(padding)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::theme::Container::custom(move |theme| {
            let cosmic = theme.cosmic();
            let bg = cosmic.bg_color();
            cosmic::widget::container::Style {
                text_color: Some(cosmic.on_bg_color().into()),
                icon_color: Some(cosmic.on_bg_color().into()),
                background: Some(cosmic::iced::Color::from_rgba(bg.red, bg.green, bg.blue, opacity).into()),
                border: cosmic::iced::Border { radius, width: border_width, color: cosmic.bg_divider().into() },
                ..Default::default()
            }
        }))
        .into()
}

/// The pill: the TorqOS mark in a button. Pressing it opens the drawer.
fn pill(app: &Dock) -> Element<'_, cosmic::Action<Message>> {
    let icon: Element<'_, Message> = widget::icon::from_name("torqos").size(app.look.icon as u16).into();
    let button: Element<'_, Message> = widget::button::custom(icon).padding(0).on_press(Message::Toggle).into();
    panel(app, app.look.radius, app.look.opacity, button.map(cosmic::Action::App))
}

/// The hidden handle: a faint strip of the accent colour, findable and aimable.
fn handle(app: &Dock) -> Element<'_, cosmic::Action<Message>> {
    let radius = [app.look.handle as f32 / 2.0; 4].into();
    let accent: cosmic::iced::Color = cosmic::theme::active().cosmic().accent_color().into();
    let color = cosmic::iced::Color { a: 0.6, ..accent };
    widget::container(widget::text(""))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::theme::Container::custom(move |_| cosmic::widget::container::Style {
            background: Some(color.into()),
            border: cosmic::iced::Border { radius, ..Default::default() },
            ..Default::default()
        }))
        .into()
}

/// The drawer: the shared conversation, with the mark as a close button and its dialogs over it (a layer
/// surface has no window for `Application::dialog` to overlay).
fn drawer_view(app: &Dock) -> Element<'_, cosmic::Action<Message>> {
    let Some(state) = &app.drawer else { return widget::column::with_capacity(0).into() };
    let page = state.view(true).map(Message::Agent).map(cosmic::Action::App);
    let content = if let Some(dialog) = state.dialog() {
        widget::popover(page).modal(true).popup(dialog.map(Message::Agent).map(cosmic::Action::App)).into()
    } else {
        page
    };
    // The pill's opacity is too thin for text over busy windows; the drawer is near-opaque.
    panel(app, app.look.border_radius.min(16), app.look.opacity.max(0.95), content)
}

fn layer_view(app: &Dock) -> Element<'_, cosmic::Action<Message>> {
    if app.drawer.is_some() {
        return drawer_view(app);
    }
    let growing = matches!(app.animating, Some(Animation { transition: Transition::Show, .. }));
    if app.shown || growing {
        pill(app)
    } else {
        handle(app)
    }
}

/// A frame of the surface: size, gap, anchor and keyboard (the drawer takes the keyboard on demand).
fn apply_surface(id: Id, s: Surface) -> Task<cosmic::Action<Message>> {
    Task::batch([
        set_size::<cosmic::Action<Message>>(id, Some(s.size.0), s.size.1),
        set_margin::<cosmic::Action<Message>>(id, s.margin.0, s.margin.1, s.margin.2, s.margin.3),
        set_anchor::<cosmic::Action<Message>>(id, s.anchor),
        set_keyboard_interactivity::<cosmic::Action<Message>>(id, s.keyboard_interactivity),
        set_exclusive_zone::<cosmic::Action<Message>>(id, s.exclusive_zone),
    ])
}

/// The one part a config change moves: the layer.
fn apply_look(id: Id, look: &Look) -> Task<cosmic::Action<Message>> {
    set_layer::<cosmic::Action<Message>>(id, look.layer)
}

impl Dock {
    fn open_drawer(&mut self) -> Task<cosmic::Action<Message>> {
        if self.drawer.is_some() {
            return Task::none();
        }
        self.show_at = None;
        self.hide_at = None;
        let mut state = State::new();
        let look = state.update(agentview::Message::Look).map(|a| a.map(Message::Agent));
        self.drawer = Some(state);
        let now = Instant::now();
        self.animating = Some(Animation { transition: Transition::Open, start: now, from_width: self.width, from_height: self.height, from_margin: self.margin });
        Task::batch([look, apply_surface(self.id, drawer_at(Edge::Left, &self.look, self.width))])
    }

    fn close_drawer(&mut self) -> Task<cosmic::Action<Message>> {
        if self.drawer.is_none() {
            return Task::none();
        }
        self.animating = Some(Animation { transition: Transition::Close, start: Instant::now(), from_width: self.width, from_height: self.height, from_margin: self.margin });
        Task::none()
    }
}

impl cosmic::Application for Dock {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(core: cosmic::Core, flags: Flags) -> (Self, Task<cosmic::Action<Message>>) {
        let look = Look::new(DockConfig::read());
        let open = flags.action.as_deref() == Some(OPEN);
        let shown = !flags.auto_hide;
        let width = if open { DRAWER_WIDTH } else if shown { look.width } else { look.handle };
        let height = if open || shown { look.height() } else { HANDLE_HEIGHT };
        let margin = if open || shown { look.margin } else { 0 };
        let mut app = Dock {
            core,
            id: Id::unique(),
            width,
            height,
            margin,
            look,
            auto_hide: flags.auto_hide,
            shown,
            animating: None,
            show_at: None,
            hide_at: None,
            hovering: false,
            drawer: open.then(State::new),
        };
        let shell = app_layer_shell(|_: &Dock| LiveSettings::default(), |app: &mut Dock| layer(app.id, if app.drawer.is_some() { drawer(Edge::Left, &app.look) } else { surface(Edge::Left, &app.look, app.shown) }), Some(Box::new(layer_view)));
        let mut tasks = vec![cosmic::task::message(cosmic::Action::Surface(shell))];
        if let Some(state) = app.drawer.as_mut() {
            tasks.push(state.update(agentview::Message::Look).map(|a| a.map(Message::Agent)));
        }
        (app, Task::batch(tasks))
    }

    fn dbus_activation(&mut self, msg: cosmic::dbus_activation::Message) -> Task<cosmic::Action<Message>> {
        match msg.msg {
            cosmic::dbus_activation::Details::ActivateAction { action, .. } if action == OPEN => self.open_drawer(),
            _ => Task::none(),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let config = self.watch_config::<DockConfig>(DOCK_CONFIG).map(|update| Message::Configured(update.config));
        let events = cosmic::iced::event::listen_with(|event, _, _| match event {
            cosmic::iced::Event::Mouse(cosmic::iced::mouse::Event::CursorEntered) => Some(Message::Entered),
            cosmic::iced::Event::Mouse(cosmic::iced::mouse::Event::CursorLeft) => Some(Message::Left),
            cosmic::iced::Event::Keyboard(cosmic::iced::keyboard::Event::KeyPressed { key: cosmic::iced::keyboard::Key::Named(cosmic::iced::keyboard::key::Named::Escape), .. }) => Some(Message::Escape),
            _ => None,
        });
        let mut subscriptions = vec![config, events];
        if self.drawer.is_some() {
            subscriptions.push(cosmic::iced::time::every(agentview::EVERY).map(|_| Message::Agent(agentview::Message::Look)));
        }
        // A frame only while something is due: a wait or a transition. At rest the dock wakes for nothing.
        if self.animating.is_some() || (self.auto_hide && (self.show_at.is_some() || self.hide_at.is_some())) {
            subscriptions.push(cosmic::iced::time::every(TICK).map(|_| Message::Tick));
        }
        Subscription::batch(subscriptions)
    }

    fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        match message {
            Message::Configured(config) => {
                self.look = Look::new(config);
                let s = if self.drawer.is_some() {
                    self.width = DRAWER_WIDTH;
                    self.height = self.look.height();
                    self.margin = self.look.margin;
                    drawer(Edge::Left, &self.look)
                } else {
                    self.width = if self.shown { self.look.width } else { self.look.handle };
                    self.height = if self.shown { self.look.height() } else { HANDLE_HEIGHT };
                    self.margin = if self.shown { self.look.margin } else { 0 };
                    surface(Edge::Left, &self.look, self.shown)
                };
                return Task::batch([apply_look(self.id, &self.look), apply_surface(self.id, s)]);
            }
            Message::Entered => {
                self.hovering = true;
                if self.drawer.is_some() || !self.auto_hide {
                    return Task::none();
                }
                self.hide_at = None;
                if !self.shown && self.animating.is_none() {
                    self.show_at = Some(Instant::now() + self.look.hover);
                }
            }
            Message::Left => {
                self.hovering = false;
                if self.drawer.is_some() || !self.auto_hide {
                    return Task::none();
                }
                self.show_at = None;
                if self.shown && self.animating.is_none() {
                    self.hide_at = Some(Instant::now());
                }
            }
            Message::Toggle => return if self.drawer.is_some() { self.close_drawer() } else { self.open_drawer() },
            Message::Escape => return self.close_drawer(),
            Message::Agent(agentview::Message::Toggle) => return self.close_drawer(),
            Message::Agent(message) => {
                let Some(state) = self.drawer.as_mut() else { return Task::none() };
                return state.update(message).map(|a| a.map(Message::Agent));
            }
            Message::Tick => {
                let now = Instant::now();
                if let Some(a) = self.animating {
                    let total = self.look.transition.as_secs_f32();
                    let done = total <= f32::EPSILON;
                    let p = if done { 1.0 } else { (now.saturating_duration_since(a.start).as_secs_f32() / total).min(1.0) };
                    match a.transition {
                        Transition::Show | Transition::Hide => {
                            let to_shown = a.transition == Transition::Show;
                            let (width, height, margin) = if to_shown { (self.look.width, self.look.height(), self.look.margin) } else { (self.look.handle, HANDLE_HEIGHT, 0) };
                            self.width = lerp_u32(a.from_width, width, p);
                            self.height = lerp_u32(a.from_height, height, p);
                            self.margin = lerp_i32(a.from_margin, margin, p);
                            if p >= 1.0 || done {
                                self.shown = to_shown;
                                self.animating = None;
                                self.width = width;
                                self.height = height;
                                self.margin = margin;
                                // The pointer may have left while the pill grew (or entered while it shrank).
                                if to_shown && !self.hovering {
                                    self.hide_at = Some(now);
                                } else if !to_shown && self.hovering {
                                    self.show_at = Some(now + self.look.hover);
                                } else {
                                    self.hide_at = None;
                                }
                                return apply_surface(self.id, surface(Edge::Left, &self.look, self.shown));
                            }
                            return apply_surface(self.id, pill_at(Edge::Left, &self.look, self.width, self.height, self.margin));
                        }
                        Transition::Open | Transition::Close => {
                            let open = a.transition == Transition::Open;
                            let width = if open { DRAWER_WIDTH } else { self.look.width };
                            self.width = lerp_u32(a.from_width, width, p);
                            if p >= 1.0 || done {
                                self.animating = None;
                                if open {
                                    self.width = DRAWER_WIDTH;
                                    self.height = self.look.height();
                                    self.margin = self.look.margin;
                                    return apply_surface(self.id, drawer(Edge::Left, &self.look));
                                }
                                self.drawer = None;
                                self.shown = true;
                                self.width = self.look.width;
                                self.height = self.look.height();
                                self.margin = self.look.margin;
                                // The pointer may be elsewhere already: the wait starts now.
                                self.hide_at = (self.auto_hide && !self.hovering).then(|| now);
                                return apply_surface(self.id, surface(Edge::Left, &self.look, true));
                            }
                            return apply_surface(self.id, drawer_at(Edge::Left, &self.look, self.width));
                        }
                    }
                }
                if self.drawer.is_some() {
                    return Task::none();
                }
                if !self.shown {
                    if self.show_at.is_some_and(|at| now >= at) {
                        self.show_at = None;
                        self.animating = Some(Animation { transition: Transition::Show, start: now, from_width: self.width, from_height: self.height, from_margin: self.margin });
                    }
                } else if self.hide_at.is_some_and(|at| now.saturating_duration_since(at) >= self.look.wait) {
                    self.hide_at = None;
                    self.animating = Some(Animation { transition: Transition::Hide, start: now, from_width: self.width, from_height: self.height, from_margin: self.margin });
                }
            }
        }
        Task::none()
    }

    /// No main window: this is never drawn. The surface's view is `layer_view`.
    fn view(&self) -> Element<'_, Message> {
        widget::column::with_capacity(0).into()
    }
}

fn lerp_u32(from: u32, to: u32, p: f32) -> u32 {
    (from as f32 + (to as f32 - from as f32) * p).round() as u32
}

fn lerp_i32(from: i32, to: i32, p: f32) -> i32 {
    (from as f32 + (to as f32 - from as f32) * p).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look() -> Look {
        Look::new(DockConfig { anchor_gap: true, size: PanelSize::L, ..Default::default() })
    }

    #[test]
    fn cosmic_sizes_give_these_icon_sizes() {
        assert_eq!([PanelSize::XS, PanelSize::S, PanelSize::M, PanelSize::L, PanelSize::XL].map(PanelSize::icon), [24, 32, 40, 48, 56]);
        assert_eq!(PanelSize::Custom(32).icon(), 22);
    }

    #[test]
    fn shown_it_is_a_floating_pill_centred_on_the_left_edge() {
        let s = surface(Edge::Left, &look(), true);
        assert_eq!(s.layer, Layer::Top);
        assert_eq!(s.anchor, Anchor::LEFT);
        assert_eq!(s.size, (56, Some(56)));
        assert_eq!(s.margin, (0, 0, 0, 4));
        assert_eq!(s.keyboard_interactivity, KeyboardInteractivity::None);
    }

    #[test]
    fn without_an_anchor_gap_it_sits_on_the_edge() {
        let mut l = look();
        l.margin = 0;
        assert_eq!(surface(Edge::Left, &l, true).margin, (0, 0, 0, 0));
    }

    #[test]
    fn hidden_it_is_a_findable_handle_at_the_edge() {
        let s = surface(Edge::Left, &look(), false);
        assert_eq!(s.size, (4, Some(64)));
        assert_eq!(s.margin, (0, 0, 0, 0));
        assert_eq!(s.anchor, Anchor::LEFT);
        assert_eq!(s.keyboard_interactivity, KeyboardInteractivity::None);
    }

    #[test]
    fn the_drawer_is_left_top_and_bottom_with_the_keyboard_exclusively() {
        let s = drawer(Edge::Left, &look());
        assert_eq!(s.anchor, Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM);
        assert_eq!(s.size, (420, None));
        assert_eq!(s.margin, (4, 0, 4, 4));
        assert_eq!(s.keyboard_interactivity, KeyboardInteractivity::Exclusive);
        assert_eq!(s.exclusive_zone, 0);
    }

    #[test]
    fn overlay_reserves_no_work_area_pill_or_drawer() {
        assert_eq!(surface(Edge::Left, &look(), true).exclusive_zone, 0);
        assert_eq!(surface(Edge::Left, &look(), false).exclusive_zone, 0);
        assert_eq!(drawer(Edge::Left, &look()).exclusive_zone, 0);
    }
}
