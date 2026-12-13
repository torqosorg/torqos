//! Each agent's home and its limit (ADR-060). `torq-agent-homes.service` (root's, at each start of the machine
//! and after each change of `torq agent home limit`: modules/agent-home.nix) writes for each person who has an
//! agent what it made of that agent's home, in `/run/torq-agent-home/<person>.json`, everyone's to read: a btrfs
//! subvolume of its own with its limit, or why there is none. Two read it: the person's programs (`show system
//! agent`, the Agent page), and the agent's service, which says so in words when the home is full.
//!
//! What the home holds now is not in that file: the kernel says it, for everyone to read, where the file names
//! (`/sys/fs/btrfs/<the disk>/qgroups/0_<the subvolume>`: `referenced`, and `max_referenced`, the limit as it is).

use serde::Deserialize;

/// Where the unit writes, one file a person.
pub const DIR: &str = "/run/torq-agent-home";

/// The file that says how `person`'s agent's home is limited.
pub fn path(person: &str) -> String {
    format!("{DIR}/{person}.json")
}

/// What the unit wrote (modules/agent-home.sh): `state` is `limited`, `blocked` or `unlimited`; `limit` in bytes, as
/// the configuration says it; `why`, where there is no limit or not yet; `usage`, where the kernel says what the
/// home holds.
#[derive(Deserialize)]
struct Written {
    state: String,
    limit: u64,
    #[serde(default)]
    why: String,
    #[serde(default)]
    usage: String,
}

/// How an agent's home is limited.
#[derive(Debug, Clone, PartialEq)]
pub enum Home {
    /// A limit holds: what it is (bytes), and what the home holds now (none: the kernel's count was not read).
    Limited { limit: u64, used: Option<u64> },
    /// A limit is set, on btrfs, and is not in place (the home is not yet a subvolume of its own, it could not be
    /// made one, …): why. The agent does not run (fail closed: modules/agent-home.sh).
    Blocked { why: String },
    /// No limit, and why not.
    Unlimited { why: String },
    /// Nothing said: the unit has not run, or what it wrote is not as it writes it.
    Unknown,
}

/// The longest text of `why` taken (the unit's own words are shorter).
const MAX_WHY: usize = 400;

/// Whether `p` is a place where the kernel counts a subvolume's use: `/sys/fs/btrfs/<the disk>/qgroups/0_<n>`
/// and nothing else, so nothing written there leads a reader elsewhere.
fn usage_ok(p: &str) -> bool {
    let Some(rest) = p.strip_prefix("/sys/fs/btrfs/") else { return false };
    let Some((disk, group)) = rest.split_once("/qgroups/0_") else { return false };
    !disk.is_empty() && disk.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') && !group.is_empty() && group.bytes().all(|b| b.is_ascii_digit())
}

/// The home as the unit's `text` says, with what the kernel says it holds read by `read` (a file's text).
pub fn parse(text: &str, read: impl Fn(&str) -> Option<String>) -> Home {
    let Ok(w) = serde_json::from_str::<Written>(text) else { return Home::Unknown };
    let why: String = crate::clean::clean(&w.why).chars().take(MAX_WHY).collect();
    match w.state.as_str() {
        "limited" => {
            let number = |name: &str| usage_ok(&w.usage).then(|| read(&format!("{}/{name}", w.usage))).flatten().and_then(|t| t.trim().parse::<u64>().ok());
            // The limit as the kernel holds it, where it says one; else as the configuration says it.
            let limit = number("max_referenced").filter(|l| *l > 0).unwrap_or(w.limit);
            Home::Limited { limit, used: number("referenced") }
        }
        "blocked" => Home::Blocked { why },
        "unlimited" => Home::Unlimited { why },
        _ => Home::Unknown,
    }
}

/// How `person`'s agent's home is limited, read now.
pub fn of(person: &str) -> Home {
    match std::fs::read_to_string(path(person)) {
        Ok(text) => parse(&text, |p| std::fs::read_to_string(p).ok()),
        Err(_) => Home::Unknown,
    }
}

/// The most conversations an agent keeps (`torq.agent.sessions.max`, 1 to 1000), as the configuration wrote
/// it (`sessionsMax` in /etc/torq/agent-service.json); 50 when not said or out of bounds.
pub fn sessions_max(tools: &str) -> usize {
    serde_json::from_str::<serde_json::Value>(tools).ok().and_then(|v| v["sessionsMax"].as_u64()).filter(|n| (1..=1000).contains(n)).map_or(50, |n| n as usize)
}

