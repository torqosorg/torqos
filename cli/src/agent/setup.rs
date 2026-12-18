//! What the internal agent is for this person and on this machine (ADR-051 2 and 4, ADR-064), as the Agent
//! page, the applet, the window and `show system agent` say it: their agent account, whether its service is
//! here, and which provider/model answers — from `/etc/torq/agent-service.json` (`modules/agent.nix`).

/// What answers when a person asks their internal TorqOS agent (`torq agent provider` and `torq agent model`).
#[derive(Debug, Clone, PartialEq)]
pub struct Engine {
    /// Provider word: `"anthropic"`, `"openai"`, `"openrouter"`, `"custom"`, or `"local"`.
    pub provider: String,
    /// Model name (e.g. `"claude-sonnet-5-5"`, `"gpt-4o"`, `"qwen3-4b-instruct-2507-q4km"`).
    pub model: String,
    /// Human-readable destination ("Anthropic", "OpenAI", "OpenRouter", "custom endpoint", or "this machine (local)").
    pub maker: String,
}

/// What the system's configuration wrote for the internal agent (`modules/agent.nix`).
const SERVICE_JSON: &str = "/etc/torq/agent-service.json";

/// Provider word -> human-readable destination.
fn maker_of(provider: &str, endpoint: Option<&str>) -> Option<String> {
    match provider {
        "anthropic" => Some("Anthropic".into()),
        "openai" => Some("OpenAI".into()),
        "openrouter" => Some("OpenRouter".into()),
        "local" => Some("this machine (local model)".into()),
        "custom" => Some(endpoint.map(|u| format!("custom endpoint ({u})")).unwrap_or_else(|| "custom endpoint".into())),
        _ => None,
    }
}

/// Parse `/etc/torq/agent-service.json` into the active `Engine` (provider + model), if configured.
pub fn engine_of(json: &str) -> Option<Engine> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let provider = v["provider"].as_str()?;
    let model = v["model"].as_str().filter(|m| !m.trim().is_empty())?;
    let maker = maker_of(provider, v["endpoint"].as_str())?;
    Some(Engine { provider: provider.to_string(), model: model.to_string(), maker })
}

/// What answers this machine's agents; `None` if no provider/model is configured.
pub fn engine() -> Option<Engine> {
    engine_of(&std::fs::read_to_string(SERVICE_JSON).unwrap_or_default())
}

impl Engine {
    /// One-line summary: `"claude-sonnet-5-5 · via Anthropic"` or `"qwen3-4b · on this machine (local model)"`.
    pub fn line(&self) -> String {
        if self.provider == "local" {
            format!("{} · runs on {}", self.model, self.maker)
        } else {
            format!("{} via {}", self.model, self.maker)
        }
    }

    /// Whether this provider requires an API key stored in TorqOS Secrets.
    pub fn needs_key(&self) -> bool {
        self.provider != "local"
    }
}

/// The person and their agent, for the Agent page and `show system agent`.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub me: String,
    /// Their agent account, if they have one.
    pub agent: Option<String>,
    /// Whether their agent's service is on this machine (its socket is there).
    pub service: bool,
    /// What answers, where a provider/model is configured.
    pub engine: Option<Engine>,
    /// The person's standing instructions for their agent, as they stood when this was read.
    pub instructions: super::instructions::Instructions,
    /// How the agent's home is limited (ADR-060), and what it holds, as the machine says now.
    pub home: torq_wire::home::Home,
    /// How many days a conversation no one has touched is kept (`torq agent history days`).
    pub history_days: u32,
}

/// The most conversations an agent keeps (`torq.agent.sessions.max`), as the configuration wrote it.
pub fn sessions_max() -> usize {
    torq_wire::home::sessions_max(&std::fs::read_to_string(SERVICE_JSON).unwrap_or_default())
}

/// How long the agent keeps a conversation, in a line.
pub fn history_line(days: u32) -> String {
    format!("A conversation untouched for {days} days is deleted (the setting `torq agent history days`)")
}

/// `show system agent`: the person's agent in a few lines.
pub fn shown(s: &Setup) -> String {
    let Some(agent) = &s.agent else {
        return "You have no agent: the setting `torq agent people` names who has one (an administrator's change).\n".to_string();
    };
    let engine = match &s.engine {
        Some(e) => e.line(),
        None => "No model yet: no provider is chosen (the settings `torq agent provider` and `torq agent model`; an administrator's change)".to_string(),
    };
    format!(
        "Account:      {agent} (unprivileged; it proposes, you apply)\n\
         Model:        {engine}\n\
         Home:         /var/lib/{agent}\n  \
         Space:        {}\n  \
         History:      {}\n\
         Activity:     show system agent activity\n\
         Coding tools:  Claude Code and opencode run in a TorqOS project, not as your agent (`users <you> agent project`).\n",
        s.home.line(),
        history_line(s.history_days)
    )
}

