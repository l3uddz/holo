# Design

## Context

See proposal.md for the motivation and specs/ for the behaviour.

- `holo-docker/src/git.rs` already finds the repository top of each stack
  (`git rev-parse --show-toplevel`, with `GIT_DIR` and related variables
  cleared), asks on a terminal, and prints commands without one. It runs
  after a successful `up` or `down` from `deploy_and_offer` in `lib.rs`.
- `holo-docker/src/files.rs` has `Dir`, which opens a folder, reads a file
  without following a link, and replaces or creates it through a temporary
  file that keeps the owner, mode and ACL.
- `holo-docker/src/upgrade.rs` is the template step of `holo update`, and
  `holo-update/src/update.rs` prints its `--check` rows.
- `holo-agent` depends on `holo-docker`, so `holo-docker` cannot depend on
  `holo-agent`.
- `holo-config/src/file.rs` refuses unknown keys in `config.toml`. A new
  table there would make an older holo fail to read the file.

## Goals / Non-Goals

**Goals:**

- One module owns the guidance: the folders, the block, writing it, the
  offer and the refresh. The command, the offer and the update all call it.
- The guidance text has a version that a test pins to its text, like the
  templates, so a text change cannot ship without a new version.

**Non-Goals:**

- No detection of hand edits inside the block (see proposal.md).
- No change to the commit offer itself, beyond running after the guidance
  offer.

## Decisions

### `holo-docker/src/guidance.rs` owns the guidance

It holds the block text (`include_str!("guidance.md")`), `VERSION`, the
folder lookup, the block parser, the writers and the offer. It lives in
`holo-docker` because it needs the repository lookup of `git.rs` and `Dir`
from `files.rs`, and because `lib.rs` calls the offer there. `holo-agent`
calls its public `init` function and adds its text to `texts()` for the
command test. `holo-update` calls its public refresh and check functions
next to `update_templates`.

Alternative: put it in `holo-agent`. Rejected: `holo-docker` would then
need `holo-agent` for the offer, which makes a dependency cycle.

### Folder lookup shares code with `git.rs`

`git.rs` gets a small `pub(crate) fn top(root: &Path) -> Option<PathBuf>`
that both the commit offer and the guidance use, so they always agree on
the repository. Without a top, the folder is `config.stacks_dir()` when the
stack root starts with it. The lookup returns the folders in a
`BTreeSet`, so each is handled once.

### Block parsing is pure

A pure function reads the text of `AGENTS.md` and returns `Absent`,
`Block { version, range }` or `Malformed(reason)`. A marker is a whole line.
The first marker has the form `<!-- holo-agent-guidance version=<n> -->`.
A second first marker, a last marker without a first, or a first without a
last is malformed. Another pure function builds the new text: the old text
with the block range replaced, or the old text, a blank line and the block.
It adds a missing newline at the end of the old text first. Unit tests
cover these functions without files.

### Writes use `Dir` from `files.rs`

The folder is opened with `Dir::open_following`, because a guidance folder,
like a stack root, may be reached through a link. Each file is read with
`Dir::read`, which refuses a link. A new file uses `Dir::create`, and a
changed one uses `Dir::replace` with the version it read, so a file saved
in the meantime is never overwritten. `CLAUDE.md` and `GEMINI.md` are
checked with `Dir::entry` first: a link is left alone, not refused. Before
it writes any file of a folder, holo plans all three writes. A link or a
malformed block in `AGENTS.md` stops the folder before any write.

### The record is a state file, not part of `config.toml`

`$XDG_STATE_HOME/holo/agent-guidance-offered` (else
`$HOME/.local/state/holo/...`), one path per line, written atomically with
`files::write_atomic` after `create_dir_all`. The location rule copies the
one for managed plugins in `holo-update/src/plugins.rs`, which uses
`XDG_DATA_HOME`. The function is small, so `guidance.rs` gets its own copy
for `XDG_STATE_HOME` and does not depend on `holo-update`.

