//! `torq-markdown`: TorqOS's Markdown viewer (ADR-066), a first-class document on the desktop.
//! `torq-markdown <file>` opens it in a window: formatted, scrollable, a readable column centered at
//! 860 px, code blocks in monospace, a **Source** toggle, and the file watched (inotify) so an edit
//! shows at once. A relative link to another Markdown file opens in the same window (**Back** returns),
//! an https link opens in the person's browser through `torq::app::open_url`, and anything else is
//! shown, not opened. An image is shown only from the document's own folder, never fetched.
//!
//! `torq-markdown --peek <file>` is Quick Look: the same document in a compact borderless window that
//! Space or Escape closes. COSMIC Files has no previewer hook (its Space opens a gallery, its Details
//! pane a raw text box) but it does run configured context actions with the file: the desktop ships a
//! **Quick Look** action (modules/desktop.nix), which is as close to Space as COSMIC allows.
//!
//! No file given: the portal's file chooser asks for one. Each launch is its own window (no
//! single-instance handover): a Quick Look must open beside a document already open, and COSMIC Files
//! starts one process per action.
//!
//! `torq-markdown --check <file>` prints the document's parse stats, without a window or a display.

// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

#[path = "markdown.rs"]
mod markdown;
mod markdown_doc;

use cosmic::iced::futures::stream::BoxStream;
use cosmic::iced::keyboard::key::Named;
use cosmic::iced::keyboard::{Event as KeyEvent, Key};
use cosmic::iced::{event, Length, Subscription};
use cosmic::prelude::*;
use cosmic::widget;
use std::io::Read;
use notify::Watcher as _;
use std::path::{Path, PathBuf};

/// The readable column: wider is harder to read, and a document is mostly prose.
const MAX_WIDTH: f32 = 860.0;
/// How much of a file is read: a larger one shows its beginning, and says so.
const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// The borderless Quick Look's size, and the room the same view has in a window.
const PEEK_SIZE: (f32, f32) = (1000.0, 780.0);
const WINDOW_SIZE: (f32, f32) = (960.0, 720.0);

/// What the process was asked for.
#[derive(Clone, Debug, Default)]
struct Flags {
    path: Option<PathBuf>,
    peek: bool,
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check") {
        let Some(file) = args.get(1) else {
            eprintln!("torq-markdown: --check needs a file");
            return std::process::ExitCode::FAILURE;
        };
        return check(Path::new(file));
    }
    let (peek, rest) = match args.split_first() {
        Some((flag, rest)) if flag == "--peek" => (true, rest),
        _ => (false, args.as_slice()),
    };
    if rest.len() > 1 {
        // The entry's `Exec=torq-markdown %F` may hand a selection of several files over: the first
        // opens, and the rest are said to be not shown (one window, one document).
        eprintln!("torq-markdown: one window, one document: opening the first of {} files", rest.len());
    }
    let flags = Flags { path: rest.first().map(PathBuf::from), peek };
    let (width, height) = if peek { PEEK_SIZE } else { WINDOW_SIZE };
    let settings = cosmic::app::Settings::default()
        .size(cosmic::iced::Size::new(width, height))
        .size_limits(cosmic::iced::Limits::NONE.min_width(420.0).min_height(360.0))
        .client_decorations(!peek);
    match cosmic::app::run::<Viewer>(settings, flags) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("torq-markdown: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// `--check`: what the document holds, in the viewer's own parse. No window, no display.
fn check(path: &Path) -> std::process::ExitCode {
    let (text, truncated) = match read_text(path) {
        Ok(read) => read,
        Err(e) => {
            eprintln!("torq-markdown: {}: {e}", path.display());
            return std::process::ExitCode::FAILURE;
        }
    };
    let items: Vec<markdown::Item> = cosmic::widget::markdown::parse(&text).collect();
    let dir = path.parent().unwrap_or(Path::new("."));
    let stats = markdown_doc::stats(&items, dir);
    let mut out = format!("{}: {} bytes, {} lines, {} blocks\n", path.display(), text.len(), text.lines().count(), stats.blocks);
    out += &format!(
        "headings {}, code {}, lists {}, tables {}, quotes {}, rules {}\n",
        stats.headings, stats.code_blocks, stats.lists, stats.tables, stats.quotes, stats.rules
    );
    out += &format!(
        "images: {} shown, {} remote (never fetched), {} not shown\n",
        stats.images_local, stats.images_remote, stats.images_unshown
    );
    if truncated {
        out += &format!("showing the first {} MiB\n", MAX_BYTES / (1024 * 1024));
    }
    // Written at once, and a reader that has gone is no failure: `println!` panics on a closed pipe, which a
    // `| grep -q` closes as soon as it has its line (tests/desktop.nix failed so on 2026-12-18).
    let _ = std::io::Write::write_all(&mut std::io::stdout().lock(), out.as_bytes());
    std::process::ExitCode::SUCCESS
}

/// A file's text, and whether it was cut at [`MAX_BYTES`]. Not UTF-8 is not a document: it is refused
/// (the Quick Look action is offered for every file, and a binary is not one).
fn read_text(path: &Path) -> Result<(String, bool), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.by_ref().take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let truncated = bytes.len() as u64 > MAX_BYTES;
    if truncated {
        bytes.truncate(MAX_BYTES as usize);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok((text, truncated)),
        // A cut at the byte cap may end inside a character; only then is it repaired.
        Err(e) if truncated => Ok((String::from_utf8_lossy(e.as_bytes()).into_owned(), true)),
        Err(_) => Err("not a UTF-8 text file".into()),
    }
}

