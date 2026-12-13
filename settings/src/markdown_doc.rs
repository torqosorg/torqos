//! What a Markdown file links to and shows (ADR-066): the pure part of `torq-markdown`, unit-tested
//! without a window. A link is classified against the document it is in — a Markdown file opens in the
//! viewer, an https page in the person's browser, anything else is shown and not opened. An image is
//! shown only from the document's own folder, never fetched: a remote URL, a path above the folder, a
//! symlink that leaves it, and a missing file are all no handle (and draw their alternative text).

use crate::markdown::{Item, Uri};
use cosmic::iced::widget::{image, svg};
use cosmic::iced::Length;
use cosmic::widget::markdown::Bullet;
use cosmic::Element;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One image the document shows from its own folder: a PNG or JPEG iced decodes, or an SVG. A
/// remote image is never one of these, and nothing is fetched.
#[derive(Clone, Debug)]
pub enum Image {
    Raster(image::Handle),
    Svg(svg::Handle),
}

impl Image {
    /// Draw it, filling the readable column; the handle is owned, so the widget borrows nothing.
    pub fn element(&self) -> Element<'static, Uri> {
        match self {
            Image::Raster(handle) => image(handle.clone()).width(Length::Fill).into(),
            Image::Svg(handle) => svg(handle.clone()).width(Length::Fill).into(),
        }
    }
}

/// A document's images, by the URL the Markdown wrote (which may repeat).
pub type Images = HashMap<String, Image>;

/// Where a link goes, once classified against the document it is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A Markdown file, relative to the document: opened in the viewer.
    Markdown(PathBuf),
    /// An https page: opened by `torq::app::open_url` (the only page it opens).
    Https(String),
    /// Anything else (http, mailto, a file anchor, an absolute path, a non-Markdown file): not opened.
    Other,
}

const MARKDOWN_EXTENSIONS: [&str; 4] = ["md", "markdown", "mdown", "mkd"];
const RASTER_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

/// Where `uri`, written in the document in `dir`, goes.
pub fn target(dir: &Path, uri: &str) -> Target {
    if uri.starts_with("https://") {
        return Target::Https(uri.to_string());
    }
    if scheme(uri).is_some() {
        return Target::Other;
    }
    let path = path_part(uri);
    if path.is_empty() {
        return Target::Other;
    }
    let path = Path::new(path);
    if path.is_absolute() {
        return Target::Other;
    }
    match extension(path) {
        Some(ext) if MARKDOWN_EXTENSIONS.contains(&ext.as_str()) => Target::Markdown(dir.join(path)),
        _ => Target::Other,
    }
}

/// The file an image URL names, if it is a real file inside the document's folder `dir`: a path
/// below it, whose symlinks also stay below it. Anything else (remote, above `dir`, missing, not an
/// image iced decodes) is `None`.
pub fn local_image(dir: &Path, uri: &str) -> Option<PathBuf> {
    if scheme(uri).is_some() {
        return None;
    }
    let path = Path::new(path_part(uri));
    if path.as_os_str().is_empty() || path.is_absolute() {
        return None;
    }
    match extension(path) {
        Some(ext) if RASTER_EXTENSIONS.contains(&ext.as_str()) || ext == "svg" => {}
        _ => return None,
    }
    let root = dir.canonicalize().ok()?;
    let real = dir.join(path).canonicalize().ok()?;
    (real.starts_with(&root) && real.is_file()).then_some(real)
}

/// A document's local images, by URL: loaded once at open, then drawn by `markdown::document`.
pub fn images(items: &[Item], dir: &Path) -> Images {
    let mut images = HashMap::new();
    walk(items, &mut |item| {
        if let Item::Image { url, .. } = item
            && let Some(path) = local_image(dir, url)
        {
            match extension(Path::new(url)) {
                Some(ext) if ext == "svg" => {
                    images.insert(url.clone(), Image::Svg(svg::Handle::from_path(&path)));
                }
                Some(ext) if RASTER_EXTENSIONS.contains(&ext.as_str()) => {
                    images.insert(url.clone(), Image::Raster(image::Handle::from_path(&path)));
                }
                _ => {}
            }
        }
    });
    images
}

/// What `torq-markdown --check` prints: a document counted, and how many of its images are shown.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub blocks: usize,
    pub headings: usize,
    pub code_blocks: usize,
    pub lists: usize,
    pub tables: usize,
    pub quotes: usize,
    pub rules: usize,
    pub images_local: usize,
    pub images_remote: usize,
    pub images_unshown: usize,
}

/// A document's counts, with its images classified as `images` would load them.
pub fn stats(items: &[Item], dir: &Path) -> Stats {
    let mut stats = Stats::default();
    walk(items, &mut |item| {
        stats.blocks += 1;
        match item {
            Item::Heading(..) => stats.headings += 1,
            Item::CodeBlock { .. } => stats.code_blocks += 1,
            Item::List { .. } => stats.lists += 1,
            Item::Table { .. } => stats.tables += 1,
            Item::Quote(..) => stats.quotes += 1,
            Item::Rule => stats.rules += 1,
            Item::Image { url, .. } => {
                if local_image(dir, url).is_some() {
                    stats.images_local += 1;
                } else if scheme(url).is_some() {
                    stats.images_remote += 1;
                } else {
                    stats.images_unshown += 1;
                }
            }
            Item::Paragraph(..) => {}
        }
    });
    stats
}

