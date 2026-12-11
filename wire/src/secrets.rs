//! The rules of a machine's secrets (ADR-052): what each may be used for, by whom, and when a person is asked.
//! Two files of the configuration hold them, in this one shape: `secrets/system.json`, an administrator's, and
//! `users/<person>/secrets.json`, the person's own. The values are never here: the broker keeps them outside
//! the repository. The broker checks a file's shape before it is committed, torqcli writes it, and the daemon
//! reads it to decide each use. All three use this module, so a word one of them knows they all know.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Where the system's rules are, in the configuration repository.
pub const SYSTEM_RULES: &str = "secrets/system.json";
/// A person's own rules: `users/<person>/` and this.
pub const PERSON_RULES: &str = "secrets.json";
/// The word for the agent in a person's own rules: that person's own agent (`torq-agent-<person>`, ADR-051 3),
/// and no one else's. A system rule names each agent by its account
/// instead (`torq-agent-<person>`): this word there would say no one's agent (ADR-052, amended 2026-11-12).
pub const AGENT: &str = "torq-agent";
/// The daemon that uses secrets (`torq-secrets`, its own account): the only caller of the broker's `secret-use`.
pub const DAEMON: &str = "torq-secrets";
/// Where the daemon listens: one loopback port, a path for each use (`/system/<secret>/<host>/…`,
/// `/user/<person>/<secret>/<host>/…`).
pub const PORT: u16 = 7800;
/// How long a use of a secret waits at the broker for its person's answer (ADR-051 and ADR-052 4, amended 2026-11-13): the
/// broker refuses it then, and whoever asked for the use waits a little longer than this.
pub const ASK_WAIT_SECONDS: u64 = 120;
/// The header an agent's request says what the use is for in, in its own words: shown to the person asked as
/// the agent's, never sent on to the host.
pub const REASON_HEADER: &str = "x-torq-reason";
/// The header an agent's request names its session in.
pub const SESSION_HEADER: &str = "x-torq-session";

/// The model proxy's account (ADR-057, `modules/model-proxy.nix`): the one account a model's key is ever handed to
/// (ADR-059): the broker's socket answers `secret-model-key` to this account, by its kernel-read uid, and to no other.
pub const MODEL_PROXY: &str = "torq-model-proxy";
/// How long the model proxy keeps a key it was handed, in seconds, before it asks again: a key deleted, replaced or
/// no longer allowed stops being added within this (ADR-059).
pub const MODEL_KEY_SECONDS: u64 = 30;
/// The API key TorqOS gives the agent's harness in place of the real one (the settings behind
/// `torq agent provider`, `modules/agent.nix`, which reads this same file): plainly not a key. Only a request that carries exactly this in its `x-api-key`
/// is given the person's key by the model proxy (ADR-059); any other is passed on as it came.
pub const MODEL_KEY_PLACEHOLDER: &str = include_str!("../model-key-placeholder").trim_ascii_end();

/// A model's service whose API key TorqOS keeps as a secret and the model proxy adds (ADR-059, ADR-064). Each
/// named provider has a fixed host and header; `Custom` uses the administrator's `torq agent endpoint` with a
/// Bearer token. Never a rule's or a caller's to choose the host or header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "openrouter")]
    OpenRouter,
    Custom,
}

impl Provider {
    pub const ALL: [Provider; 4] = [Provider::Anthropic, Provider::OpenAi, Provider::OpenRouter, Provider::Custom];

    /// As a rule and a person say it.
    pub fn word(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
            Provider::OpenRouter => "openrouter",
            Provider::Custom => "custom",
        }
    }

    pub fn from_word(w: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.word() == w)
    }

    /// Its name, as a person reads it.
    pub fn name(self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic",
            Provider::OpenAi => "OpenAI",
            Provider::OpenRouter => "OpenRouter",
            Provider::Custom => "Custom",
        }
    }

    /// The fixed host its key is sent to (empty for `Custom`, whose host comes from `torq agent endpoint`).
    pub const fn host(self) -> &'static str {
        match self {
            Provider::Anthropic => "api.anthropic.com",
            Provider::OpenAi => "api.openai.com",
            Provider::OpenRouter => "openrouter.ai",
            Provider::Custom => "",
        }
    }

    /// The one header its key goes in.
    pub const fn header(self) -> &'static str {
        match self {
            Provider::Anthropic => "x-api-key",
            Provider::OpenAi | Provider::OpenRouter | Provider::Custom => "authorization",
        }
    }

    /// Whether the key is sent as `Bearer <key>` in its header (OpenAI-compatible providers).
    pub const fn bearer(self) -> bool {
        !matches!(self, Provider::Anthropic)
    }

    /// The header value sent for `key` (or for `MODEL_KEY_PLACEHOLDER` when asking the proxy to substitute it).
    pub fn header_value(self, key: &str) -> String {
        if self.bearer() {
            format!("Bearer {key}")
        } else {
            key.to_string()
        }
    }
}