/// The caller's own setup.
pub fn setup() -> anyhow::Result<Setup> {
    let me = crate::me()?;
    let passwd = std::fs::read_to_string("/etc/passwd")?;
    let account = super::agent_of(&me);
    let agent = passwd.lines().any(|l| l.split(':').next() == Some(account.as_str())).then_some(account);
    let service = std::path::Path::new(&torq_wire::agent::socket(&me)).exists();
    let written = std::fs::read_to_string(SERVICE_JSON).unwrap_or_default();
    let home = if agent.is_some() { torq_wire::home::of(&me) } else { torq_wire::home::Home::Unknown };
    Ok(Setup {
        me,
        agent,
        service,
        engine: engine_of(&written),
        instructions: super::instructions::mine(),
        home,
        history_days: torq_wire::home::history_days(&written),
    })
}

/// How long systemd has to say whether the service runs: a look is never held longer.
const SYSTEMD_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether `me`'s agent service runs now — asked of systemd (`systemctl`, by absolute path), not of the
/// service, so that looking never starts it (its socket starts it when the person first asks).
pub fn service_running(me: &str) -> bool {
    let mut c = std::process::Command::new(crate::app::system_program("systemctl"));
    c.args(["show", "-P", "ActiveState", &format!("torq-agent@{me}.service")]);
    output_within(c, SYSTEMD_WAIT).is_some_and(|o| o.trim() == "active")
}

/// What `c` prints, if it ends well within `limit`; killed, and nothing, if not.
pub(crate) fn output_within(mut c: std::process::Command, limit: std::time::Duration) -> Option<String> {
    use std::io::Read;
    const KEPT: usize = 64 * 1024;
    let mut child = c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let kept = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (ended, read_all) = std::sync::mpsc::channel::<()>();
    let into = kept.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut k = into.lock().unwrap_or_else(|p| p.into_inner());
            let room = KEPT.saturating_sub(k.len());
            k.extend_from_slice(&buf[..n.min(room)]);
        }
        let _ = ended.send(());
    });
    let deadline = std::time::Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let _ = read_all.recv_timeout(std::time::Duration::from_secs(2));
    let out = kept.lock().unwrap_or_else(|p| p.into_inner()).clone();
    status.success().then(|| String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_provider_and_model_the_configuration_names() {
        let e = engine_of(r#"{"provider":"anthropic","model":"claude-sonnet-5-5"}"#).unwrap();
        assert_eq!(e.line(), "claude-sonnet-5-5 via Anthropic");
        assert!(e.needs_key());
        let l = engine_of(r#"{"provider":"local","model":"qwen3-4b"}"#).unwrap();
        assert_eq!(l.line(), "qwen3-4b · runs on this machine (local model)");
        assert!(!l.needs_key());
        for none in [r#"{"provider":null,"model":null}"#, r#"{"provider":"anthropic"}"#, r#"{"provider":"unknown","model":"m"}"#, "", "not json"] {
            assert_eq!(engine_of(none), None, "{none}");
        }
    }

    #[test]
    fn systemd_asked_within_a_limit() {
        let mut quick = std::process::Command::new("sh");
        quick.args(["-c", "echo active"]);
        assert_eq!(output_within(quick, std::time::Duration::from_secs(5)).as_deref(), Some("active\n"));
        let mut slow = std::process::Command::new("sh");
        slow.args(["-c", "sleep 30; echo active"]);
        let t = std::time::Instant::now();
        assert_eq!(output_within(slow, std::time::Duration::from_millis(300)), None);
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
        let mut failed = std::process::Command::new("sh");
        failed.args(["-c", "echo active; exit 1"]);
        assert_eq!(output_within(failed, std::time::Duration::from_secs(5)), None);
    }

    #[test]
    fn a_long_output_is_read_while_it_runs() {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "head -c 300000 /dev/zero | tr '\\0' a; printf '\\377'"]);
        let t = std::time::Instant::now();
        let out = output_within(c, std::time::Duration::from_secs(10)).expect("read, not timed out");
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
        assert_eq!(out.len(), 64 * 1024);
        assert!(out.bytes().all(|b| b == b'a'));
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "printf 'ok \\377'"]);
        assert_eq!(output_within(c, std::time::Duration::from_secs(10)).as_deref(), Some("ok \u{fffd}"));
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "echo left; sleep 30 &"]);
        let t = std::time::Instant::now();
        assert_eq!(output_within(c, std::time::Duration::from_secs(10)).as_deref(), Some("left\n"));
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
    }

    #[test]
    fn show_system_agent_in_a_few_lines() {
        let mut s = Setup {
            me: "alice".into(),
            agent: Some("torq-agent-alice".into()),
            service: true,
            engine: engine_of(r#"{"provider":"anthropic","model":"claude-sonnet-5-5"}"#),
            instructions: super::super::instructions::Instructions::None,
            home: torq_wire::home::Home::Limited { limit: 10 << 30, used: Some(1288490188) },
            history_days: 30,
        };
        let out = shown(&s);
        assert!(out.contains("Account:      torq-agent-alice"));
        assert!(out.contains("Model:        claude-sonnet-5-5 via Anthropic"));
        assert!(out.contains("1.2 GB of 10 GB used"));
        assert!(out.contains("TorqOS project"));
        s.home = torq_wire::home::Home::Unlimited { why: "the disk it is on is ext2/ext3".into() };
        s.engine = None;
        let out = shown(&s);
        assert!(out.contains("No limit: the disk it is on is ext2/ext3") && out.contains("Model:        No model yet"), "{out}");
        s.agent = None;
        assert!(shown(&s).starts_with("You have no agent: the setting `torq agent people`"));
    }
}