Alternative: a table in `config.toml`. Rejected: an older holo refuses the
unknown key, so a downgrade or an old binary reading a restored config
would fail. A backup does not need the record: after a restore, the files
are in the repository and holo does not offer again.

### The offer comes before the commit offer and follows its terminal rule

`deploy_and_offer` calls `guidance::offer(config, &acted_on)` and then
`git::offer`. The offer uses the same checks as `git.rs`: `offers_at` for
the log level (no offer with `-q`), and a terminal when stdin and stderr
are both terminals. The ask function is injected, as in
`git::offer_with`, so unit tests drive both answers. Without a terminal,
the note reads
`run \`holo agent init\` to add holo's guidance for coding agents to <folder>`.
The folder is recorded before the question is asked, so an interrupt at the
question also counts as an offer. If the record cannot be saved, holo warns
and skips the question.

### `holo agent init` is a subcommand next to the topics

`AgentArgs` gets `#[command(args_conflicts_with_subcommands = true)]` and an
optional subcommand `Init`. `holo agent`, `holo agent <topic>...` and
`holo agent init` all parse. `init` takes no option. It acts on every
registered stack, because the guidance belongs to the repository, not to
one stack. It returns exit code 1 when any folder failed.

The TUI palette refused a command group with arguments of its own, which
`holo agent` becomes. The palette now gives such a group its own entry next
to its subcommands, so it shows `agent` with the topics and `agent init`.
Alternative: a flag `holo agent --init`. Rejected: the subcommand reads
better, and the palette change is a few lines.

### Refresh in `holo update`

`guidance::refresh(config, check) -> GuidanceReport` runs after
`update_templates` in `update.rs`. It acts only on files whose block is
older. With `check` it only reports. `update.rs` adds the rows after the
template rows and fails when the report failed. The new binary runs this
step after a hand-off, as it runs the template step, so the newer text
applies.

### The checkout warning is its own module

`holo-docker/src/checkout.rs` has
`warn_if_other_checkout(stacks: &BTreeMap<String, PathBuf>)`. It runs
`git rev-parse --show-toplevel --git-common-dir` once in the current folder
(any failure: return quietly), then for each registered stack the same in
its root. When the common folders match and the tops differ, it warns once
for that top:
`<cwd top> is another checkout of the repository of stack <name>; holo acts only on registered stacks, in <stack top>`.
The common folder is made absolute against the folder git ran in before
the comparison. The `docker` dispatcher in `lib.rs` calls it for `new`,
`override`, `config`, `up` and `down`. It reads the current folder only to
decide whether to warn, and never to choose what to act on, so it keeps
the rule that holo does not depend on the folder it runs in.

### Guidance version pinned to its text

A test in `guidance.rs` asserts `(VERSION, sha256(TEXT))`, like
`template_versions_match_their_text`, with the message
`guidance.md changed: raise guidance::VERSION and update this hash`.
AGENTS.md gets that rule next to the template rule.

### Logging and secrets

The new lines use `step!`, `done!`, `note!`, `warn!` and `error!`. The
guidance holds no secret, and holo reads no secret for this change. Paths
in log lines use `display()`.

## Risks / Trade-offs

- [The user edits text inside the block] → A refresh replaces it. The block
  says to put notes outside it, and the docs say so too.
- [An agent never relays the note] → The overview tells agents to ask the
  user. `holo agent init` stays available, and the docs name it.
- [A separate clone, not a worktree, has another git folder] → The checkout
  warning misses it. A worktree is the case that caused the problem. A
  clone would need a remote URL comparison, which is out of scope.
- [The record grows] → One line per folder that holo offered. Hosts have a
  few folders.
- [`CLAUDE.md` imports another file that imports `AGENTS.md`] → holo still
  appends `@AGENTS.md`. The agent then reads the guidance twice, which is
  harmless.

## Migration Plan

None. After the release, run `holo docker up` on each host, or
`holo agent init`, and commit the new files on a branch of the stacks
repository.
