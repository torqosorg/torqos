# The agent

TorqOS does not come with an AI of its own. You choose a harness, an AI program that already exists (today: Claude
Code, or opencode), and it becomes **your agent**: the one program that answers wherever TorqOS offers AI. TorqOS is the
system around it. It gives the agent an account of its own, keeps it out of your home, and lets it change
the machine in one way only: by *proposing* a change, which you read and approve.

Each person has an agent of their own: an account, `torq-agent-<you>` (alice's is `torq-agent-alice`),
its home `/var/lib/torq-agent-<you>`, which no other agent can read. It proposes packages only for you,
never for anyone else, and settings only as the owner's list `torq agent mayPropose settings` allows (none,
by default). Who has an agent is `torq agent people` (the owner, by default); `torq agent run` says so
plainly if you have none.

!!! warning "Experimental, and not in a release yet"
    The agent as described here is on TorqOS's development branch. Claude Code has been driven through
    the agent's service once, by hand; the tests use a stand-in for it. The agent's window, its panel item
    and the Agent page have not been looked at on a real desktop. TorqOS ships no AI program and no model:
    you install Claude Code and sign in to it yourself.

## Set it up

An administrator does this once for the machine, as recorded changes like any other. Claude Code is not
open-source software, and TorqOS installs nothing of that kind until you allow it:

```text
alice@torq# set torq unfree packages claude-code
alice@torq# set torq agent harness claude-code enable true
alice@torq# set torq agent assistant claude-code
alice@torq# commit
```

(or the Agent page of TorqOS Settings: steps 1 to 3, then *Your Changes*). The first line allows it, the
second enables it for the agents (a **harness** is the AI program itself), the third makes it **the assistant**: the harness that answers when you
ask. Then sign in once, in a terminal:

```text
alice@torq> torq agent run -- claude
```

and type `/login` (your Claude subscription, or an API key). The sign-in is kept in your agent's account,
never in yours. Starting a program as your agent is an administrator's command today: if you are not one,
ask one.

What your agent reads when it works (logs, files in the folder you shared, the configuration) goes to the
service of whoever makes the harness: for Claude Code, Anthropic. The Agent page and the agent's window say
so.

The system journal is off limits to the agents unless the owner sets `torq agent journal true`. Turning
that on gives every agent account, and so every program run as it, read access to every service's log, so
it is off by default.

### opencode instead

opencode is open-source, so there is nothing to allow first (x86_64 machines only):

```text
alice@torq# set torq agent harness opencode enable true
alice@torq# set torq agent assistant opencode
alice@torq# commit
```

TorqOS gives it its settings itself, in your agent's account only (a copy of opencode you run as yourself is
not touched): it asks Anthropic's models through TorqOS's model proxy, which records each request, and it
has TorqOS's tools. **It needs your Anthropic API key, which you keep as a TorqOS secret**: TorqOS adds it to
your agent's requests to Anthropic, and your agent never sees it. Give it once, at a terminal (or on the
Secrets page of TorqOS Settings, "Use it as the Anthropic API key"):

```text
alice@torq> request system secret set anthropic user alice
alice@torq> request system secret allow anthropic model anthropic user alice
```

The first asks for the key twice, where it cannot be seen; the second says it is the key of your agent's model.
`show system secrets` then lists it as "Anthropic API key … for alice's agent's model". An administrator can keep
one for the machine instead (`request system secret set shared`, `allow shared model anthropic`, then `allow shared
agent <person>` for each person whose agent may use it); your own comes first. Without one, your agent says
"opencode got no answer from its model. Most often that is because TorqOS has no Anthropic API key for your agent
yet …", and `show system agent activity` shows each request it was not passed on. A key you delete stops being used
within 30 seconds. There is no plain `opencode` command; at a terminal it is `torq agent run --share <a folder of
yours> -- opencode`.

### A model on this machine

opencode can ask a model that runs on the machine itself instead: no account, no key, and nothing of what your
agent asks leaves the machine. TorqOS knows two (only these names are taken):

| Name | Model | Download | Memory while it runs |
|---|---|---|---|
| `qwen3-4b-instruct-2507-q4km` | Qwen3 4B Instruct 2507 (Apache-2.0) | 2.5 GB | 5 to 6 GB, at most 7 GB |
| `qwen2.5-coder-1.5b-instruct-q4km` | Qwen2.5 Coder 1.5B Instruct (Apache-2.0) | 1.1 GB | 2 to 3 GB, at most 4 GB |

```text
alice@torq# set torq agent harness opencode enable true
alice@torq# set torq agent assistant opencode
alice@torq# set torq agent local model qwen3-4b-instruct-2507-q4km
alice@torq# commit
```