/// A model use: the secret is the API key of this provider's models, added by the model proxy to the requests of
/// the agent the rule lets use it, and sent nowhere else (ADR-059).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub provider: Provider,
}

/// What the broker answers the model proxy's `secret-model-key` (its output, one line of JSON): the key, and which secret it is (`system/<name>`, `user/<person>/<name>`:
/// what the record names); or none, and why, in words for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ModelKey {
    Key { secret: String, value: String },
    None { why: String },
}

/// The words for "this agent has no key for this provider's models": what to type, and where else.
pub fn no_model_key(person: &str, provider: Provider) -> String {
    let w = provider.word();
    let where_to = if provider.host().is_empty() { "your configured custom model endpoint" } else { provider.host() };
    format!(
        "TorqOS has no {} API key for {person}'s agent. {person} gives one at a terminal: `request system secret set {w} user {person}`, then `request system secret allow {w} model {w} user {person}` (or on the Secrets page of TorqOS Settings). Your agent never sees it: TorqOS adds it to your agent's requests to {where_to}.",
        provider.name(),
    )
}

/// The most secrets one file names, and the most hosts one use names.
pub const MAX_SECRETS: usize = 64;
pub const MAX_HOSTS: usize = 16;
/// The most a rules file may hold, in bytes.
pub const MAX_FILE: u64 = 64 * 1024;

/// One file's rules: each secret by name.
pub type Rules = BTreeMap<String, Rule>;

/// What a secret is, which decides what it can be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A token or a password sent in an HTTPS header.
    Token,
    /// An SSH private key: for SSH and for signing, never sent anywhere.
    SshKey,
}

/// When a person is asked before their agent uses the secret. TorqOS cannot see what an agent has read (a web
/// page or a log line can carry instructions meant for it), so a use is asked each time, unless the person
/// said otherwise for this secret: `without-asking`, a person's own standing word for one secret of theirs
/// (never the system's), which a commit sets only with their password.
///
/// Rules written before 2026-11-16 used four words (ADR-052 4, amended): they are read as what they did in
/// practice once every agent's use counted as one that follows untrusted text, never as anything looser.
/// `first-use` and `never` asked at every use: they read as `each-use`. `never-even-tainted` was the one
/// that did not ask: it reads as `without-asking`. A rule is written back in today's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Approve {
    #[default]
    EachUse,
    WithoutAsking,
}

impl Approve {
    pub fn word(self) -> &'static str {
        match self {
            Approve::EachUse => "each-use",
            Approve::WithoutAsking => "without-asking",
        }
    }

    /// A word a person types, or a rule written today says.
    pub fn from_word(w: &str) -> Option<Approve> {
        [Approve::EachUse, Approve::WithoutAsking].into_iter().find(|a| a.word() == w)
    }

    /// A word as a stored rule may say it: today's, or one from before (the type's words say what each reads as).
    fn from_stored(w: &str) -> Option<Approve> {
        match w {
            "first-use" | "never" => Some(Approve::EachUse),
            "never-even-tainted" => Some(Approve::WithoutAsking),
            w => Approve::from_word(w),
        }
    }
}

impl<'de> Deserialize<'de> for Approve {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = String::deserialize(d)?;
        Approve::from_stored(&w).ok_or_else(|| serde::de::Error::custom(format!("{w:?} is not when a person is asked (each-use, without-asking)")))
    }
}

/// An HTTPS use: the hosts it may be sent to, and the header it goes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Https {
    pub hosts: Vec<String>,
    /// The header's name (`Authorization`).
    #[serde(default = "authorization")]
    pub header: String,
    /// What comes before the value in it (`Bearer `): may be empty.
    #[serde(default = "bearer")]
    pub prefix: String,
}

fn authorization() -> String {
    "Authorization".into()
}

fn bearer() -> String {
    "Bearer ".into()
}

/// An SSH use: the hosts the key may sign for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ssh {
    pub hosts: Vec<String>,
    /// Each host's keys, as known_hosts writes them (`<host> <type> <base64>`): what OpenSSH's agent checks the
    /// server against before it signs. Taken from a person's own known_hosts when they allow the host, never on
    /// first sight of it.
    #[serde(default)]
    pub known: Vec<String>,
}

/// One secret's rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<Https>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<Ssh>,
    /// The key of a provider's models, added by the model proxy (ADR-059): such a secret has no other use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    /// Who may use it besides its owner: `torq-agent`; for a system secret, people too (`parse_person` refuses them in a person's).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actors: Vec<String>,
    #[serde(default)]
    pub approve: Approve,
}

impl Rule {
    /// A new secret's rule: nobody's use yet.
    pub fn new(kind: Kind) -> Rule {
        Rule { kind, https: None, ssh: None, model: None, actors: Vec::new(), approve: Approve::default() }
    }
}

