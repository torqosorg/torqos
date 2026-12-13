//! `torq-crash-watch`: a crash of the person's, offered to their agent only when they say so (ADR-051 4,
//! step 4). A user service of the person's own (`torq-crash-watch.service`, with their graphical session):
//! it follows the journal for systemd-coredump's entries, as the person, and keeps their own crashes only.
//! Each gives a notification, **Ask the agent about this crash**; nothing of the crash is read, and nothing
//! goes anywhere, until it is clicked. Then `coredumpctl info` (as the person) is read and attached, and the
//! agent's window opens with it: the person reads it and asks. No privilege; no secret; the logic is
//! torqcli's library (`torq::agent::crash`).

// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

use std::io::BufRead;
use std::os::unix::fs::MetadataExt;
use torq::agent::client::Client;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use torq::agent::crash::{self, Crash, Offers};
use torq::agent::handoff;

/// The notification's action that asks the agent.
const ASK: &str = crash::ASK_ACTION;

fn main() {
    // Whose crashes: this process's own uid (its /proc entry's owner).
    let uid = match std::fs::metadata("/proc/self") {
        Ok(m) => m.uid(),
        Err(e) => {
            eprintln!("torq-crash-watch: who am I: {e}");
            std::process::exit(1);
        }
    };
    let offers = Arc::new(Mutex::new(Offers::default()));
    loop {
        match crash::watch_command().stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn() {
            Ok(mut journal) => {
                if let Some(out) = journal.stdout.take() {
                    for line in std::io::BufReader::new(out).lines() {
                        let Ok(line) = line else { break };
                        if let Some(c) = crash::crash_of(&line, uid) {
                            offer(c, uid, &offers);
                        }
                    }
                }
                let _ = journal.wait();
            }
            Err(e) => eprintln!("torq-crash-watch: following the journal: {e}"),
        }
        // The journal's follower ended (journald restarted): again, a moment later.
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
}

/// The notification, on a thread of its own that waits for it to be clicked, closed or expire. Only to a
/// person who has an agent here (to anyone else it would offer nothing), and bounded (`Offers`).
fn offer(c: Crash, uid: u32, offers: &Arc<Mutex<Offers>>) {
    if Client::mine().is_err() {
        return;
    }
    let admitted = offers.lock().map(|mut o| o.admit(&c, Instant::now())).unwrap_or(false);
    if !admitted {
        eprintln!("torq-crash-watch: not offered again yet: {} ({}, pid {})", c.program, c.signal, c.pid);
        return;
    }
    eprintln!("torq-crash-watch: offered: {} ({}, pid {})", c.program, c.signal, c.pid);
    let offers = offers.clone();
    std::thread::spawn(move || {
        if let Err(e) = notify(&c, uid) {
            eprintln!("torq-crash-watch: the notification: {e}");
        }
        if let Ok(mut o) = offers.lock() {
            o.closed();
        }
    });
}

fn notify(c: &Crash, uid: u32) -> zbus::Result<()> {
    let (summary, body) = c.notification();
    let connection = zbus::blocking::Connection::session()?;
    let bus = zbus::blocking::Proxy::new(&connection, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications")?;
    // Only the notification daemon's own signals: the proxy listens to the name's owner.
    let signals = bus.receive_all_signals()?;
    // Normal urgency, said and not left to the daemon's default: COSMIC's daemon cuts a normal popup to a few
    // seconds on screen and keeps the notification in its list for `expires`; an urgent one it would leave up.
    let hints = std::collections::HashMap::<&str, zbus::zvariant::Value>::from([("urgency", zbus::zvariant::Value::U8(1))]);
    let expires = i32::try_from(crash::EXPIRES.as_millis()).unwrap_or(i32::MAX);
    let id: u32 = bus.call("Notify", &("TorqOS", 0u32, "torqos", summary.as_str(), body.as_str(), vec![ASK, "Ask the agent about this crash"], hints, expires))?;
    let deadline = crash::give_up_at(Instant::now());
    // The signals read on a thread of their own and waited for here with a timeout (step 5's second review): a
    // daemon that never says it closed the offer leaves nothing waiting past its deadline.
    let (tx, rx) = std::sync::mpsc::channel::<(String, u32, Option<String>)>();
    std::thread::spawn(move || {
        for signal in signals {
            let member = signal.header().member().map(|m| m.to_string()).unwrap_or_default();
            let heard = match member.as_str() {
                "ActionInvoked" => signal.body().deserialize::<(u32, String)>().ok().map(|(of, a)| (of, Some(a))),
                "ActivationToken" => signal.body().deserialize::<(u32, String)>().ok().map(|(of, t)| (of, Some(t))),
                "NotificationClosed" => signal.body().deserialize::<(u32, u32)>().ok().map(|(of, _)| (of, None)),
                _ => None,
            };
            if let Some((of, action)) = heard {
                if tx.send((member, of, action)).is_err() {
                    break;
                }
            }
        }
    });
    // The compositor's token for the click, which the daemon sends just before its action (finding 11).
    let mut token: Option<String> = None;
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((member, of, action)) => match crash::heard(&member, id, of, action.as_deref()) {
                // Its own action on its own notification: nothing else asks.
                crash::Heard::Ask => {
                    // The person said so: only now is the crash read, and attached.
                    eprintln!("torq-crash-watch: asked about pid {}", c.pid);
                    if let Err(e) = handoff::open_window(&c.handoff(c.info(uid).as_deref()), token.as_deref()) {
                        // The person clicked and nothing opened: said to them, not only to the journal.
                        eprintln!("torq-crash-watch: opening the agent's window: {e:#}");
                        let none = std::collections::HashMap::<&str, zbus::zvariant::Value>::new();
                        let told: zbus::Result<u32> = bus.call("Notify", &("TorqOS", 0u32, "torqos", "Agent window did not open", crash::markup(&torq::app::said(&e)).as_str(), Vec::<&str>::new(), none, -1i32));
                        if let Err(e) = told {
                            eprintln!("torq-crash-watch: saying so: {e}");
                        }
                    }
                    return Ok(());
                }
                crash::Heard::Token => token = action,
                crash::Heard::Closed => return Ok(()),
                crash::Heard::Nothing => {}
            },
            Err(_) => {
                // Past its deadline: taken down, which also wakes the reader with the daemon's close. The reader
                // otherwise ends at the daemon's next signal of either kind, about any notification (its send
                // then fails): it keeps nothing of the offer's.
                let closed: zbus::Result<()> = bus.call("CloseNotification", &(id,));
                if let Err(e) = closed {
                    eprintln!("torq-crash-watch: taking down an expired offer: {e}");
                }
                return Ok(());
            }
        }
    }
}
