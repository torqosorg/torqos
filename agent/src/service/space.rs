//! Whether the agent's home has room for what the engine writes (ADR-060). The home has a limit (`torq agent home
//! limit`, btrfs's quota on the home's own subvolume: modules/agent-home.nix); past it every write there fails,
//! and the engine, which writes down each question and answer, cannot go on. It says so in its own way, or not at
//! all. So the service looks first, before it hands the engine a question, and again when an answer fails: it
//! writes a little into a file of no name in the home, which is gone as soon as it is closed, and the kernel
//! says whether there was room. Then the person is told, in words, what is full and what they can do.

use std::path::Path;
use torq_wire::home::{size, Home};

/// How much is written to see whether there is room: a little more than an answer's next lines.
const PROBE: usize = 64 * 1024;

/// Whether the home has room.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Room {
    /// There is room (or the kernel said nothing either way).
    Enough,
    /// The home's limit is reached (EDQUOT).
    HomeFull,
    /// The disk itself is full (ENOSPC).
    DiskFull,
}

/// Whether `home` has room for `PROBE` bytes more, as the kernel says: written into a file with no name
/// (O_TMPFILE), which nothing else sees and which goes when it is closed. Where such a file cannot be made, or
/// anything else goes wrong, there is taken to be room: the engine's own failure is then all there is to say.
pub fn room(home: &Path) -> Room {
    use rustix::fs::{Mode, OFlags};
    // A full home refuses the file itself (btrfs reserves room for its inode first: EDQUOT at the open, seen in a
    // VM on Linux 6.18), so the open's failure is judged as the write's.
    let fd = match rustix::fs::openat(rustix::fs::CWD, home, OFlags::WRONLY | OFlags::TMPFILE | OFlags::CLOEXEC, Mode::from_raw_mode(0o600)) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::DQUOT) => return Room::HomeFull,
        Err(rustix::io::Errno::NOSPC) => return Room::DiskFull,
        Err(_) => return Room::Enough,
    };
    let zeros = [0u8; 4096];
    let mut left = PROBE;
    while left > 0 {
        match rustix::io::write(&fd, &zeros[..left.min(zeros.len())]) {
            Ok(0) => return Room::Enough,
            Ok(n) => left -= n,
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::DQUOT) => return Room::HomeFull,
            Err(rustix::io::Errno::NOSPC) => return Room::DiskFull,
            Err(_) => return Room::Enough,
        }
    }
    Room::Enough
}

/// What the person reads when there is no room: what is full, what it did to the question, and what they can do.
/// `engine`: what the engine is called; `home`: its limit as the machine says it (torq-wire's home.rs); `days`:
/// how long an untouched conversation is kept (`torq agent history days`); `asked`: whether the question was
/// already with the engine (its answer then ended badly), or not (nothing was asked).
pub fn words(room: Room, engine: &str, home: &Home, days: u32, asked: bool) -> Option<String> {
    let so = if asked { format!("so {engine} could not write down what it did, and its answer may be cut short") } else { format!("so {engine} cannot write down what it does, and nothing was asked") };
    match room {
        Room::Enough => None,
        Room::HomeFull => {
            let limit = match home {
                Home::Limited { limit, .. } => format!("all its limit allows, {}", size(*limit)),
                _ => "all its limit allows".to_string(),
            };
            Some(format!(
                "Your agent's home is full: it holds {limit} (`torq agent home limit`), {so}. \
                 To make room: Forget your conversation with it (Forget, in the agent's window; or `torq ask --forget`); conversations untouched for {days} days are deleted by themselves (`torq agent history days`). \
                 Or have an administrator give it more (`set torq agent home limit 20G`, then commit), or look at what it keeps there: `torq agent run -- du -sh .[!.]* *` (an administrator's command). Then ask again."
            ))
        }
        Room::DiskFull => Some(format!("This machine's disk is full, {so}. An administrator makes room on it (`show system storage` shows how full it is). Then ask again.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home with room says so, and leaves nothing behind (the file had no name).
    #[test]
    fn room_is_seen_and_nothing_left() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(room(d.path()), Room::Enough);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0, "nothing left in the home");
        // A home that is not there: the engine's own failure is all there is to say.
        assert_eq!(room(&d.path().join("gone")), Room::Enough);
    }

    /// Full is said with the limit, what to do, and how long a conversation is kept; the disk full, as the disk's.
    #[test]
    fn full_in_words() {
        assert_eq!(words(Room::Enough, "TorqOS Agent", &Home::Unknown, 30, false), None);
        let w = words(Room::HomeFull, "TorqOS Agent", &Home::Limited { limit: 10 << 30, used: Some(10 << 30) }, 30, false).unwrap();
        assert!(w.starts_with("Your agent's home is full: it holds all its limit allows, 10 GB (`torq agent home limit`), so TorqOS Agent cannot write down what it does, and nothing was asked."), "{w}");
        assert!(w.contains("torq ask --forget") && w.contains("untouched for 30 days") && w.contains("set torq agent home limit 20G"), "{w}");
        let w = words(Room::HomeFull, "your agent", &Home::Unknown, 7, false).unwrap();
        assert!(w.contains("it holds all its limit allows (`torq agent home limit`), so your agent") && w.contains("untouched for 7 days"), "{w}");
        let w = words(Room::DiskFull, "your agent", &Home::Unknown, 30, false).unwrap();
        assert!(w.starts_with("This machine's disk is full, so your agent cannot write down what it does, and nothing was asked."), "{w}");
        // After the question was asked: what it did to the answer, not that nothing was asked.
        let w = words(Room::HomeFull, "TorqOS Agent", &Home::Unknown, 30, true).unwrap();
        assert!(w.contains("so TorqOS Agent could not write down what it did, and its answer may be cut short.") && !w.contains("nothing was asked"), "{w}");
    }
}
