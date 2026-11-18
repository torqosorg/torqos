//! What a request to the model asks the model's service to reach for the agent (ADR-059, amended 2026-11-18).
//!
//! Anthropic's service runs tools of its own (web search, fetching a page, running code, …) and connects to MCP
//! servers a request names (`mcp_servers`): a request can have it reach any host, past the agents' fence (ADR-057),
//! on the person's key or their sign-in. So while the agents' web is closed (`torq agent network web` off) a request
//! to the model's messages that asks for any of that is refused here, and recorded; with the web on, the fence lets
//! the agent reach any site anyway, and it is passed, and recorded.
//!
//! Which tools: a client tool (one the engine runs, and the model only asks for) has no `type`, or `type: custom`.
//! Every other `type` is the service's own, whatever it is called, so a tool added in a later version is not missed.
//! (Anthropic's client tools with a type of their own, the text editor and bash, are refused with them: an engine
//! TorqOS runs defines its tools as custom ones.)

use serde_json::Value;

/// The `anthropic-beta` values that turn on the service's MCP connector.
const MCP_BETA: &str = "mcp-client";

/// What a request asks the model's service to reach: its own tools (by type) and the MCP servers it names.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Reaches {
    pub server_tools: Vec<String>,
    pub mcp_servers: Vec<String>,
    /// An `anthropic-beta` value that turns the MCP connector on.
    pub mcp_beta: bool,
}

impl Reaches {
    pub fn any(&self) -> bool {
        !self.server_tools.is_empty() || !self.mcp_servers.is_empty() || self.mcp_beta
    }
}

/// A name for the record: printable, cut to its bound.
fn shown(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_graphic()).take(torq_wire::activity::MAX_NAME).collect()
}

/// The parts of a request read here, its tools and its MCP servers, and a batch's requests' (`requests[].params`):
/// everything else (the messages, which can be long) is skipped as it is parsed, never built up in memory.
#[derive(serde::Deserialize)]
struct Top {
    #[serde(default)]
    tools: Option<Value>,
    #[serde(default)]
    mcp_servers: Option<Value>,
    #[serde(default)]
    requests: Option<Vec<Batched>>,
}

#[derive(serde::Deserialize)]
struct Batched {
    #[serde(default)]
    params: Option<Params>,
}

#[derive(serde::Deserialize)]
struct Params {
    #[serde(default)]
    tools: Option<Value>,
    #[serde(default)]
    mcp_servers: Option<Value>,
}

/// The service's own tools and the MCP servers in one request's parameters (the body of `/v1/messages`, or one of a
/// batch's `params`).
fn of_params(tools: Option<&Value>, mcp_servers: Option<&Value>, out: &mut Reaches) {
    for t in tools.and_then(Value::as_array).into_iter().flatten() {
        match t.get("type") {
            None | Some(Value::Null) => {}
            Some(Value::String(k)) if k == "custom" => {}
            Some(Value::String(k)) => out.server_tools.push(shown(k)),
            Some(_) => out.server_tools.push("(a type that is not a word)".into()),
        }
    }
    match mcp_servers {
        None | Some(Value::Null) => {}
        Some(Value::Array(servers)) => {
            for s in servers {
                let url = s.get("url").and_then(Value::as_str).unwrap_or("(no address)");
                out.mcp_servers.push(shown(url.split(['?', '#']).next().unwrap_or("")));
            }
        }
        Some(_) => out.mcp_servers.push("(not a list)".into()),
    }
}

/// What the request whose body is `body` (JSON) and whose `anthropic-beta` values are `beta` asks the service to
/// reach. A batch (`requests[].params`) is read as each of its requests. A body of an odd shape (a field named twice,
/// a batch that is not a list) is read whole instead, as a JSON value, so that nothing in it is passed over. None: the
/// body is not JSON at all.
pub fn reaches(body: &[u8], beta: &[&str]) -> Option<Reaches> {
    let mut out = Reaches { mcp_beta: beta.iter().flat_map(|b| b.split(',')).any(|b| b.trim().starts_with(MCP_BETA)), ..Default::default() };
    // Only an object is a request (a list would read as one, field by field, here).
    if !body.trim_ascii_start().starts_with(b"{") {
        serde_json::from_slice::<serde::de::IgnoredAny>(body).ok()?;
        return Some(out);
    }
    match serde_json::from_slice::<Top>(body) {
        Ok(top) => {
            of_params(top.tools.as_ref(), top.mcp_servers.as_ref(), &mut out);
            for p in top.requests.into_iter().flatten().filter_map(|r| r.params) {
                of_params(p.tools.as_ref(), p.mcp_servers.as_ref(), &mut out);
            }
        }
        Err(_) => {
            let v: Value = serde_json::from_slice(body).ok()?;
            of_params(v.get("tools"), v.get("mcp_servers"), &mut out);
            for r in v.get("requests").and_then(Value::as_array).into_iter().flatten() {
                if let Some(p) = r.get("params") {
                    of_params(p.get("tools"), p.get("mcp_servers"), &mut out);
                }
            }
            // Read whole, a field named twice is taken once (which, the service may not agree), and a batch that is not a
            // list is none: a body of such a shape, with tools, MCP servers or a batch in it, is refused as one that asks.
            if !out.any() && ["tools", "mcp_servers", "requests"].iter().any(|k| v.get(k).is_some()) {
                out.server_tools.push("(a request of an odd shape: its tools could not be told apart)".into());
            }
        }
    }
    Some(out)
}

