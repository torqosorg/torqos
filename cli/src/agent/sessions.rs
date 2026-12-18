//! `show system agent sessions` (ADR-067): the conversations a person's agent keeps, newest first, with which one
//! is current, what each is called, how many questions it has had and when it was last spoken in — and the cap the
//! setting gives them (`torq.agent.sessions.max`), so a person knows why older ones went.

use super::client;
use torq_wire::agent::Session;

/// How long ago a conversation was last spoken in, as a person reads it: minutes and hours today, days for a week,
/// then the date (`2026-11-17`).
pub fn ago(updated_unix: u64, now: u64) -> String {
    let d = now.saturating_sub(updated_unix);
    match d {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", d / 60),
        3_600..=86_399 => format!("{}h ago", d / 3_600),
        86_400..=604_799 => format!("{}d ago", d / 86_400),
        _ => crate::pkg::ymd(updated_unix),
    }
}

/// A conversation's title as a person reads it, cleaned; one not yet named is "A new conversation".
fn title(s: &Session) -> String {
    if s.title.is_empty() {
        "A new conversation".into()
    } else {
        crate::history::clean(&s.title)
    }
}

/// One line: the id (whole: the first eight characters are not unique within one second), the title, whether it
/// is being answered, its questions and when it was last spoken in. `*` marks the current one.
fn line(s: &Session, current: bool, now: u64) -> String {
    format!(
        "  {} {}  {}{}  {} question{} · {}",
        if current { "*" } else { " " },
        s.id,
        title(s),
        if s.running { " (working)" } else { "" },
        s.questions,
        if s.questions == 1 { "" } else { "s" },
        ago(s.updated_unix, now)
    )
}

/// The conversations as `show system agent sessions` prints them.
pub fn shown(list: &client::Sessions, cap: usize) -> String {
    shown_at(list, cap, crate::app::now().max(0) as u64)
}

/// The same, at `now` (a test's).
pub fn shown_at(list: &client::Sessions, cap: usize, now: u64) -> String {
    let mut out = format!(
        "Your agent keeps at most {cap} conversations (the setting `torq.agent.sessions.max`); past that, the oldest no one is in goes first.\n"
    );
    if list.removed > 0 {
        out.push_str(&format!("Older conversations removed ({} kept).\n", list.sessions.len()));
    }
    if list.sessions.is_empty() {
        out.push_str("No conversations yet. Ask something to begin.\n");
        return out;
    }
    for s in &list.sessions {
        out.push_str(&line(s, s.id == list.current, now));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use torq_wire::agent::TitleFrom;

    fn session(id: &str, title: &str, questions: usize, updated_unix: u64) -> Session {
        Session {
            id: id.into(),
            title: title.into(),
            title_from: TitleFrom::Model,
            updated_unix,
            questions,
            running: false,
        }
    }

    #[test]
    fn the_conversations_as_a_person_reads_them() {
        let list = client::Sessions {
            current: "torq-1765500000-2".into(),
            sessions: vec![
                Session { running: true, ..session("torq-1765500000-2", "Wi-Fi drops", 2, 1_765_500_120) },
                session("torq-1765400000-1", "", 0, 1_765_400_000),
            ],
            removed: 1,
        };
        let now = 1_765_500_200;
        let out = shown_at(&list, 50, now);
        assert!(out.starts_with("Your agent keeps at most 50 conversations (the setting `torq.agent.sessions.max`)"), "{out}");
        assert!(out.contains("Older conversations removed (2 kept)."), "{out}");
        assert!(out.contains("* torq-1765500000-2  Wi-Fi drops (working)  2 questions · 1m ago"), "{out}");
        assert!(out.contains("  torq-1765400000-1  A new conversation  0 questions · 1d ago"), "{out}");
        assert_eq!(out.lines().filter(|l| l.starts_with("  ")).count(), 2);

        // Past a week, the date; the current one is still the marked one.
        let old = client::Sessions { current: "x-1".into(), sessions: vec![session("x-1", "old", 1, 1_600_000_000)], removed: 0 };
        let out = shown_at(&old, 1, 1_765_500_200);
        assert!(out.contains("* x-1") && out.contains("old  1 question · 2020-09-13"), "{out}");
        assert!(!out.contains("|"), "nothing to filter here");
    }

    #[test]
    fn how_long_ago() {
        let now = 1_765_500_000;
        assert_eq!(ago(now, now), "just now");
        assert_eq!(ago(now - 59, now), "just now");
        assert_eq!(ago(now - 60, now), "1m ago");
        assert_eq!(ago(now - 3_599, now), "59m ago");
        assert_eq!(ago(now - 3_600, now), "1h ago");
        assert_eq!(ago(now - 86_399, now), "23h ago");
        assert_eq!(ago(now - 86_400, now), "1d ago");
        assert_eq!(ago(now - 604_799, now), "6d ago");
        assert_eq!(ago(now - 604_800, now), crate::pkg::ymd(now - 604_800));
    }
}