#[derive(Clone, Debug)]
enum Message {
    /// The file chooser's answer, if it gave one.
    Chosen(Option<PathBuf>),
    /// The window asked for a file chooser.
    Choose,
    /// A link in the document was clicked: its URI.
    Link(markdown::Uri),
    /// Something the person should read: a chooser that failed, a link not opened.
    Note(String),
    /// The previous document in this window.
    Back,
    /// The watched file changed on disk.
    Changed,
    /// Whether watching started; a failure is said in the window, not hidden.
    Watched(Result<(), String>),
    /// Show the text itself, or the formatted document.
    Source(bool),
    /// Space or Escape, in Quick Look.
    Close,
}

struct Viewer {
    core: cosmic::Core,
    path: PathBuf,
    cache: markdown::MarkdownCache,
    images: markdown_doc::Images,
    /// The text as it was parsed: Source shows exactly what was read.
    text: String,
    source: bool,
    peek: bool,
    title: String,
    note: Option<String>,
    history: Vec<PathBuf>,
}

impl Viewer {
    /// Read and parse `path`, and make it this window's document. A failure keeps the one shown, and
    /// says why (a link to a file that is gone does not close the document it was in).
    fn show(&mut self, path: PathBuf, remember: bool) -> Task<cosmic::Action<Message>> {
        let (text, truncated) = match read_text(&path) {
            Ok(read) => read,
            Err(e) => {
                self.note = Some(format!("{}: {e}", path.display()));
                return Task::none();
            }
        };
        self.cache.sync([(0, text.as_str())].into_iter());
        let dir = path.parent().unwrap_or(Path::new("."));
        self.images = markdown_doc::images(self.cache.items(0).unwrap_or(&[]), dir);
        self.text = text;
        self.note = truncated.then(|| format!("The first {} MiB of a larger file are shown.", MAX_BYTES / (1024 * 1024)));
        if remember && !self.path.as_os_str().is_empty() {
            let previous = std::mem::replace(&mut self.path, path.clone());
            self.history.push(previous);
        } else {
            self.path = path.clone();
        }
        self.source = false;
        self.title = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "TorqOS Markdown".into());
        let Some(id) = self.core.main_window_id() else { return Task::none() };
        self.set_window_title(self.title.clone(), id)
    }

    /// A link: a Markdown file here, an https page in the browser, anything else said and not opened.
    fn follow(&mut self, uri: &str) -> Task<cosmic::Action<Message>> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        match markdown_doc::target(dir, uri) {
            markdown_doc::Target::Markdown(path) => self.show(path, true),
            markdown_doc::Target::Https(url) => {
                if let Err(e) = torq::app::open_url(&url) {
                    self.note = Some(format!("The page was not opened: {e}"));
                }
                Task::none()
            }
            markdown_doc::Target::Other => {
                self.note = Some(format!("{uri} is not opened: only https pages and Markdown files are."));
                Task::none()
            }
        }
    }
}