/// A secret's name: letters, digits, `-` and `_`, as it names a file. At most 64.
pub fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && !n.starts_with('-') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A host a secret may go to: a DNS name, lowercase, with at least one dot (no `localhost`, no bare name a
/// search domain could finish), no address and no wildcard. An address is refused: a rule names who the
/// certificate is for, not where it happens to be.
pub fn host_ok(h: &str) -> bool {
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let labels: Vec<&str> = h.split('.').collect();
    h.len() <= 253 && labels.len() >= 2 && labels.iter().all(|l| label(l)) && !labels.last().is_some_and(|l| l.chars().all(|c| c.is_ascii_digit()))
}

/// An HTTP header's name: a token (RFC 9110), never one HTTP itself decides with.
fn header_ok(h: &str) -> bool {
    const HTTP_S_OWN: &[&str] = &["host", "content-length", "transfer-encoding", "connection", "upgrade", "te", "trailer", "proxy-authorization", "cookie"];
    !h.is_empty() && h.len() <= 64 && h.chars().all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)) && !HTTP_S_OWN.contains(&h.to_ascii_lowercase().as_str())
}

/// What precedes the value in its header: printable, no line break.
fn prefix_ok(p: &str) -> bool {
    p.len() <= 32 && p.chars().all(|c| c == ' ' || c.is_ascii_graphic())
}

/// An account that may use a secret: the agent, or a person's name.
fn actor_ok(a: &str) -> bool {
    a == AGENT || (!a.is_empty() && a.len() <= 32 && a.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_') && a.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'))
}

/// A host's key, as known_hosts writes one for port 22: `<host> <type> <base64>`, the host one of `hosts`, no
/// option, no comment, nothing hashed (a rule says which host in the clear: it is read by the person allowing it).
pub fn known_ok(line: &str, hosts: &[String]) -> bool {
    const TYPES: &[&str] = &["ssh-ed25519", "ecdsa-sha2-nistp256", "ecdsa-sha2-nistp384", "ecdsa-sha2-nistp521", "ssh-rsa", "sk-ssh-ed25519@openssh.com", "sk-ecdsa-sha2-nistp256@openssh.com"];
    let f: Vec<&str> = line.split(' ').collect();
    let [host, kind, key] = f.as_slice() else { return false };
    hosts.iter().any(|h| h == host) && TYPES.contains(kind) && (16..=16384).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
}

fn hosts_ok(hosts: &[String]) -> Result<(), String> {
    if hosts.is_empty() || hosts.len() > MAX_HOSTS {
        return Err(format!("a use names 1 to {MAX_HOSTS} hosts"));
    }
    if let Some(h) = hosts.iter().find(|h| !host_ok(h)) {
        return Err(format!("{h:?} is not a host name (lowercase, with a dot; no address, no wildcard)"));
    }
    if let Some(h) = hosts.iter().enumerate().find_map(|(i, h)| hosts[..i].contains(h).then_some(h)) {
        return Err(format!("{h} is named twice"));
    }
    Ok(())
}

/// Why `rules` is not a rules file, or None.
pub fn check(rules: &Rules) -> Result<(), String> {
    if rules.len() > MAX_SECRETS {
        return Err(format!("at most {MAX_SECRETS} secrets"));
    }
    for (name, r) in rules {
        let at = |why: String| format!("secret {name}: {why}");
        if !name_ok(name) {
            return Err(format!("{name:?} is not a secret's name (letters, digits, - and _)"));
        }
        match (r.kind, &r.https, &r.ssh) {
            (Kind::Token, _, Some(_)) => return Err(at("a token is not an SSH key: it has no ssh use".into())),
            (Kind::SshKey, Some(_), _) => return Err(at("an SSH key is never sent: it has no https use".into())),
            _ => {}
        }
        if let Some(h) = &r.https {
            hosts_ok(&h.hosts).map_err(at)?;
            if !header_ok(&h.header) {
                return Err(at(format!("{:?} is not a header it may go in", h.header)));
            }
            if !prefix_ok(&h.prefix) {
                return Err(at(format!("{:?} is not a header's prefix", h.prefix)));
            }
        }
        if let Some(s) = &r.ssh {
            hosts_ok(&s.hosts).map_err(at)?;
            if s.known.len() > MAX_HOSTS * 8 {
                return Err(at("too many host keys".into()));
            }
            if let Some(l) = s.known.iter().find(|l| !known_ok(l, &s.hosts)) {
                return Err(at(format!("{l:?} is not a key of one of its hosts, as known_hosts writes it")));
            }
            if let Some(h) = s.hosts.iter().find(|h| !s.known.iter().any(|l| l.split(' ').next() == Some(h.as_str()))) {
                return Err(at(format!("no key of {h} is known: ssh {h} once at a terminal, check its key, then allow it")));
            }
        }
        // A model's key goes to its model alone, and is never asked about: it has no other use, and no word of when
        // a person is asked (ADR-059).
        if let Some(m) = &r.model {
            if r.kind != Kind::Token {
                return Err(at("an SSH key is never sent: it is no model's key".into()));
            }
            if r.https.is_some() || r.ssh.is_some() {
                return Err(at(format!("the key of {}'s models is for them alone: it has no https or ssh use", m.provider.name())));
            }
            if r.approve != Approve::EachUse {
                return Err(at("a model's key is added to each of the agent's requests to its model, and no one is asked: there is no word of when to ask for it".into()));
            }
            if let Some((other, _)) = rules.iter().find(|(n, o)| n.as_str() < name.as_str() && o.model.is_some_and(|x| x.provider == m.provider)) {
                return Err(format!("secrets {other} and {name} are both the key of {}'s models: one secret is, in one file", m.provider.name()));
            }
        }
        if r.actors.len() > MAX_SECRETS {
            return Err(at("too many actors".into()));
        }
        if let Some(a) = r.actors.iter().find(|a| !actor_ok(a)) {
            return Err(at(format!("{a:?} is not an account")));
        }
    }
    Ok(())
}

