# The local models TorqOS knows (ADR-061): the only names `torq agent local model` takes. Each is one file,
# fetched by Nix from where it is published, at a commit, and checked against its SHA-256 (a fixed-output
# derivation: anything else that arrives fails the build). Nothing is fetched when the model runs, and nothing
# is fetched at all where no model is chosen. Adding one is a change to TorqOS, read like any other.
#
# Each entry:
#   title     what a person is shown
#   url       the file, at a commit of its repository (never a branch: what a branch names can change)
#   sha256    the file's, in hex (checked by `nix-prefetch-url`, and against Hugging Face's own record of it)
#   bytes     its size: what a machine downloads and keeps
#   licence   the model's own licence (its weights; llama.cpp is MIT)
#   context   the tokens of a conversation the model is run with, unless `torq agent local context` says
#   output    the most tokens opencode asks for in one answer (its `limit.output`)
#   memory    the unit's memory limit, unless `torq agent local memory` says: the weights and the context's cache
#   template  a chat template of llama.cpp's own by name, where the file carries none (null: the file's)
#   contextKey (optional) the file's own word for its context, where it says less than `context` (a test's tiny model)
{
  qwen3-4b-instruct-2507-q4km = {
    title = "Qwen3 4B Instruct 2507 (Q4_K_M)";
    url = "https://huggingface.co/unsloth/Qwen3-4B-Instruct-2507-GGUF/resolve/a06e946bb6b655725eafa393f4a9745d460374c9/Qwen3-4B-Instruct-2507-Q4_K_M.gguf";
    sha256 = "3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597";
    bytes = 2497281120;
    licence = "Apache-2.0";
    # Measured on the check host (2026-11-22): 5.0 GB resident at 16384 tokens (2.3 GiB of weights, the rest the
    # context's cache), with no earlier prompt kept; up to 1 GiB more of those (`--cache-ram`, modules/local-model.nix).
    context = 16384;
    output = 4096;
    memory = "7G";
    template = null;
  };
  # Smaller, for a machine with less memory: half the download, about a third of the memory. Its hash was
  # fetched with `nix-prefetch-url` (2026-11-23) and matches Hugging Face's.
  "qwen2.5-coder-1.5b-instruct-q4km" = {
    title = "Qwen2.5 Coder 1.5B Instruct (Q4_K_M)";
    url = "https://huggingface.co/Qwen/Qwen2.5-Coder-1.5B-Instruct-GGUF/resolve/f86cb2c1fa58255f8052cc32aeede1b7482d4361/qwen2.5-coder-1.5b-instruct-q4_k_m.gguf";
    sha256 = "cc324af070c2ecbfd324a30884d2f951a7ff756aba85cb811a6ec436933bb046";
    bytes = 1117320768;
    licence = "Apache-2.0";
    context = 16384;
    output = 4096;
    memory = "4G";
    template = null;
  };
}