impl cosmic::Application for Viewer {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.torqos.Markdown";

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(core: cosmic::Core, flags: Flags) -> (Self, Task<cosmic::Action<Message>>) {
        let mut viewer = Viewer {
            core,
            path: PathBuf::new(),
            cache: markdown::MarkdownCache::default(),
            images: markdown_doc::Images::new(),
            text: String::new(),
            source: false,
            peek: flags.peek,
            title: "TorqOS Markdown".into(),
            note: None,
            history: Vec::new(),
        };
        match flags.path {
            Some(path) => {
                let task = viewer.show(path, false);
                // The Quick Look action is offered for every selected file: a file that is not text is
                // said to be one, and no chooser is opened unasked over it.
                if viewer.path.as_os_str().is_empty() {
                    let Some(id) = viewer.core.main_window_id() else { return (viewer, Task::none()) };
                    let title = viewer.set_window_title(viewer.title.clone(), id);
                    return (viewer, title);
                }
                (viewer, task)
            }
            None => {
                let Some(id) = viewer.core.main_window_id() else { return (viewer, Task::none()) };
                let title = viewer.set_window_title(viewer.title.clone(), id);
                (viewer, Task::batch([title, cosmic::task::future(choose())]))
            }
        }
    }

    fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        match message {
            Message::Chosen(Some(path)) => self.show(path, true),
            Message::Chosen(None) => {
                self.note = Some("No file chosen.".into());
                Task::none()
            }
            Message::Choose => cosmic::task::future(choose()),
            Message::Link(uri) => self.follow(&uri),
            Message::Note(note) => {
                self.note = Some(note);
                Task::none()
            }
            Message::Back => {
                let Some(path) = self.history.pop() else { return Task::none() };
                self.show(path, false)
            }
            Message::Changed => {
                let path = self.path.clone();
                self.show(path, false)
            }
            Message::Watched(Ok(())) => Task::none(),
            Message::Watched(Err(e)) => {
                self.note = Some(format!("Changes are not watched: {e}"));
                Task::none()
            }
            Message::Source(source) => {
                self.source = source;
                Task::none()
            }
            Message::Close => Task::done(cosmic::Action::Cosmic(cosmic::app::Action::Close)),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = Vec::new();
        if !self.path.as_os_str().is_empty() {
            subscriptions.push(Subscription::run_with(self.path.clone(), watch));
        }
        if self.peek {
            subscriptions.push(event::listen_with(|event, _, _| match event {
                cosmic::iced::Event::Keyboard(KeyEvent::KeyPressed { key, .. }) => match key {
                    Key::Named(Named::Escape) => Some(Message::Close),
                    Key::Character(space) if space.as_str() == " " => Some(Message::Close),
                    _ => None,
                },
                _ => None,
            }));
        }
        Subscription::batch(subscriptions)
    }