/// How many days a conversation no one has touched is kept (`torq agent history days`, 1 to 365), as the
/// configuration wrote it in `tools` (/etc/torq/agent-service.json's text, modules/agent.nix): the agent's service
/// starts afresh past it, and the person's programs say it. Not said, not read, or out of bounds: 30, the
/// setting's default.
pub fn history_days(tools: &str) -> u32 {
    serde_json::from_str::<serde_json::Value>(tools).ok().and_then(|v| v["historyDays"].as_u64()).filter(|d| (1..=365).contains(d)).map_or(30, |d| d as u32)
}

/// How close to the limit counts as full: what is left is less than this (a little more than a conversation's
/// next lines).
const FULL_WITHIN: u64 = 1 << 20;

/// A size in words: `10 GB`, `1.2 GB`, `512 MB` (as `torq agent home limit` counts: a GB is 1024 MB).
pub fn size(bytes: u64) -> String {
    for (n, unit) in [(1u128 << 40, "TB"), (1 << 30, "GB"), (1 << 20, "MB"), (1 << 10, "KB")] {
        let b = bytes as u128;
        if b >= n {
            let tenths = (b * 10 + n / 2) / n;
            return if tenths >= 100 || tenths % 10 == 0 { format!("{} {unit}", (b + n / 2) / n) } else { format!("{}.{} {unit}", tenths / 10, tenths % 10) };
        }
    }
    format!("{bytes} bytes")
}

impl Home {
    /// Whether it is full, as the kernel last counted it.
    pub fn full(&self) -> bool {
        matches!(self, Home::Limited { limit, used: Some(used) } if used.saturating_add(FULL_WITHIN) >= *limit)
    }

    /// In a line, as a person reads it: what it holds of its limit, or why there is none.
    pub fn line(&self) -> String {
        match self {
            Home::Limited { limit, used: Some(used) } if self.full() => format!("Full: {} of {} (`torq agent home limit`)", size(*used), size(*limit)),
            Home::Limited { limit, used: Some(used) } => format!("{} of {} used (`torq agent home limit`)", size(*used), size(*limit)),
            Home::Limited { limit, used: None } => format!("Limit: {}; usage unread (`torq agent home limit`)", size(*limit)),
            Home::Blocked { why } => format!("Its limit is not in place, so your agent does not run: {why}"),
            Home::Unlimited { why } => format!("No limit: {why}"),
            Home::Unknown => "Not known: nothing on this machine has said (an administrator can read why: journalctl -u torq-agent-homes)".to_string(),
        }
    }

