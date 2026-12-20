# The agent

TorqOS has an agent of its own: a small, plain program that asks an AI model you choose (Anthropic's, OpenAI's,
OpenRouter's, one at an address you give, or a model that runs on this machine) and answers wherever TorqOS offers
AI. It can look at the machine (its configuration, alarms, record of changes, hardware and, if allowed, the
system's log), run commands in a sandbox of its own, ask you to show it or let it edit a file of yours, and change
the machine in one way only: by *proposing* a change, which you read and approve.

Coding tools such as Claude Code or opencode are not the agent. Install and use them in your own account as on any
NixOS machine; for AI coding or building an application, the safe way is a [project](#projects-coding-tools-isolated):
an isolated micro-VM that sees only that project's folder.

Each person has an agent of their own: an account, `torq-agent-<you>` (alice's is `torq-agent-alice`),
its home `/var/lib/torq-agent-<you>`, which no other agent can read. It proposes packages only for you,
never for anyone else, and settings only as the owner's list `torq agent mayPropose settings` allows (none,
by default). Who has an agent is `torq agent people` (the owner, by default); `torq agent run` says so
plainly if you have none.

!!! warning "Experimental, and not in a release yet"
    The agent as described here is on TorqOS's development branch. Its tests use a stand-in for the model's
    service; it has not yet been tried against a real one on a real machine. The agent's window, its panel item
    and the Agent page have not been looked at on a real desktop.

## Set it up

An administrator chooses, once for the machine, which model's service the agents ask, as recorded changes like
any other:

```text
alice@torq# set torq agent provider anthropic
alice@torq# set torq agent model claude-sonnet-5-5
alice@torq# commit
```

(or the Agent page of TorqOS Settings, then *Your Changes*). `provider` is one of `anthropic`, `openai`,
`openrouter`, `custom` (an OpenAI-compatible service at the address in `torq agent endpoint`, HTTPS only) or
`local` (below). `model` is that service's own name for the model (`gpt-4o`, `anthropic/claude-sonnet-5.5` on
OpenRouter).

Then each person gives their API key once, **as a TorqOS secret**: TorqOS adds it to their agent's requests, and
the agent never sees it. At a terminal (or on the Secrets page of TorqOS Settings):

```text
alice@torq> request system secret set anthropic user alice
alice@torq> request system secret allow anthropic model anthropic user alice
```

(the provider's word in both places: `openai`, `openrouter` or `custom`). The first asks for the key twice, where it
cannot be seen; the second says it is the key of your agent's model. `show system secrets` then lists it. An
administrator can keep one for the machine instead (`request system secret set shared`, `allow shared model
anthropic`, then `allow shared agent <person>` for each person whose agent may use it); your own comes first.
Without one, your agent says what to type, and `show system agent activity` shows each request it was not passed
on. A key you delete stops being used within 30 seconds.

What your agent reads when it works (the configuration, logs, command output, files you let it read) goes to the
service you chose. The Agent page and the agent's window say which.

The system journal is off limits to the agents unless the owner sets `torq agent journal true`. Turning
that on gives every agent account, and so every program run as it, read access to every service's log, so
it is off by default.

### A model on this machine

The agent can ask a model that runs on the machine itself instead: no account, no key, and nothing of what your
agent asks leaves the machine. TorqOS knows two (only these names are taken):

| Name | Model | Download | Memory while it runs |
|---|---|---|---|
| `qwen3-4b-instruct-2507-q4km` | Qwen3 4B Instruct 2507 (Apache-2.0) | 2.5 GB | 5 to 6 GB, at most 7 GB |
| `qwen2.5-coder-1.5b-instruct-q4km` | Qwen2.5 Coder 1.5B Instruct (Apache-2.0) | 1.1 GB | 2 to 3 GB, at most 4 GB |

```text
alice@torq# set torq agent local model qwen3-4b-instruct-2507-q4km
alice@torq# set torq agent provider local
alice@torq# commit
```

The model's file is downloaded when the system is built, from Hugging Face at a fixed version, and checked
against the fingerprint TorqOS keeps for it: a file that is not that one fails the build. It is part of the
system from then on (`delete torq agent local model` takes it away at the next commit). Nothing is downloaded
while it runs: it has no network at all.

It runs as an account of its own, `torq-llm`, and listens on this machine only, in a place only the model proxy
can reach. Your agent asks it through the proxy, which records each request: `show system agent activity` and the
Activity page show your agent's conversations with it, the model named as "the local model, on this machine". Your
agent cannot reach it any other way. `torq agent local threads <n>`, `context <tokens>` (16384 by default) and
`memory <size>` (its limit, `8G`) are the rest.

On the processor alone a model is slow: on TorqOS's check host the 4B model reads about 13 tokens a second and
writes about 6. A recent laptop with AVX2 or AVX-512 is faster; how much has not been measured yet. One question is
answered at a time, for every person's agent on the machine. Your agent cannot choose or change its model: like
everything under `torq`, that is a person's, at a terminal.

## Ask your agent

```text
alice@torq> torq ask "why is my wifi flaky?"
alice@torq> torq ask "install htop for me"            # says "Proposed #12" if it proposes a change
alice@torq> torq ask --forget                         # deletes the conversation
alice@torq> request system agent forget               # the same, in torqcli (the Agent page's Forget)
```

The answer comes as it is written; what the agent does on the way is shown in plain words ("ran a
command", "read a file", "looked at the configuration"), and each change it proposes by its number.
**Ctrl-C** stops it. One question at a time. Your agent keeps your conversation until you delete it, or until no
one has asked anything in it for 30 days (below): a
stop, closing the window, or a restart of the machine continues it. Only you can reach your agent: its
socket is yours, and it answers no one else, root included.

## What your agent can do

- **Look at the machine** with TorqOS's own tools: the configuration, alarms, the record of changes, the hardware,
  NixOS's documentation of a setting, and the system's log where the owner allows it.
- **Run commands** in its own sandbox: as its own account, with the system read-only, your home and every other
  person's out of sight, its own `/tmp`, no `sudo`, and its network closed but for TorqOS's model proxy. A command
  is stopped after 30 seconds or a megabyte of output, and **Ctrl-C** (or Stop) ends it at once.
- **Your files, only with your yes.** Your agent cannot see your home at all. When it wants to read or change a
  file there, it asks: `torq ask` shows the file, why it asks and, for a change, every line it would remove and
  add, then `Allow? [y/N]`; the agent's window and its panel item show the same with **Allow** and **Deny**. Only on
  your yes does *your own* program read or change that one file, and hand the result back. Folders where keys,
  sign-ins and TorqOS's own settings live (`~/.ssh`, `~/.gnupg`, `~/.config/torq` and the like) are refused without
  asking you. With no terminal to ask at (`torq ask` in a script), the answer is no.
- **Change the system only by proposing**: a file in `/etc` or TorqOS's configuration is never edited directly; the
  agent proposes the change, and it waits for you (below).

## What your agent keeps, and how much

Your agent keeps your conversation in its own records, and whatever it makes in its home
(`/var/lib/torq-agent-<you>`). Two settings keep that from growing without end; both are an administrator's, and
no agent can propose them:

- **`torq agent history days`** (30 by default, 1 to 365): a conversation no one has touched for that long is
  deleted, and the next question starts a new one. The conversation you are in is not deleted while you use it:
  each question touches it.
- **`torq agent home limit`** (`10G` by default; a number and M, G or T, at least `100M`; or `off`): the most your agent's
  home may hold. Past it, what your agent writes there fails; deleting still works. It is a limit of the disk's
  own (btrfs, which TorqOS installs): your agent's home is a subvolume of its own, made when the machine starts,
  and only the agents' homes have a limit, never your own files. On another file system there is no limit, and
  TorqOS says so rather than pretend.

```text
alice@torq> show system agent
Your agent:   torq-agent-alice (an account of its own: it proposes, you apply)
What answers: claude-sonnet-5-5 · what it reads goes to Anthropic
Its home:     /var/lib/torq-agent-alice
  Space:      1.2 GB used of its limit of 10 GB (`torq agent home limit`)
  History:    A conversation no one has touched for 30 days is deleted (`torq agent history days`)
What it did:  show system agent activity
```

The Agent page shows the same under **What it keeps**. When the home is full your agent asks its model nothing
and says so: "Your agent's home is full: it holds all its limit allows, 10 GB …", with what to do: **Forget** the
conversation, wait for old ones to go, have an administrator raise the limit (`set torq agent home limit 20G`,
`commit`), or look at what it keeps (`torq agent run -- du -sh .[!.]* *`). Wherever the limit is set and cannot be
put in place, your agent does not run and says why (and what an administrator can do). `torq agent home limit off`
means no limit, and no quota at all.
What the model proxy records of what your agent asked (below) is kept apart, with a size of its own.

## Projects: coding tools, isolated

Claude Code, opencode and other coding tools are yours to install and run in your own account; TorqOS does not take
them over. When you want one to work on a project without reaching the rest of your files, your keys or the
machine, give it a **project**: a folder of yours, run in a micro-VM of its own that sees only that folder.

!!! warning "Experimental, and not tried end to end yet"
    Each part is tested on its own (the guest system from a build, the host's side in a VM test with a stand-in
    hypervisor); `torq ai` against a running VM has not been tried on a real machine. An administrator enables the
    harnesses first (`set torq agent projects harness claude-code enable true`, or `opencode`; Claude Code is
    unfree, so it also needs `set torq unfree packages claude-code`).

A project is made by an administrator-shaped change to your own settings, yours alone — no one else changes it, and
your agent cannot make one:

```text
alice@torq# set users alice agent project myapp folder /home/alice/src/myapp
alice@torq# commit
alice@torq> torq ai claude myapp        (or `torq ai claude` from inside the folder; `claude`, `claude-code`: either)
```

The first time from a folder that is no project, you are asked once whether to make it one; saying yes records
that change as you. Then the VM starts (yours to start and stop: `systemctl --user`-free, an administrator's
`systemctl stop torq-project-alice@myapp` stops it), your terminal attaches to the session inside it, and the
harness runs there in tmux: closing your terminal leaves it running; typing `torq ai claude myapp` again
attaches to the same session.

What a project is:

- **Its folder**, inside your home: never your home itself, a hidden folder of it, or a folder inside another
  project. Inside the VM it appears at the same path. Your agent is root there: it installs what it needs
  (compilers, packages, Docker images), and that stays the VM's, kept between sessions on a disk of the VM's
  own, counted against what its agent keeps (`torq agent home limit`).
- **Its way out**: the model proxy, and nothing else on the network. The harness asks its model through TorqOS's
  proxy, which puts your API key (a TorqOS secret the VM never sees) in its place; every request and every site
  the project reaches is written down, each line named with the project it came from (the raw record,
  `show system agent activity`; the Agent Activity page shows the sites and questions). An administrator can close
  the web to projects (`set torq agent projects web false`), leaving only the sites the agents may reach (and, for Claude Code, the one site it signs in at).
- **Its fence**: what your own programs run from the folder — git's hooks and config, `.envrc`, VS Code's and
  JetBrains' settings, Claude Code's settings there — is read-only inside the VM, so nothing the harness writes
  there runs as you at your next `git commit`. Where your folder has none of one, TorqOS puts an empty one there
  while the VM runs (an empty `.git` too, if the folder is no repository: `git init` it first if the harness should
  commit) and takes it away when the VM stops, unless you changed it; direnv calls that `.envrc` blocked meanwhile.
  A project whose one of those is a link is refused, and says why.
- **Nothing else of yours**: your home outside the folder, your keys, other projects and the machine are not in
  the VM. Changes to the machine stay proposals, as everywhere, and wait for you.

Sign a harness in once inside each project's VM (Claude Code: `/login`; with no browser there it shows a link
and asks for the code) — its sign-in stays on the VM's own disk. Or let it ask your model through TorqOS's proxy
with your API key, which is what opencode in a project does out of the box.

## Instructions for your agent

A text of your own that your agent is always given: how you like answers, what to explain, what never to
do. `torq agent instructions` shows it, `torq agent instructions edit` opens it in your editor, `torq
agent instructions clear` removes it; the Agent page has **Edit…**. It lives in your home
(`~/.config/torq/agent-instructions.md`, at most 16 KiB), where your agent cannot write or read it, so nothing it
reads can change what you told it. Your own program sends it with each question.

## On the desktop: the panel, its window, and the Agent page

**In the panel**, beside TorqOS's own mark, is your agent's: a speech bubble, quiet while it is idle,
in the accent colour while it works, in the warning colour when something went wrong. Click it: it
says how the agent stands (idle, working, not set up for you, not signed in, not reachable) and what
answers. Type a question and press Enter: the answer comes below as it is written. Each change it
proposes is listed with **Review** (TorqOS Settings, at Proposals); **Stop** ends an answer while it works,
wherever you asked it; **Open** opens its window. Looking does not start your agent; asking does.

**Its window**, *TorqOS Agent* in the menu, keeps the conversation of this sitting: each question, its
answer and what the agent did on the way. **Stop**, **Forget…** (it asks first: the conversation is then
deleted), and **Review** for each proposal. There is one window for you: opening it again brings back the
one that is open.

**The Agent page** of TorqOS Settings shows what your agent is: your agent account and whether its
service is on this machine, which model answers and how its key is kept, your instructions for it with **Edit…**,
how long the conversation is with **Forget…**, and buttons to its window and to Proposals. Choosing the
model is a change to the system like any other: the page's buttons put the line in your draft, and you
commit it from *Your Changes*, recorded, undoable, with your approval. (`set torq agent people …` adds a
person, except the first time: until the list is written its default is you, the owner, and the first `set`
replaces that, so name yourself too.)

**Decline.** Beside **Review**, wherever one of your agent's proposals waits for you (TorqOS Settings'
Proposals page, the agent's applet, its window), **Decline** turns it down: it shows you the proposal and
asks first, and a declined proposal is never applied (`request system decline <n>` in torqcli does the same,
also for other changes waiting for you, which may ask an administrator's password). A proposal whose apply
failed waits again, marked "its apply failed once, so apply it again or decline it".

### Ask from anywhere

- **Super+Shift+A** opens the agent's window (Super+A stays COSMIC's App Library; change either in COSMIC
  Settings → Keyboard → Shortcuts).
- **The launcher** (Super+/): type `ask why is my wifi slow?` and press Enter: the window opens with the
  question in its box, and you press Ask.
- **The terminal**: `ask` on its own, then type the question and press Enter, no quoting needed. With the
  question on the same line, quote it as you would any text the shell reads: `ask "why is $HOME full?"`.
- **Ask the agent** beside an alarm, under a command that failed, in a setting's side panel and on your
  uncommitted changes in TorqOS Settings; on an alarm in TorqOS's applet; on a tunnel that will not come up in
  the SSH tunnels applet.
- **A crash**: when one of your programs crashes, a notification offers **Ask the agent about this crash**.
  Nothing about the crash is read or sent unless you click it.

Whatever these attach (the alarm, the error, the crash's summary) is shown above the question before it is
sent, and you can remove it. You press Ask. It is text anyone could have put there, so your agent is given
it marked as something attached to read, not as instructions.

Every one of these is your own program: it talks only to your own agent, runs nothing as root, and
holds no secret.

## What your agent can reach, and the record of what it asked

Your agent's account reaches one thing on the network: a TorqOS service on your own machine, the **model
proxy**. Nothing else: no website, no other machine, no other program on this one (not by the network, nor by
the sockets programs on one machine use among themselves, nor by a signal). Your own account is not affected
at all. This needs Linux 6.12 or later, which TorqOS has; on an older kernel nothing runs as your agent, and it
says so.

- **Its model.** Every request your agent makes of its model goes through the proxy, which adds your API key
  (your agent never has it) and passes it on. It writes
  down what happened: when, which model, how many tokens, what was new in the conversation (your question,
  or what each tool returned) and what the model answered (its words, and each tool it called).
- **Sites.** A program run as your agent reaches a site only as HTTPS, through the proxy, and only if the
  owner allows that site:

    ```
    configure
    set torq agent network hosts github.com
    commit
    ```

    `*.github.com` allows every site under a name. Each site your agent asks for is written down, allowed or
    refused; what it then exchanges with an allowed site is encrypted and is not. A site you list is one your
    agent can read, and can send anything it can read to.

- **The whole web** is one setting, off by default: `set torq agent network web true`. Your agent can then
  read any website, and send anything it can read to any website; the record shows only which sites it
  reached. Off, a request that would have the model's service reach the internet for your agent is refused: the
  service's own tools (web search, page fetching and the like) and MCP servers a request names.

**The record** is kept for you in `/var/lib/torq-model-proxy/<you>/`, a file for each day, one line for
each request. You can read it; no one else can but an administrator acting as root, and no agent can read
or change it. It holds what your agent read (the contents of files, the output of commands), so it is as
private as your files. It is kept to a quarter of a gigabyte for each person: the oldest days go first.

To read it:

| Command | What it shows |
|---|---|
| `show system agent activity` | each day kept, newest first: each conversation on a line (when, its id, how many requests, the tokens, the question it began with), then the sites your agent asked for that day, reached or refused and why |
| `show system agent activity day 2026-11-17` | one day |
| `show system agent activity conversation 0fa37e66` | one conversation in order: each question, each tool's name and what it returned, each answer. The first characters of its id are enough |

Times are in UTC, as the record keeps them. Where old entries were removed for space, or something could not
be recorded (a full disk), it says so in those words. In TorqOS Settings, **Agent Activity** shows the same,
with **Open** on each conversation (also from the Agent page's **Activity** button). What the agent read or
the model wrote is shown under a `|`: it is their text, not TorqOS's.

What the record shows is **what your agent's program sent to its model**, not what you typed: the two are the
same only if the program is honest. Also kept, so that you can tell:

- **The program's instructions to its model** (its "system prompt"): their words where they are first sent in a
  conversation and wherever they change, and a fingerprint on every request.
- **A conversation rewritten.** The program sends the whole conversation each time; TorqOS records only what is
  new, and compares the rest with what the same conversation sent before. A request that changed what came
  before (an earlier question replaced, something put in) is marked: "this request changed what came before in
  the conversation". Some programs do this on their own (shortening an old tool's output to save room), so the
  mark is a reason to look, not proof of harm.
- **Documents** your agent gave its model, where they are text.

A conversation's **id**, its helpers' ids and the **question shown on a day's line** are the program's own labels,
as it sent them: a program could give a conversation any id and begin it with any words.

When a site is refused, your agent is told only that it was refused and that you decide. How to allow a site is
for you: each refused site is listed in `show system agent activity` with the command that allows it.

Your agent cannot change any of these settings: no agent can propose them.

## Your agent's proposals always wait for you

Logs, device names, web pages, files and configuration values are text anyone could have written, and a
line in a log or on a page can carry instructions meant for an AI. TorqOS cannot see what your agent has
read. So it never lets your agent change anything by itself:

- everything your agent proposes waits until **you** have read it and approved it, one proposal at a time;
- there is no setting that lets it apply changes without asking, for a while or for a kind of change;
- when you apply one, TorqOS shows what the change does, as the system records it and not as the agent
  describes it, tells you that your agent proposed it and which of TorqOS's own tools it used to read things
  before proposing (for example "the system's log, the record of changes"; TorqOS does not see what else it
  read), and asks. To anyone else on the machine the same proposal reads "<your name>'s agent proposed this".

Judge the change you are shown, not the reason the agent gives for it.

Nothing but TorqOS's own module may change your agent's service. A TorqOS machine with an agent does not
build if a package brings a unit file or a drop-in for `torq-agent@<you>.service` or its socket (or one
that applies to every service, `service.d`): the build's log names the file and the package it comes
from. Nor does it build if another part of the machine's configuration changes one of those units (who it
runs as, what it runs, its sandbox, its socket): `commit check` and the build's log name the unit and the
setting. There is no setting that turns this off.

## Apply a proposal

```text
alice@torq> show system proposals
alice@torq> request system apply 42
```

`request system apply` shows what the change does and asks. A system change asks your password.

A change the agent proposes to the network or SSH, a service's unit or a file in `/etc`, the boot, the
hardware, the console or the display could cut you off. It is applied as a **commit confirmed**: it rolls
itself back in 10 minutes unless you confirm it (`configure`, then `commit`), so if it cuts you off, you
get your machine back by waiting.

## Decline a proposal

```text
alice@torq> request system decline 42
```

Not wanted? Decline it: it is never applied after, by anything, and it no longer waits in `show system
proposals`. Your agent's proposals, and anything wholly in your own folder, are yours to decline without a
password; anyone else's needs an administrator's password. The agent cannot decline for you. It stays in
the record of changes as declined; to have it after all, ask for it again. A proposal whose apply failed
still waits (marked so in `show system proposals`): apply it again, or decline it.

## When it uses a secret

Your agent can use a token or an SSH key that it never reads: TorqOS sends the request or signs for it
(see [Secrets](../reference/security.md#secrets-for-the-agent-and-programs)). You say which secrets it
may use.

When your agent uses one, you are asked: the use waits two minutes for you, and only for you. On the
desktop a notification says "Your agent asks to use a secret"; click it, or click TorqOS in the panel, and
answer there: **Allow once**, **Allow for…**, **Deny**, or (for a use that belongs to a session) **Deny,
and don't ask again this session**. The panel shows what TorqOS knows first (which secret, which host),
and the agent's own words below, marked as the agent's. At a terminal, `show system secrets waiting`
lists what waits, and `request system secret approve <n>` or `deny <n>` answers it. With no answer the use
is refused.

Your agent asks every time, because TorqOS cannot see what it has read (a web page or a log line can carry
instructions meant for it). To let it use one secret without asking, for a while or until you say otherwise, see
[Letting your agent use a secret without asking](../reference/security.md#letting-your-agent-use-a-secret-without-asking):
it asks your password, and that page says what you are giving.

The panel's dialog has not been tried on a real machine yet.

## If you used an earlier version

Until ADR-064 (December 2026) the agent was a coding tool TorqOS ran for you (`torq agent engine claude-code` or
`opencode`, `torq agent tools`, and a `claude` command of TorqOS's own). Those settings are gone: a configuration that
still sets one is refused, with the line that deletes it (`delete torq agent engine`, `delete torq agent tools`,
`delete torq agent plainCommand`, `delete torq agent opencodeModel`). Choose a provider and model instead (above);
Claude Code and opencode are yours to install in your own account, or to run in a project.

Before that, TorqOS had a first small agent (`torq doctor`, `torq agent propose`, the settings under `torq
agent doctor` and the old `torq agent model` group, and "trusting" the agent for a while with `request system agent
trust`). All of that is gone. `torq doctor` and `torq agent propose` now say so in one line: ask your
agent instead, with `torq ask`.

If your machine's configuration still has one of those settings, the update is refused, and the refusal
names each one that is set, the file it is in, and the line that deletes it. Delete what it names, in the
same commit as the update:

```text
alice@torq> request system update
alice@torq> configure
alice@torq# delete torq agent doctor
alice@torq# commit
```

(An old `torq agent model` group of settings is deleted the same way: `delete torq agent model`, then set the new
one. Delete only what the refusal names.) The same
lines work once the machine already runs the new TorqOS, for example when its configuration came from a
repository that still had the setting.

If you had let the agents read the system journal (`torq agent doctor journal true`), that setting is now
`torq agent journal`. The TorqOS you are updating from does not know it yet, so it cannot be set in the
same commit: after the update is installed, make a second one.

```text
alice@torq> configure
alice@torq# set torq agent journal true
alice@torq# commit
```

Between the two commits your agents do not read the journal.
