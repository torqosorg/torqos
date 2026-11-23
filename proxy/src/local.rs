//! The local model (ADR-061): llama.cpp's server, run by TorqOS on this machine as `torq-llm` with no network,
//! listening on a unix socket only the proxy's account (and root) can reach. An agent asks it here, at one path and
//! one method alone, `POST /local/v1/chat/completions` (the OpenAI-shaped API opencode speaks); the proxy passes that
//! to the socket as `POST /v1/chat/completions`, with only the headers the server needs to read the body, and records
//! it as it records Anthropic's requests (`read`, in the OpenAI shape). Every other path under `/local`, and every
//! other method, is refused in words: the server has many other routes (its raw completions, its slots, its
//! settings, its Anthropic-shaped API), and none of them is the agent's.
//!
//! No key goes there and none is needed. And nothing like Anthropic's server tools (ADR-059, amended): llama.cpp's
//! server runs tools of its own only when started with `--tools`, and fetches only for a model with a vision
//! projector, neither of which TorqOS gives it; it has no network either way.

/// Where the local model listens (modules/local-model.nix): the proxy's own constant, never a caller's or a setting's.
pub const SOCKET: &str = "/run/torq-llm/llm.sock";
/// Everything under it is the local model's, and refused but for `CHAT`.
const PREFIX: &str = "/local";
/// The one thing an agent may ask of the local model.
pub const CHAT: &str = "/local/v1/chat/completions";
/// What `CHAT` is asked as, at the socket.
pub const ASKED_AS: &str = "/v1/chat/completions";
/// The headers passed on to it: what it needs to read the request's body and to answer in a stream. Nothing else, no
/// credential, no cookie, nothing the engine says of itself.
pub const PASSED: [&str; 3] = ["content-type", "content-length", "accept"];

/// Whether a path is the local model's (`/local`, or anything under `/local/`).
pub fn is_local(path: &str) -> bool {
    path == PREFIX || path.starts_with("/local/")
}

/// Whether a request is the one an agent may make of the local model: `POST /local/v1/chat/completions`, exactly.
pub fn allowed(method: &hyper::Method, path: &str) -> bool {
    method == hyper::Method::POST && path == CHAT
}

/// What the agent is told of a request to the local model that is not its one way.
pub fn refusal(method: &str, path: &str) -> String {
    format!("TorqOS: the local model on this machine is asked one way only, POST {CHAT}; {method} {path} is refused.\n")
}

/// What the agent is told where the machine has no local model.
pub const NONE: &str = "TorqOS: this machine has no local model for the agents. Its person or an administrator chooses one.\n";

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::Method;

    #[test]
    fn only_post_to_chat_completions_is_the_agents() {
        assert!(allowed(&Method::POST, "/local/v1/chat/completions"));
        for (method, path) in [
            (Method::GET, "/local/v1/chat/completions"),
            (Method::PUT, "/local/v1/chat/completions"),
            (Method::POST, "/local/v1/chat/completions/"),
            (Method::POST, "/local/v1/completions"),
            (Method::POST, "/local/completion"),
            (Method::POST, "/local/v1/messages"),
            (Method::POST, "/local/v1/responses"),
            (Method::POST, "/local/slots/0"),
            (Method::POST, "/local/lora-adapters"),
            (Method::POST, "/local/props"),
            (Method::GET, "/local/v1/models"),
            (Method::POST, "/local/../v1/chat/completions"),
            (Method::POST, "/local//v1/chat/completions"),
            (Method::POST, "/local/v1/chat/completions%2F"),
            (Method::POST, "/LOCAL/v1/chat/completions"),
            (Method::POST, "/local"),
        ] {
            assert!(!allowed(&method, path), "{method} {path} is not the agent's");
        }
    }

    #[test]
    fn the_local_models_paths_are_everything_under_local() {
        for path in ["/local", "/local/", "/local/v1/chat/completions", "/local/slots", "/local/../x"] {
            assert!(is_local(path), "{path}");
        }
        for path in ["/v1/messages", "/localhost", "/locals/v1", "/v1/local"] {
            assert!(!is_local(path), "{path} is not the local model's");
        }
    }
}