/// A rules file read and checked: what a person's and the system's have in common.
fn read(bytes: &[u8]) -> Result<Rules, String> {
    if bytes.len() as u64 > MAX_FILE {
        return Err(format!("larger than {} KiB", MAX_FILE / 1024));
    }
    let Unique(rules) = serde_json::from_slice(bytes).map_err(|e| format!("not a rules file: {e}"))?;
    check(&rules)?;
    Ok(rules)
}

/// The system's rules file, read and checked: its actors are people and agent accounts, each by name.
pub fn parse(bytes: &[u8]) -> Result<Rules, String> {
    let rules = read(bytes)?;
    if let Some((name, _)) = rules.iter().find(|(_, r)| r.actors.iter().any(|a| a == AGENT)) {
        return Err(format!("secret {name}: {AGENT:?} says no one's agent in the system's rules: name each agent that may use it by its account, {AGENT}-<person>"));
    }
    // Whether an agent's use is asked is the person's own to give up, for a secret of their own: an
    // administrator's rule cannot give it up for the people whose agents it names.
    if let Some((name, _)) = rules.iter().find(|(_, r)| r.approve == Approve::WithoutAsking) {
        return Err(format!("secret {name}: \"{}\" is a person's own to say, of their own secret: not the system's", Approve::WithoutAsking.word()));
    }
    Ok(rules)
}

/// The secrets of a person's own rules that are `without-asking` in `after` and are not in `before`: what a
/// change to the rules newly lets the agent use unasked. A file that is not
/// a rules file names none: nothing is used by it.
pub fn standing_added(before: Option<&[u8]>, after: Option<&[u8]>) -> Vec<String> {
    let standing = |b: Option<&[u8]>| -> Vec<String> {
        b.and_then(|b| parse_person(b).ok()).unwrap_or_default().into_iter().filter(|(_, r)| r.approve == Approve::WithoutAsking).map(|(n, _)| n).collect()
    };
    let was = standing(before);
    standing(after).into_iter().filter(|n| !was.contains(n)).collect()
}

/// What a change's entry says it makes `without-asking` (its `standing`, as the broker recorded it), said for
/// the person about to approve it, in words that are not the proposer's: empty when it makes nothing so. The one
/// wording, for the dialog and the terminal.
pub fn standing_said(data: &serde_json::Value) -> String {
    let which: Vec<String> = data["standing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str())
        .map(|s| match s.split_once(": ") {
            Some((file, name)) => format!("secret {name} ({file})"),
            None => s.to_string(),
        })
        .collect();
    if which.is_empty() {
        return String::new();
    }
    format!("YOUR AGENT WILL USE {} WITHOUT ASKING YOU, WHATEVER IT HAS READ. ", which.join(", "))
}

/// A person's own rules file: as the system's, and only the agent besides them may use their secrets. Another
/// person is given a secret as a system secret, by an administrator.
pub fn parse_person(bytes: &[u8]) -> Result<Rules, String> {
    let rules = read(bytes)?;
    if let Some((name, r)) = rules.iter().find(|(_, r)| r.actors.iter().any(|a| a != AGENT)) {
        let other = r.actors.iter().find(|a| *a != AGENT).cloned().unwrap_or_default();
        return Err(format!("secret {name}: {other:?} is not the agent: a person's secret is used by them, and the agent if they say so"));
    }
    Ok(rules)
}

/// The rules, each secret named once. JSON lets a name come twice and serde keeps the last: a reviewer would read
/// the first and every program the last, so a name twice is no rules file at all.
struct Unique(Rules);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Names;
        impl<'de> serde::de::Visitor<'de> for Names {
            type Value = Unique;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("the secrets, by name")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Unique, A::Error> {
                let mut out = Rules::new();
                while let Some((name, rule)) = m.next_entry::<String, Rule>()? {
                    if out.contains_key(&name) {
                        return Err(serde::de::Error::custom(format!("secret {name} is named twice")));
                    }
                    out.insert(name, rule);
                }
                Ok(Unique(out))
            }
        }
        d.deserialize_map(Names)
    }
}