    fn view(&self) -> Element<'_, Message> {
        if self.path.as_os_str().is_empty() {
            return self.chooser_view();
        }
        let items = self.cache.items(0).unwrap_or(&[]);
        let body: Element<'_, Message> = if self.source {
            widget::text::body(self.text.clone())
                .font(cosmic::iced::Font::MONOSPACE)
                .size(14)
                .into()
        } else {
            markdown::document(items, markdown::settings(16), |url| {
                self.images.get(url).map(|image| image.element())
            })
            .map(Message::Link)
        };
        let page = widget::container(body).max_width(MAX_WIDTH).padding([16.0, 24.0]);
        let body = widget::scrollable(
            widget::container(page).width(Length::Fill).center_x(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill);

        let mut header = widget::row::with_capacity(6)
            .align_y(cosmic::iced::Alignment::Center)
            .spacing(8.0)
            .padding([8.0, 12.0]);
        if !self.history.is_empty() {
            header = header.push(
                widget::button::icon(widget::icon::from_name("go-previous-symbolic"))
                    .tooltip("The previous document")
                    .on_press(Message::Back),
            );
        }
        header = header.push(widget::text::heading(self.title.clone()));
        header = header.push(widget::Space::new().width(Length::Fill));
        header = header.push(
            widget::button::standard(if self.source { "Formatted" } else { "Source" })
                .on_press(Message::Source(!self.source)),
        );
        header = header.push(
            widget::button::icon(widget::icon::from_name("document-open-symbolic"))
                .tooltip("Open another file")
                .on_press(Message::Choose),
        );
        if self.peek {
            header = header.push(
                widget::button::icon(widget::icon::from_name("window-close-symbolic"))
                    .tooltip("Close (Space or Escape)")
                    .on_press(Message::Close),
            );
        }

        let mut column = widget::column::with_capacity(3).push(header).push(body);
        if let Some(note) = &self.note {
            column = column.push(widget::container(widget::text::body(note.clone())).padding([6.0, 12.0]));
        }
        column.into()
    }
}

impl Viewer {
    fn chooser_view(&self) -> Element<'_, Message> {
        let card = widget::column::with_capacity(3)
            .spacing(12.0)
            .push(widget::text::heading("TorqOS Markdown"))
            .push(widget::text::body("Open a Markdown file to read it formatted, with live reload."))
            .push(widget::button::suggested("Open a file…").on_press(Message::Choose));
        let card = widget::container(card).max_width(420.0).padding(24);
        let mut column = widget::column::with_capacity(2).push(
            widget::container(card).center(Length::Fill).width(Length::Fill).height(Length::Fill),
        );
        if let Some(note) = &self.note {
            column = column.push(widget::container(widget::text::body(note.clone())).padding([6.0, 12.0]));
        }
        column.into()
    }
}

/// The portal's file chooser, for a launch with no file: the person picks one, or nothing.
async fn choose() -> cosmic::Action<Message> {
    let dialog = cosmic::dialog::file_chooser::open::Dialog::new()
        .title("Open a Markdown file")
        .filter(
            cosmic::dialog::file_chooser::FileFilter::new("Markdown")
                .mimetype("text/markdown")
                .glob("*.md")
                .glob("*.markdown"),
        );
    let chosen = match dialog.open_file().await {
        Ok(file) => file.url().to_file_path().ok(),
        Err(cosmic::dialog::file_chooser::Error::Cancelled) => None,
        Err(e) => return cosmic::Action::App(Message::Note(format!("the file chooser failed: {e}"))),
    };
    cosmic::Action::App(Message::Chosen(chosen))
}

/// Watch the document's folder (inotify, through `notify`) and say when the document itself changes.
/// A debounce is not needed: a save is a few events, and a parse of the file is what a frame draws.
fn watch(path: &PathBuf) -> BoxStream<'static, Message> {
    let watched = path.clone();
    let matching = watched.clone();
    let (tx, rx) = cosmic::iced::futures::channel::mpsc::unbounded();
    std::thread::spawn(move || {
        let (events, changed) = std::sync::mpsc::channel();
        let mut watcher = match notify::recommended_watcher(move |event: Result<notify::Event, notify::Error>| {
            if let Ok(event) = event
                && event.paths.iter().any(|p| p == &matching)
            {
                let _ = events.send(());
            }
        }) {
            Ok(watcher) => watcher,
            Err(e) => {
                let _ = tx.unbounded_send(Message::Watched(Err(e.to_string())));
                return;
            }
        };
        let dir = watched.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        if let Err(e) = watcher.watch(&dir, notify::RecursiveMode::NonRecursive) {
            let _ = tx.unbounded_send(Message::Watched(Err(e.to_string())));
            return;
        }
        let _ = tx.unbounded_send(Message::Watched(Ok(())));
        // The watcher lives as long as this thread, which lives as long as the window's subscription.
        for _ in changed {
            if tx.unbounded_send(Message::Changed).is_err() {
                break;
            }
        }
    });
    Box::pin(rx)
}