    /// Why the agent may not run now, if it may not (fail closed, ADR-060): its limit is set and not in place, or
    /// nothing has said yet whether it is. The agent's service asks its engine nothing then, and `torq agent run`
    /// runs nothing (modules/agent-run.sh reads the same file).
    pub fn not_ready(&self) -> Option<String> {
        match self {
            Home::Limited { .. } | Home::Unlimited { .. } => None,
            Home::Blocked { why } => Some(format!("Your agent does not run: {why}")),
            Home::Unknown => Some("Your agent does not run: TorqOS has not said whether its home has its limit (torq-agent-homes has not finished, or failed). If it stays so, an administrator can read why: journalctl -u torq-agent-homes".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USAGE: &str = "/sys/fs/btrfs/3cda268a-265b-4046-95ef-caf4b5cdfe21/qgroups/0_256";

    fn kernel(used: &'static str, max: &'static str) -> impl Fn(&str) -> Option<String> {
        move |p: &str| match p.rsplit('/').next() {
            Some("referenced") if p.starts_with(USAGE) => Some(format!("{used}\n")),
            Some("max_referenced") if p.starts_with(USAGE) => Some(format!("{max}\n")),
            _ => None,
        }
    }

    fn written(state: &str, usage: &str, why: &str) -> String {
        serde_json::json!({ "state": state, "limit": 10u64 << 30, "why": why, "usage": usage }).to_string()
    }

    /// Limited: what it holds and its limit, as the kernel says them now (its limit over the configuration's).
    #[test]
    fn limited_as_the_kernel_counts() {
        let h = parse(&written("limited", USAGE, ""), kernel("1288490188", "21474836480"));
        assert_eq!(h, Home::Limited { limit: 20 << 30, used: Some(1288490188) });
        assert_eq!(h.line(), "1.2 GB of 20 GB used (`torq agent home limit`)");
        assert!(!h.full());
        // The kernel's count not there: the configuration's limit, and said that the use was not read.
        let h = parse(&written("limited", USAGE, ""), |_| None);
        assert_eq!(h, Home::Limited { limit: 10 << 30, used: None });
        assert!(h.line().starts_with("Limit: 10 GB"));
    }

    /// Full: what is left is less than a mebibyte.
    #[test]
    fn full_within_a_mebibyte() {
        let h = parse(&written("limited", USAGE, ""), kernel("10736369664", "10737418240"));
        assert!(h.full(), "{h:?}");
        assert_eq!(h.line(), "Full: 10 GB of 10 GB (`torq agent home limit`)");
        assert!(!parse(&written("limited", USAGE, ""), kernel("10736369663", "10737418240")).full());
    }

    /// The place of the kernel's count is taken only when it is that and nothing else: nothing written there
    /// leads a reader to another file.
    #[test]
    fn only_the_kernels_count_is_read() {
        for bad in ["/etc/passwd", "/sys/fs/btrfs/../../etc/qgroups/0_1", "/sys/fs/btrfs/x/qgroups/0_256/../../..", "/sys/fs/btrfs//qgroups/0_256", "/sys/fs/btrfs/ab/qgroups/0_", "/sys/fs/btrfs/ab/qgroups/1_256"] {
            assert!(!usage_ok(bad), "{bad}");
            let read = |p: &str| -> Option<String> { panic!("read {p}") };
            assert_eq!(parse(&written("limited", bad, ""), read), Home::Limited { limit: 10 << 30, used: None });
        }
        assert!(usage_ok(USAGE));
    }

    /// Blocked, none, or nothing said: each in words; what the unit wrote cleaned and cut. Blocked and nothing said
    /// keep the agent from running (fail closed); a limit in place or none to be had do not.
    #[test]
    fn blocked_none_and_unknown_in_words() {
        let h = parse(&written("blocked", "", "your agent's home (/var/lib/torq-agent-alice): it becomes a subvolume of its own at the machine's next start"), |_| None);
        assert_eq!(h.line(), "Its limit is not in place, so your agent does not run: your agent's home (/var/lib/torq-agent-alice): it becomes a subvolume of its own at the machine's next start");
        assert!(h.not_ready().unwrap().starts_with("Your agent does not run: your agent's home"));
        assert!(Home::Unknown.not_ready().unwrap().contains("journalctl -u torq-agent-homes"));
        assert_eq!(Home::Limited { limit: 1, used: None }.not_ready(), None);
        assert_eq!(Home::Unlimited { why: "off".into() }.not_ready(), None);
        let h = parse(&written("unlimited", "", "the disk is ext4 \u{1b}[2J"), |_| None);
        assert!(matches!(&h, Home::Unlimited { why } if !why.contains('\u{1b}')), "{h:?}");
        assert!(h.line().starts_with("No limit: the disk is ext4"));
        let long = "w".repeat(5000);
        assert!(matches!(parse(&written("unlimited", "", &long), |_| None), Home::Unlimited { why } if why.len() == MAX_WHY));
        for text in ["", "{}", "not json", r#"{"state":"limited"}"#, &written("other", "", "")] {
            assert_eq!(parse(text, |_| None), Home::Unknown, "{text}");
        }
        assert!(Home::Unknown.line().contains("journalctl -u torq-agent-homes"));
    }

    #[test]
    fn sizes_in_words() {
        assert_eq!(size(10 << 30), "10 GB");
        assert_eq!(size(1288490188), "1.2 GB");
        assert_eq!(size(512 << 20), "512 MB");
        assert_eq!(size(100 << 20), "100 MB");
        assert_eq!(size(16384), "16 KB");
        assert_eq!(size(1 << 40), "1 TB");
        assert_eq!(size(900), "900 bytes");
        assert_eq!(size(u64::MAX), "16777216 TB");
    }

    /// How long a conversation is kept, as the configuration wrote it; 30 where it says nothing, or nothing it may.
    /// The most conversations kept, as the configuration wrote it; 50 where it says nothing, or nothing it may.
    #[test]
    fn sessions_max_as_written() {
        assert_eq!(sessions_max(r#"{"sessionsMax":1}"#), 1);
        assert_eq!(sessions_max(r#"{"sessionsMax":1000}"#), 1000);
        for other in ["", "{}", r#"{"sessionsMax":0}"#, r#"{"sessionsMax":1001}"#, r#"{"sessionsMax":"50"}"#, r#"{"sessionsMax":-1}"#] {
            assert_eq!(sessions_max(other), 50, "{other}");
        }
    }

    #[test]
    fn history_days_as_written() {
        assert_eq!(history_days(r#"{"tools":[],"historyDays":7}"#), 7);
        assert_eq!(history_days(r#"{"historyDays":365}"#), 365);
        for other in ["", "{}", r#"{"historyDays":0}"#, r#"{"historyDays":366}"#, r#"{"historyDays":"7"}"#, r#"{"historyDays":-1}"#] {
            assert_eq!(history_days(other), 30, "{other}");
        }
    }
}