The model's file is downloaded when the system is built, from Hugging Face at a fixed version, and checked
against the fingerprint TorqOS keeps for it: a file that is not that one fails the build. It is part of the
system from then on (`delete torq agent local model` takes it away at the next commit). Nothing is downloaded
while it runs: it has no network at all.

It runs as an account of its own, `torq-llm`, and listens on this machine only, in a place only the model proxy
can reach. Your agent asks it through the proxy, which records each request as it records Anthropic's: `show
system agent activity` and the Activity page show your agent's conversations with it, the model named as "the
local model, on this machine". Your agent cannot reach it any other way.

opencode starts each conversation with the local model where one is set, and can still be asked to use
Anthropic's within one (with your key, as above). To start with Anthropic's instead: `set torq agent opencodeModel
anthropic`. `torq agent local threads <n>` (how many of the processor's threads it uses), `context <tokens>`
(how much of a conversation it holds, 16384 by default) and `memory <size>` (its limit, `8G`) are the rest.

On the processor alone a model is slow. On TorqOS's check host, a processor without AVX2, the 4B model reads about
13 tokens a second and writes about 6: opencode's first question, which carries its instructions and the
description of every tool (about 7,000 tokens), takes some eight minutes before the first word. TorqOS's build of
llama.cpp uses the fastest instructions the processor has (AVX2, AVX-512), so a recent laptop is faster; how much
has not been measured yet. The smaller model is faster and less able. One question is answered at a time, for every
person's agent on the machine. Your agent cannot choose or change its model: like everything under `torq`, that is
a person's, at a terminal.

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

## What your agent keeps, and how much

Your agent's harness writes down every conversation in your agent's home (`/var/lib/torq-agent-<you>`), with its
sign-in, its settings and whatever it downloads or makes there. Two settings keep that from growing without end;
both are an administrator's, and no agent can propose them:

- **`torq agent history days`** (30 by default, 1 to 365): a conversation no one has touched for that long is
  deleted. Claude Code deletes its own (TorqOS sets its `cleanupPeriodDays`, in the settings your agent's account
  cannot change; it looks at most once a day, a few seconds after it starts). opencode has no such setting, so
  your agent's service deletes opencode's old conversations when it starts, with opencode's own commands. The
  conversation you are in is not deleted while you use it: each question touches it.
- **`torq agent home limit`** (`10G` by default; a number and M, G or T, at least `100M`; or `off`): the most your agent's
  home may hold. Past it, what your agent writes there fails; deleting still works. It is a limit of the disk's
  own (btrfs, which TorqOS installs): your agent's home is a subvolume of its own, made when the machine starts,
  and only the agents' homes have a limit, never your own files. On another file system there is no limit, and
  TorqOS says so rather than pretend.

```text
alice@torq> show system agent
Your agent:   torq-agent-alice (an account of its own: it proposes, you apply)
What answers: Claude Code · what it reads goes to Anthropic
Its home:     /var/lib/torq-agent-alice
  Space:      1.2 GB used of its limit of 10 GB (`torq agent home limit`)
  History:    A conversation no one has touched for 30 days is deleted (`torq agent history days`)