/// Every item a document holds, nested ones included (a list's, a quote's, a table's).
fn walk<'a>(items: &'a [Item], f: &mut dyn FnMut(&'a Item)) {
    for item in items {
        f(item);
        match item {
            Item::Quote(items) => walk(items, f),
            Item::List { bullets, .. } => {
                for bullet in bullets {
                    match bullet {
                        Bullet::Point { items } | Bullet::Task { items, .. } => walk(items, f),
                    }
                }
            }
            Item::Table { columns, rows } => {
                for column in columns {
                    walk(&column.header, f);
                }
                for row in rows {
                    for cell in &row.cells {
                        walk(cell, f);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The URI's path, without its fragment or query.
fn path_part(uri: &str) -> &str {
    uri.split(['#', '?']).next().unwrap_or("")
}

/// A URI's scheme, if it has one (`https`, `mailto`, `file`); a relative path has none.
fn scheme(uri: &str) -> Option<&str> {
    let (scheme, _) = uri.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some(scheme)
}

fn extension(path: &Path) -> Option<String> {
    path.extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("torq-markdown-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A Markdown link opens in the viewer, an https page in the browser, and nothing else is opened.
    #[test]
    fn a_link_is_markdown_https_or_not_opened() {
        let dir = Path::new("/docs");
        assert_eq!(target(dir, "notes.md"), Target::Markdown(PathBuf::from("/docs/notes.md")));
        assert_eq!(target(dir, "sub/design.MARKDOWN"), Target::Markdown(PathBuf::from("/docs/sub/design.MARKDOWN")));
        assert_eq!(target(dir, "notes.md#installation"), Target::Markdown(PathBuf::from("/docs/notes.md")));
        assert_eq!(target(dir, "https://example.com/a?b=1"), Target::Https("https://example.com/a?b=1".into()));
        assert_eq!(target(dir, "http://example.com/a"), Target::Other, "only https is opened");
        assert_eq!(target(dir, "mailto:alice@example.com"), Target::Other);
        assert_eq!(target(dir, "#heading"), Target::Other);
        assert_eq!(target(dir, "/etc/notes.md"), Target::Other, "relative only");
        assert_eq!(target(dir, "picture.png"), Target::Other);
        assert_eq!(target(dir, "notes.txt"), Target::Other);
        assert_eq!(target(dir, "javascript:alert(1)"), Target::Other);
    }

    /// An image is shown from the document's folder tree only: never a remote one, never one that
    /// leaves the folder (by `..` or a symlink), never one that is not there.
    #[test]
    fn an_image_is_shown_only_from_the_documents_folder() {
        let dir = temp_dir("images");
        let folder = dir.join("doc");
        std::fs::create_dir_all(folder.join("pictures")).unwrap();
        std::fs::write(folder.join("picture.png"), b"png").unwrap();
        std::fs::write(folder.join("pictures/vector.svg"), b"<svg/>").unwrap();
        std::fs::write(dir.join("above.png"), b"png").unwrap();
        std::os::unix::fs::symlink(dir.join("above.png"), folder.join("link.png")).unwrap();

        assert_eq!(local_image(&folder, "picture.png"), Some(folder.join("picture.png").canonicalize().unwrap()));
        assert_eq!(local_image(&folder, "pictures/vector.svg"), Some(folder.join("pictures/vector.svg").canonicalize().unwrap()));
        assert_eq!(local_image(&folder, "https://example.com/p.png"), None, "never fetched");
        assert_eq!(local_image(&folder, "../above.png"), None, "above the folder");
        assert_eq!(local_image(&folder, "link.png"), None, "a symlink that leaves it");
        assert_eq!(local_image(&folder, "/etc/picture.png"), None, "absolute");
        assert_eq!(local_image(&folder, "gone.png"), None);
        assert_eq!(local_image(&folder, "notes.md"), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The counts `--check` prints, with local and remote images told apart.
    #[test]
    fn the_stats_count_what_a_document_holds() {
        let dir = temp_dir("stats");
        std::fs::write(dir.join("picture.png"), b"png").unwrap();
        let text = "# Title\n\nA paragraph.\n\n![here](picture.png) ![away](https://example.com/p.png) ![gone](gone.png)\n\n```\ncode\n```\n";
        let items: Vec<Item> = cosmic::widget::markdown::parse(text).collect();
        let stats = stats(&items, &dir);
        assert_eq!(stats.headings, 1);
        assert_eq!(stats.code_blocks, 1);
        assert_eq!(stats.images_local, 1);
        assert_eq!(stats.images_remote, 1);
        assert_eq!(stats.images_unshown, 1);
        assert_eq!(stats.blocks, 6, "a heading, a paragraph, three images, a code block");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