/// A rules file as it is written: sorted, two-space indented, ending in a newline.
pub fn render(rules: &Rules) -> String {
    let mut s = serde_json::to_string_pretty(rules).unwrap_or_else(|_| "{}".into());
    s.push('\n');
    s
}

/// Standard base64, as an SSH key carries it (no line breaks; padding optional).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let s = s.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

fn base64_encode(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() { A[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// A string of SSH's wire format (uint32 length, then the bytes) at the start of `b`: it, and what follows.
pub fn ssh_string(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let n = u32::from_be_bytes(b.get(..4)?.try_into().ok()?) as usize;
    let s = b.get(4..4usize.checked_add(n)?)?;
    Some((s, &b[4 + n..]))
}

/// The public half of an OpenSSH private key (`-----BEGIN OPENSSH PRIVATE KEY-----`), as a `.pub` file says it
/// (`<type> <base64>`), read from the key's own header, where it is in the clear: no program is given the private
/// key to say it, and no file holds it. A key under a passphrase, or another format, is refused, saying why.
pub fn openssh_public(value: &str) -> Result<String, String> {
    const BEGIN: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
    const END: &str = "-----END OPENSSH PRIVATE KEY-----";
    let v = value.trim();
    if !v.starts_with(BEGIN) {
        return Err(if v.contains("PRIVATE KEY-----") {
            "not an OpenSSH key (an older PEM one): `ssh-keygen -p -f <key>` writes it in OpenSSH's form".into()
        } else {
            "not an SSH private key".into()
        });
    }
    let body: String = v.trim_start_matches(BEGIN).split(END).next().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
    let raw = base64_decode(&body).ok_or("the key is not base64")?;
    let rest = raw.strip_prefix(b"openssh-key-v1\0".as_slice()).ok_or("the key is not openssh-key-v1")?;
    let (cipher, rest) = ssh_string(rest).ok_or("the key is cut short")?;
    if cipher != b"none" {
        return Err("the key has a passphrase: a secret is kept encrypted already, so give it one without (`ssh-keygen -p -N \"\" -f <a copy>`)".into());
    }
    let (_kdf, rest) = ssh_string(rest).ok_or("the key is cut short")?;
    let (_opts, rest) = ssh_string(rest).ok_or("the key is cut short")?;
    let count = u32::from_be_bytes(rest.get(..4).ok_or("the key is cut short")?.try_into().map_err(|_| "the key is cut short")?);
    if count != 1 {
        return Err("a file of one key, not several".into());
    }
    let (blob, _) = ssh_string(&rest[4..]).ok_or("the key is cut short")?;
    let (kind, _) = ssh_string(blob).ok_or("the key's public half is cut short")?;
    let kind = std::str::from_utf8(kind).map_err(|_| "the key's type is not text")?;
    if !kind.chars().all(|c| c.is_ascii_alphanumeric() || "-@.".contains(c)) {
        return Err("the key's type is not one".into());
    }
    Ok(format!("{kind} {}", base64_encode(blob)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(json: &str) -> Result<Rules, String> {
        parse(json.as_bytes())
    }

    #[test]
    fn a_rule_as_written() {
        let r = one(r#"{"github-ci":{"kind":"token","https":{"hosts":["api.github.com"]},"actors":["torq-agent-alice"]}}"#).unwrap();
        let g = &r["github-ci"];
        assert_eq!(g.approve, Approve::EachUse, "asked each time, unless the rule says otherwise");
        let h = g.https.as_ref().unwrap();
        assert_eq!((h.header.as_str(), h.prefix.as_str()), ("Authorization", "Bearer "));
        assert_eq!(parse(render(&r).as_bytes()).unwrap(), r, "what is written reads back the same");
    }

    #[test]
    fn a_use_goes_only_where_it_can_be_named() {
        for bad in ["localhost", "github", "10.0.0.1", "1.2.3.4", "*.github.com", "API.github.com", "a..b", "-a.com", "a.com.", "exa mple.com", "evil.com/x", "a.com:443"] {
            assert!(!host_ok(bad), "{bad}");
        }
        for good in ["api.github.com", "git.example.org", "a1.b-c.io"] {
            assert!(host_ok(good), "{good}");
        }
        assert!(one(r#"{"t":{"kind":"token","https":{"hosts":[]}}}"#).is_err(), "a use names a host");
    }

    #[test]
    fn a_secret_is_used_only_as_what_it_is() {
        assert!(one(r#"{"t":{"kind":"token","ssh":{"hosts":["github.com"]}}}"#).is_err());
        assert!(one(r#"{"k":{"kind":"ssh-key","https":{"hosts":["api.github.com"]}}}"#).is_err());
        assert!(one(r#"{"k":{"kind":"ssh-key","ssh":{"hosts":["github.com"]}}}"#).is_err(), "no key of the host known");
        assert!(one(r#"{"k":{"kind":"ssh-key","ssh":{"hosts":["github.com"],"known":["github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"]}}}"#).is_ok());
        for bad in [
            "gitlab.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMq",
            "github.com ssh-dss AAAAB3NzaC1kc3MAAACBAOMqqnkV",
            "github.com ssh-ed25519 AAAA C3Nz",
            "|1|hashed= ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMq",
            "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMq comment",
            "@revoked github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMq",
        ] {
            assert!(!known_ok(bad, &["github.com".into()]), "{bad}");
        }
    }

    #[test]
    fn nothing_odd_is_taken() {
        for bad in [
            r#"{"t":{"kind":"token","shell":true}}"#,
            r#"{"t":{"kind":"password"}}"#,
            r#"{"../x":{"kind":"token"}}"#,
            r#"{"t":{"kind":"token","https":{"hosts":["a.com"],"header":"Host"}}}"#,
            r#"{"t":{"kind":"token","https":{"hosts":["a.com"],"header":"X-A\r\nB"}}}"#,
            r#"{"t":{"kind":"token","https":{"hosts":["a.com"],"prefix":"a\nb"}}}"#,
            r#"{"t":{"kind":"token","actors":["Root"]}}"#,
            r#"{"t":{"kind":"token","approve":"sometimes"}}"#,
            r#"[]"#,
        ] {
            assert!(one(bad).is_err(), "{bad}");
        }
        assert!(parse(&vec![b' '; MAX_FILE as usize + 1]).is_err());
    }

    /// What a reviewer reads is what every program reads: nothing named twice.
    #[test]
    fn nothing_is_named_twice() {
        for twice in [
            r#"{"t":{"kind":"token"},"t":{"kind":"ssh-key"}}"#,
            r#"{"t":{"kind":"token","kind":"ssh-key"}}"#,
            r#"{"t":{"kind":"token","https":{"hosts":["a.com","a.com"]}}}"#,
        ] {
            assert!(one(twice).is_err(), "{twice}");
        }
    }

    #[test]
    fn a_persons_secret_is_theirs_and_the_agents_at_most() {
        assert!(parse_person(br#"{"t":{"kind":"token","actors":["torq-agent"]}}"#).is_ok());
        assert!(parse_person(br#"{"t":{"kind":"token","actors":["sam"]}}"#).is_err());
        assert!(parse(br#"{"t":{"kind":"token","actors":["sam"]}}"#).is_ok(), "a system secret may be a person's to use");
        // Whose agent: a person's own rules say theirs; the system's name each agent's account (ADR-052, amended 2026-11-12).
        assert!(parse(br#"{"t":{"kind":"token","actors":["torq-agent-sam"]}}"#).is_ok(), "a system secret may be sam's agent's");
        let e = parse(br#"{"t":{"kind":"token","actors":["sam","torq-agent"]}}"#).unwrap_err();
        assert!(e.contains("no one's agent") && e.contains("torq-agent-<person>"), "{e}");
    }

    /// `without-asking` is a person's own, of their own secret: the system's rules cannot say it; and a change
    /// that newly says it is known for what it is, whatever else it changes.
    #[test]
    fn without_asking_is_a_persons_own_word() {
        let unasked = br#"{"t":{"kind":"token","actors":["torq-agent"],"approve":"without-asking"}}"#;
        let asked = br#"{"t":{"kind":"token","actors":["torq-agent"],"approve":"each-use"}}"#;
        assert_eq!(parse_person(unasked).unwrap()["t"].approve, Approve::WithoutAsking);
        let e = parse(br#"{"t":{"kind":"token","actors":["torq-agent-sam"],"approve":"without-asking"}}"#).unwrap_err();
        assert!(e.contains("not the system's"), "{e}");
        assert_eq!(standing_added(Some(asked), Some(unasked)), ["t"]);
        assert_eq!(standing_added(None, Some(unasked)), ["t"], "a new file");
        assert!(standing_added(Some(unasked), Some(unasked)).is_empty(), "said already: nothing new");
        assert!(standing_added(Some(unasked), Some(asked)).is_empty() && standing_added(Some(unasked), None).is_empty(), "taken back");
        let two = br#"{"t":{"kind":"token","approve":"without-asking"},"u":{"kind":"token","approve":"without-asking"}}"#;
        assert_eq!(standing_added(Some(unasked), Some(two)), ["u"]);
        assert_eq!(standing_said(&serde_json::json!({"standing": ["users/dev/secrets.json: gh"]})), "YOUR AGENT WILL USE secret gh (users/dev/secrets.json) WITHOUT ASKING YOU, WHATEVER IT HAS READ. ");
    }

    /// A rules file written before 2026-11-16 says when a person is asked in four words. Each reads as what it
    /// did then, never as anything looser: `first-use` and `never` asked at every use of an agent's, so they are
    /// `each-use`; only `never-even-tainted` did not ask, so only it is `without-asking` (and, as then, the
    /// system's rules may not say it, and a change that newly says it is known as one). Written back, a rule
    /// says today's words; a person types only today's.
    #[test]
    fn a_rule_from_before_is_never_looser() {
        let rule = |w: &str| format!(r#"{{"t":{{"kind":"token","actors":["torq-agent"],"approve":"{w}"}}}}"#);
        for (old, now) in [("first-use", Approve::EachUse), ("never", Approve::EachUse), ("each-use", Approve::EachUse), ("never-even-tainted", Approve::WithoutAsking), ("without-asking", Approve::WithoutAsking)] {
            let r = parse_person(rule(old).as_bytes()).unwrap();
            assert_eq!(r["t"].approve, now, "{old}");
            assert!(render(&r).contains(&format!("\"approve\": \"{}\"", now.word())), "{old}: written back in today's words");
        }
        assert!(parse_person(rule("always").as_bytes()).is_err() && parse_person(rule("sometimes").as_bytes()).is_err());
        assert!(parse(rule("never-even-tainted").replace("torq-agent", "torq-agent-sam").as_bytes()).unwrap_err().contains("not the system's"));
        assert!(parse(rule("never").replace("torq-agent", "torq-agent-sam").as_bytes()).is_ok());
        // Moving between an old word and today's for the same thing is no change of what is asked.
        assert!(standing_added(Some(rule("never-even-tainted").as_bytes()), Some(rule("without-asking").as_bytes())).is_empty());
        assert_eq!(standing_added(Some(rule("never").as_bytes()), Some(rule("without-asking").as_bytes())), ["t"]);
        assert!(standing_added(Some(rule("each-use").as_bytes()), Some(rule("never").as_bytes())).is_empty());
        for typed in ["first-use", "never", "never-even-tainted"] {
            assert_eq!(Approve::from_word(typed), None, "{typed}: not a word to type any more");
        }
        assert_eq!((Approve::from_word("each-use"), Approve::from_word("without-asking")), (Some(Approve::EachUse), Some(Approve::WithoutAsking)));
    }

    /// A throwaway key, made for this test alone (ssh-keygen -t ed25519 -N ""), and its public half as ssh-keygen wrote it.
    const TEST_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACALEJlaQgiCLSgzMKjXIAECACR/bjD9FbMY71yZLrLm3AAAAIjyZMAb8mTA\nGwAAAAtzc2gtZWQyNTUxOQAAACALEJlaQgiCLSgzMKjXIAECACR/bjD9FbMY71yZLrLm3A\nAAAECXsWvw0VEbFBpa7vFncHfWTTRsPvpgrZQU6IYMrdmZMAsQmVpCCIItKDMwqNcgAQIA\nJH9uMP0VsxjvXJkusubcAAAABHRlc3QB\n-----END OPENSSH PRIVATE KEY-----";
    const TEST_PUB: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAsQmVpCCIItKDMwqNcgAQIAJH9uMP0VsxjvXJkusubc";
    const TEST_KEY_PASSPHRASE: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABBBz7TCRp\nqxE77REhi+I6auAAAAIAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIJi8NxsfM8PIPeSi\nDH2BhaL5F+kiWpAYBq5QrqpCetmtAAAAkBCutpUgJK6Cgx45e1nbTrKM1RwUMwNcr6e4JO\nibQhzoOaOz2zA6qbAopFdLLhZfCpNp44x5wlifs3DWXzEjP2FsFSpXUe3V75Hc0ueGhLpi\nZzA3DVq8w3DEMNAyTr7CH8PdDVxilz+IqwGZ9WPdNy3o9k429o+zbyxUuSRlxbeDVmgE3h\nD4KffEuUBf43mTQQ==\n-----END OPENSSH PRIVATE KEY-----";

    #[test]
    fn a_keys_public_half_from_its_own_header() {
        assert_eq!(openssh_public(TEST_KEY).unwrap(), TEST_PUB, "as ssh-keygen -y says it");
        assert_eq!(openssh_public(&format!("\n{TEST_KEY}\n\n")).unwrap(), TEST_PUB);
        assert!(openssh_public(TEST_KEY_PASSPHRASE).unwrap_err().contains("passphrase"));
        assert!(openssh_public("-----BEGIN RSA PRIVATE KEY-----\nMIIE\n-----END RSA PRIVATE KEY-----").unwrap_err().contains("PEM"));
        assert!(openssh_public("ghp_token").is_err());
        assert!(openssh_public("-----BEGIN OPENSSH PRIVATE KEY-----\nb3Blbg==\n-----END OPENSSH PRIVATE KEY-----").is_err(), "cut short");
        assert_eq!(base64_decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_decode("a"), None);
    }
    /// A model's key (ADR-059, ADR-064): a token, for its provider's models alone, never asked about, one in a file; a
    /// person's own for their own agent, a system one for the agents it names. Its host and header are fixed.
    #[test]
    fn a_models_key_is_for_its_model_alone() {
        let r = parse_person(br#"{"anthropic":{"kind":"token","model":{"provider":"anthropic"},"actors":["torq-agent"]}}"#).unwrap();
        assert_eq!(r["anthropic"].model, Some(Model { provider: Provider::Anthropic }));
        assert_eq!(parse_person(render(&r).as_bytes()).unwrap(), r, "what is written reads back the same");
        for (word, p) in [("openai", Provider::OpenAi), ("openrouter", Provider::OpenRouter), ("custom", Provider::Custom)] {
            let r = parse_person(format!(r#"{{"k":{{"kind":"token","model":{{"provider":"{word}"}},"actors":["torq-agent"]}}}}"#).as_bytes()).unwrap();
            assert_eq!(r["k"].model, Some(Model { provider: p }));
            assert_eq!(parse_person(render(&r).as_bytes()).unwrap(), r);
            assert_eq!(Provider::from_word(word), Some(p));
        }
        assert!(parse(br#"{"k":{"kind":"token","model":{"provider":"anthropic"},"actors":["torq-agent-sam"]}}"#).is_ok(), "a system one, for an agent it names");
        for bad in [
            r#"{"k":{"kind":"ssh-key","model":{"provider":"anthropic"}}}"#,
            r#"{"k":{"kind":"token","model":{"provider":"anthropic"},"https":{"hosts":["api.anthropic.com"]}}}"#,
            r#"{"k":{"kind":"token","model":{"provider":"unknown"}}}"#,
            r#"{"k":{"kind":"token","model":{"provider":"anthropic","host":"evil.example"}}}"#,
            r#"{"k":{"kind":"token","model":{"provider":"anthropic"},"approve":"without-asking"}}"#,
            r#"{"a":{"kind":"token","model":{"provider":"anthropic"}},"b":{"kind":"token","model":{"provider":"anthropic"}}}"#,
        ] {
            assert!(parse_person(bad.as_bytes()).is_err(), "{bad}");
        }
        let e = parse(br#"{"a":{"kind":"token","model":{"provider":"anthropic"}},"b":{"kind":"token","model":{"provider":"anthropic"}}}"#).unwrap_err();
        assert!(e.contains("secrets a and b are both"), "{e}");
        assert_eq!((Provider::Anthropic.host(), Provider::Anthropic.header(), Provider::Anthropic.bearer()), ("api.anthropic.com", "x-api-key", false));
        assert_eq!((Provider::OpenAi.host(), Provider::OpenAi.header(), Provider::OpenAi.bearer()), ("api.openai.com", "authorization", true));
        assert_eq!((Provider::OpenRouter.host(), Provider::OpenRouter.header(), Provider::OpenRouter.bearer()), ("openrouter.ai", "authorization", true));
        assert_eq!((Provider::Custom.host(), Provider::Custom.header(), Provider::Custom.bearer()), ("", "authorization", true));
        assert_eq!(Provider::Anthropic.header_value("k"), "k");
        assert_eq!(Provider::OpenAi.header_value("k"), "Bearer k");
        assert_eq!(Provider::from_word("anthropic"), Some(Provider::Anthropic));
        assert_eq!(Provider::from_word("Anthropic"), None);
        // The placeholder: one line, plainly not a key, the same text the module reads.
        assert_eq!(MODEL_KEY_PLACEHOLDER, "not-a-key:the-torqos-model-proxy-adds-it");
        // The broker's answer, as both sides read it.
        let k = ModelKey::Key { secret: "user/sam/anthropic".into(), value: "v".into() };
        assert_eq!(serde_json::to_string(&k).unwrap(), r#"{"key":{"secret":"user/sam/anthropic","value":"v"}}"#);
        assert_eq!(serde_json::from_str::<ModelKey>(r#"{"none":{"why":"w"}}"#).unwrap(), ModelKey::None { why: "w".into() });
        let said = no_model_key("sam", Provider::Anthropic);
        assert!(said.contains("request system secret set anthropic user sam") && said.contains("allow anthropic model anthropic user sam") && said.contains("Secrets page"), "{said}");
        let custom = no_model_key("sam", Provider::Custom);
        assert!(custom.contains("custom model endpoint") && custom.contains("allow custom model custom user sam"), "{custom}");
    }

    #[test]
    fn names() {
        assert!(name_ok("github-ci") && name_ok("a_1") && !name_ok("") && !name_ok("-x") && !name_ok("a/b") && !name_ok(".x") && !name_ok(&"a".repeat(65)));
        assert_eq!(Approve::from_word("each-use"), Some(Approve::EachUse));
        assert_eq!(Approve::from_word("x"), None);
    }
}