What it did: show system agent activity
```

The Agent page shows the same under **What it keeps**. When the home is full your agent asks its harness nothing
and says so: "Your agent's home is full: it holds all its limit allows, 10 GB …", with what to do: **Forget** the
conversation, wait for old ones to go, have an administrator raise the limit (`set torq agent home limit 20G`,
`commit`), or look at what it keeps (`torq agent run -- du -sh .[!.]* *`). A home made before this version of
TorqOS is made one at the machine's next start; until then, and wherever the limit is set and cannot be put in
place, your agent does not run and says why (and what an administrator can do). `torq agent home limit off` means
no limit, and no quota at all.
What the model proxy records of what your agent asked (below) is kept apart, with a size of its own.

## Projects: `claude` in a folder of yours

!!! warning "Experimental, and not tried on a real machine yet"
    Each part below is tested on its own (the VM from a build, the host's side in a VM test with a stand-in
    for the VM). Started together, with Claude Code signing in, it has not been tried yet.

A **project** is a folder you give your agent. Your agent works there, in a small virtual machine of the
project's own, and nowhere else of yours. Go into the folder and type the harness's name:

```text
alice@torq> cd ~/code/web
alice@torq> claude
Start Claude Code as your agent in /home/alice/code/web? It works in this folder and nowhere else of yours,
reaching the web (recorded), as project web. [Y/n]
```

The first time, you are asked; saying yes makes the folder a project (a change to your own settings,
recorded, yours alone: no administrator, and your agent cannot make one). After that, `claude` in that
folder, or any folder inside it, goes straight in. `opencode` works the same where it is enabled, and so
does `torq ai claude` (or `torq ai claude web`, by the project's name, from anywhere). Whatever you type
after `claude` is passed on to it.

What a project is:

- **Its folder**, inside your home: never your home itself, a hidden folder of it (`~/.ssh`, `~/.config`), or a
  folder inside another project. You can also make one yourself:
  `set users <you> agent project web folder /home/<you>/code/web`.
- **Its VM**: the folder appears inside it at the same path. Your agent is root there: it installs what it
  needs (compilers, packages, Docker images), and that stays the VM's, kept between sessions on a disk of the
  VM's own, never on your machine. Memory and processors are taken without you saying how much (a quarter of
  the machine's memory, all its processors).
- **The web**, every site written down in the record under the project's name (`show system agent activity`).
  An administrator can close it (`set torq agent projects web false`), leaving only the sites the agents may
  reach.
- **Its session**: Claude Code runs in a terminal session that stays when you close your terminal. Type
  `claude` in the folder again to come back to it.

What your agent cannot do from a project:

- reach anything of yours outside the folder: your home, your keys, other projects, the machine;
- change what your own programs run from the folder: git's hooks and settings (`.git/hooks`, `.git/config`),
  `.envrc`, `.vscode`, `.idea`, and Claude Code's settings and MCP servers there (`.claude/settings.json`,
  `.mcp.json`) are read-only to it, so nothing it writes there runs as you at your next `git commit`. A
  project whose one of these is a link is not started, and says why;
- change the machine: it proposes, as everywhere, and you approve.

Sign Claude Code in once in each project, inside it (`/login`; with no browser there, it shows a link and
asks for the code). Claude Code in your agent's own account, the one the assistant answers with, is signed
in with `torq agent run -- claude`. A Claude Code you installed in your own account is found before
TorqOS's `claude`, and runs as you, outside every fence. Turn the short commands off with `set torq agent
plainCommand false` (then `torq ai claude`).

Not yet: one sign-in for every project, pushing as you through TorqOS, opening a project's dev server or a
link on your desktop, and memory that grows and pauses with use.

## Claude Code in your agent's own account

`torq agent run --share <a folder of yours> -- claude` starts Claude Code as your agent in its own account
(the one the assistant answers with), with that folder shared with it. It sees that folder and its own
account's home, and nothing else of yours; `torq agent run` starts any other program as your agent the same
way.

Each time it starts, TorqOS links its own tools into Claude Code: a set named `torqos` (read the machine's
alarms, its record of changes, configuration, logs and hardware; propose a change) and a short guide to
how this machine is configured. Your other Claude Code settings are left as they were. Claude Code's own
"skip permissions" mode is safe to use here: there is nothing it can apply.

## Instructions for your agent

A text of your own that your agent is always given: how you like answers, what to explain, what never to
do. `torq agent instructions` shows it, `torq agent instructions edit` opens it in your editor, `torq
agent instructions clear` removes it; the Agent page has **Edit…**. It lives in your home
(`~/.config/torq/agent-instructions.md`, at most 16 KiB), where your agent cannot write, so nothing it
reads can change what you told it. Claude Code is handed them as a file only your agent can read, never on
its command line (which every account of the machine can see).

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
service is on this machine, what answers and how to sign it in, your instructions for it with **Edit…**,
how long the conversation is with **Forget…**, and buttons to its window and to Proposals. Choosing the
assistant is a change to the system like any other: the page's buttons put the line in your draft, and you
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

- **Its model.** When your agent asks its model (Claude, for Claude Code), the request goes through the
  proxy, which passes it on unchanged, your sign-in included, and keeps none of your sign-in. It writes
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
  reached. Off, a request that would have Anthropic's service reach the internet for your agent is refused:
  Claude Code's own web search and page fetching, the service's other tools, and MCP servers a request names.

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

Two things to know about Claude Code:

- Its **claude.ai connectors** (Gmail, Google Calendar, Google Docs and the like) run at Anthropic, not on
  this machine: they act in your accounts there, and your agent only sees what they return. With your
  agent's network as it is, they do not work for your agent. Opening them means the owner lists two sites:
  `api.anthropic.com` and `mcp-proxy.anthropic.com` (`set torq agent network hosts …`). Listing
  `api.anthropic.com` also lets a program run as your agent reach its model directly, past the record: what
  it asks that way is not in `show system agent activity`. The Agent page says the same.
- **Signing in** from inside the agent's account has not been tried since this was built. If `/login`
  does not finish, an administrator can allow `api.anthropic.com` while you sign in (`set torq agent network
  hosts api.anthropic.com`, `commit`) and take it off again after (`delete torq agent network hosts
  api.anthropic.com`).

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

TorqOS once had a small agent of its own (`torq doctor`, `torq agent propose`, the settings under `torq
agent doctor` and `torq agent model`, and "trusting" the agent for a while with `request system agent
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

(`delete torq agent model` the same way, if the refusal names it; delete only what it names.) The same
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