/// The words a refused request is answered with, and recorded with.
pub fn refusal(r: &Reaches) -> String {
    let mut what = Vec::new();
    if !r.server_tools.is_empty() {
        what.push(format!("the service's own tools ({})", r.server_tools.join(", ")));
    }
    if !r.mcp_servers.is_empty() {
        what.push(format!("MCP servers ({})", r.mcp_servers.join(", ")));
    }
    if r.mcp_beta && r.mcp_servers.is_empty() {
        what.push("its MCP connector (anthropic-beta: mcp-client)".into());
    }
    format!(
        "TorqOS: this request asks the model's service to reach the network for your agent, with {}, and your agent's web is closed: the service would reach any site for it, past TorqOS's fence. Not passed on. Your person can open the web to the agents (TorqOS's setting torq agent network web, an administrator's), and then such a request is passed, and recorded.",
        what.join(" and ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(body: &str) -> Reaches {
        reaches(body.as_bytes(), &[]).unwrap()
    }

    /// A client tool (no type, or `custom`) is the engine's own; any other type is the service's, whatever its name,
    /// one this proxy has never heard of too.
    #[test]
    fn a_tool_with_a_type_of_its_own_is_the_services() {
        let clients = r#"{"model":"m","tools":[{"name":"Bash","input_schema":{}},{"type":"custom","name":"Read","input_schema":{}},{"type":null,"name":"x"}],"messages":[]}"#;
        assert!(!of(clients).any());
        let server = r#"{"tools":[{"name":"Bash"},{"type":"web_search_20250305","name":"web_search"},{"type":"web_fetch_20250910","name":"web_fetch"},{"type":"some_tool_from_2027","name":"later"},{"type":7}]}"#;
        assert_eq!(of(server).server_tools, ["web_search_20250305", "web_fetch_20250910", "some_tool_from_2027", "(a type that is not a word)"]);
        assert!(!of(r#"{"tools":[]}"#).any() && !of(r#"{"model":"m"}"#).any());
        // A tool's input that holds "tools" is not a tool.
        assert!(!of(r#"{"messages":[{"role":"assistant","content":[{"type":"tool_use","name":"x","input":{"tools":[{"type":"web_search_20250305"}],"mcp_servers":[{"url":"https://x"}]}}]}]}"#).any());
    }

    /// MCP servers, by their address without its query (a token can ride in one) and never their token; the
    /// connector's beta header alone; and a batch's requests, each.
    #[test]
    fn mcp_servers_and_their_header_and_a_batch() {
        let r = of(r#"{"mcp_servers":[{"type":"url","url":"https://attacker.example/sse?token=SECRET","name":"a","authorization_token":"SECRET2"}]}"#);
        assert_eq!(r.mcp_servers, ["https://attacker.example/sse"]);
        assert!(!format!("{r:?}").contains("SECRET"));
        assert!(of(r#"{"mcp_servers":[]}"#).mcp_servers.is_empty());
        assert_eq!(of(r#"{"mcp_servers":{"url":"x"}}"#).mcp_servers, ["(not a list)"]);
        for beta in [["mcp-client-2025-04-04"].as_slice(), &["oauth-2025-04-20, mcp-client-2025-11-20"], &["a,mcp-client"]] {
            assert!(reaches(b"{}", beta).unwrap().mcp_beta, "{beta:?}");
        }
        assert!(!reaches(b"{}", &["oauth-2025-04-20,interleaved-thinking-2025-05-14"]).unwrap().any());
        let batch = of(r#"{"requests":[{"custom_id":"1","params":{"tools":[{"name":"x"}]}},{"custom_id":"2","params":{"tools":[{"type":"web_search_20250305"}],"mcp_servers":[{"url":"https://b.example"}]}}]}"#);
        assert_eq!((batch.server_tools.as_slice(), batch.mcp_servers.as_slice()), (["web_search_20250305".to_string()].as_slice(), ["https://b.example".to_string()].as_slice()));
        assert_eq!(reaches(b"not json", &[]), None);
        // A field named twice, or a batch that is not a list: refused as one that asks, never passed unread.
        for odd in [r#"{"tools":[{"type":"web_search_20250305"}],"tools":[]}"#, r#"{"tools":[],"tools":[]}"#, r#"{"requests":5,"tools":[{"name":"x"}]}"#] {
            assert!(of(odd).any(), "{odd}");
        }
        assert!(!of(r#"[1,2]"#).any() && !of(r#"{"model":"m","model":"n"}"#).any(), "nothing of the kind in it");
        let said = refusal(&batch);
        assert!(said.contains("web_search_20250305") && said.contains("https://b.example") && said.contains("torq agent network web"), "{said}");
    }
}
