# Terminal UI

This page helps you see the stacks of a host on one screen, and run holo
commands from it with `holo tui`. For other terms, see
[Words holo uses](README.md#words-holo-uses).

The terminal UI shows the registered stacks, their services, and the state
of their containers. You can start and stop a stack, turn a service on or
off, and run any holo command from a list. It runs the same `holo`
commands that you type in a shell, so they do the same things.

## Open the terminal UI

```sh
holo tui
```

Run it in a terminal that has at least 60 columns and 16 rows. Both the
input and the output of holo must be a terminal, so you cannot pipe it.
Press `q` to close the screen. holo puts your terminal back as it was.
While the command list or a form is open, `q` types the letter `q` instead
of closing. Press Esc or Ctrl-C to go back.

## What the screen shows

The stacks view has a header, three panes, and a footer:

- The header shows the version of holo, and the number of stacks, services,
  and running containers.
- The Stacks pane lists the registered stacks, in the order of
  `holo docker ls`. Next to each stack is its number of running and total
  containers, such as `2/3`, or `–` when it has none. A disabled stack is
  dim and shows `disabled`. A stack whose folder is gone shows `missing`,
  and one that holo cannot read (including an empty folder with no
  `.holo-stack` marker, no `compose.yml`, and no services) shows `unreadable`.
- The services pane shows the name and folder of the stack in its title,
  and one row for each service in name order. The columns are:
  - SERVICE: the name.
  - ENABLED: `enabled` or `disabled`, and `local` when the service has a
    `compose.local.yml`.
  - CONTAINER: the state, such as `● running`, `● healthy`, `● unhealthy`,
    `○ exited`, or `– none`. When a service has more than one container, the
    row shows the worst state and the count, such as `● running ×2`.
  - ROUTE: the kind and the hostname of the route, when it has one. A
    service that sets Dockflare's own labels, such as the Dockflare UI,
    shows the kind `tunnel`. See [Routes](routes.md).
  - TEMPLATE: for a managed template file, the template and its version.
    `→ v6` means that `holo update` has a newer version. holo does not
    show this for a community template. `edited` means
    that somebody edited the file by hand. See
    [Managed template files](services.md#managed-template-files).
- The Output pane shows the output of the last command that ran in it.
- The footer lists the main keys, or a hint.

A dim row with no ENABLED value is a helper container, such as a database
that a service starts. It has no folder of its own.

If the terminal is narrower than 100 columns, holo hides the TEMPLATE
column. If the terminal is narrower than 80 columns, holo hides the ROUTE
column too. The table leaves a blank cell before the right border.

When ROUTE is visible, SERVICE and ROUTE share space based on the longest
text in each column, including the headings. SERVICE gets at least two
fifths of that space if it needs it. Either column can use space the other
does not need. If they need more room, they can also use spare space from
ENABLED, CONTAINER and TEMPLATE. The table takes only the space beyond the
heading and the widest entry in each column.

At 120 columns, the `infra` service names and a route like
`tunnel dockflare.example.com` fit with the usual status text. A longer
hostname or wider status text can leave too little room. When ROUTE is
hidden, SERVICE fits the longest name if ENABLED and CONTAINER have room.
If a name or route is too long for its column, holo ends the text with `…`.

The screen reads the files again and asks Docker for the containers every
three seconds. It also does this after each command, and when you press
`r`. It only reads. It changes no file and no container by itself.

Colors show each state, and a word or a symbol shows it too. If you set
`NO_COLOR` to a value that is not empty, the screen uses no color. Bold and
reverse text still show the focus and the selection.

## Backups view

Press `b` to open the Backups pane in place of the Stacks and services
panes. Press `b` again to return to the selected stack. Tab and Shift-Tab
move between the Backups pane and the Output pane.

The Local line shows the number and total logical size of runs in
`<backup_dir>/repo` and its path, or `disabled (backup_keep_local = 0)` when
local backups are disabled. The Remote line shows the number and total logical
size of runs in `<backup_remote>/<host>/repo`, the location, and when holo
last listed it. While holo lists the remote, the line shows `listing…`. If the
remote is unset, it shows `not set`. If the list fails, it shows `cannot list`
with the error.

The Schedule line shows the schedule and the time of the next run. It shows
when the last run started and its result. If there is no schedule, it shows
`off`. The table lists the runs from newest to oldest. Each row shows the run
timestamp, state (`complete`, `failed: <n>`, or `incomplete`), number of apps,
logical size, and where the run is (`local`, `remote`, or `both`).

| Key | What it does |
| --- | --- |
| `c` | Create a backup with `holo backup create` |
| `u` | Copy missing runs and apply retention with `holo backup upload` |
| `p` | Reclaim unreferenced data in the active repository with `holo backup prune` |
| `i` | Show manifest details of the selected finished run in the Output pane (`--remote` for remote-only runs or when only the remote copy is finished) |
| `v` | Verify the repository in the Output pane (`--remote` for remote-only runs or when only the remote copy is finished) |
| `x` | Remove the selected run with `holo backup rm` (`--remote` for remote-only runs) |
| `/` | Filter backup runs by name, state, or location |
| Enter | Open the action menu for the selected run |
| `r` | Read the local repository, the remote list, and the schedule again |

`c`, `u`, and `p` work from either pane. To use `i`, `v`, `x`, `/`, or Enter,
focus the Backups pane. For a finished local or remote run, the menu
offers Details, Verify, Restore dry run, Restore, and Remove local (or Remove
remote), passing `--remote` automatically for remote-only runs and for read
actions when an incomplete local run shares a timestamp with a finished remote
copy. For an incomplete or unreadable run with no finished remote copy, it
offers only Remove. More commands… opens the command list. Create, Upload,
Prune, Restore, and Remove ask for confirmation. See
[Backup and restore](backup.md).

While the view is open, holo refreshes `<backup_dir>/repo` (when
`backup_keep_local >= 1`) with a cancellable `restic snapshots --no-lock`
query on open, on `r`, after commands, or when `<backup_dir>/repo/snapshots`
changes (reusing cached local runs on unchanged three-second ticks), plus the
schedule. When you open the view, holo lists the remote with `--no-lock` if
the last list failed, is missing, or is more than five minutes old. It also
lists the remote when you press `r` in this view, when a command ends while
the view is open, and when the effective hostname or `backup_remote` changes
while the view is open (discarding results from the previous host or remote).
A command that ends in the stacks view makes the next opening of the view
list the remote. If you request another list while one runs, holo lists the
remote once more when it finishes.

## Keys

Press `?` to see the keys and the version of holo. Press Esc or Ctrl-C to
close help. For the backup actions, see [Backups view](#backups-view).

| Key | What it does |
| --- | --- |
| ↑ and ↓, or `k` and `j` | Move the selection, or scroll the Output pane when it has the focus |
| Home or `g`, End or `G` | Go to the first or last row. In the Output pane, End follows new output again |
| ← or `h`, → or `l` | Focus the Stacks pane or the services pane |
| Tab, Shift-Tab | Move the focus to the next or the previous pane |
| PgUp, PgDn | Scroll the Output pane, from any pane |
| `b` | Switch between the stacks and backups views |
| `r` | Refresh now |
| `/` | Filter the focused Stacks, services, or Backups pane |
| Enter | Open the action menu for the selected stack, service, or run |
| Space | Turn the selected service on or off |
| `c` | Check the selected stack: `holo docker config <stack>` |
| `u` | Start the selected stack: `holo docker up <stack>` |
| `d` | Stop the selected stack: `holo docker down <stack>` |
| `v` | Look for updates: `holo update --check` |
| `:` | Open the command list |
| `?` | Show the help |
| `q` | Close the screen |
| Esc or Ctrl-C | Close the current dialog |
| Ctrl-C on the main screen | Interrupt the running command, or close the screen when idle |

Space works in the services pane, on a row that has a folder. It runs
`holo docker disable <stack>/<service>` for an enabled service, and
`holo docker enable <stack>/<service>` for a disabled one. Like these
commands, it changes no container. Press `u` to apply the change.

`c`, `u`, and `d` act on the stack that is selected in the Stacks pane. They
work while the Stacks pane or the services pane has the focus.

Press `/` in the Stacks, services, or Backups pane to filter its rows by
case-insensitive text. While you type, `q` enters the letter `q`, Ctrl-U
clears the text, and ↑ or ↓ moves the selection. Press Enter to keep the
filter and use the normal keys on the matching rows. Press Esc to clear the
filter and keep the selected row. Switching views with `b` clears the filter,
and selecting another stack clears a services filter.

## Use the mouse

Roll the mouse wheel over a pane to scroll it. In the Stacks, services,
and Backups panes, the wheel moves the selection. In the Output pane, it
scrolls the text and stops following new output. When a dialog is open,
the wheel acts like ↑ and ↓ in that dialog.

Left-click inside a pane to focus it. Click a stack, service, or run row to
focus its pane and select the row. To select text for copying, hold Shift
while you drag. In some Mac terminals, hold Option instead.

Right-click a stack, service, or run row to select it and open its action menu.
The menu shows each command and its key, if it has one.
Move the pointer over an item to select it. You can also use the wheel,
↑ or ↓, Home, or End. Left-click the item or press Enter to choose it.

Start and Stop ask for confirmation. Edit override opens your editor.
More commands… opens the command list. Press Esc or Ctrl-C, or click
outside the menu, to close it. Right-click another row to open its menu.

## Run a command from the list

Press `:` to open the command list. It holds every holo command except
`help` and `tui`, such as `docker up` or `backup verify`, with a short
summary. It also holds `run a plugin`.

1. Type some letters of the command. The list keeps a command when its
   path contains what you type. It also keeps a command when its path holds
   your letters in the same order, starting at the start of a word. Each
   later letter comes later in the same word or starts a later word. So
   `dup` finds `docker up`, but `up` does not find `run a plugin`. The best
   matches come first: `up` lists `docker up` before `update`, and `update`
   before `backup create`.
2. Select a command with ↑ and ↓. Press Enter to open its form.
3. Fill in the fields. Then press Enter to run the command.

Press Esc or Ctrl-C to go back from the form to the list. Press either
key again to close the list.

The cursor shows where the next character goes in the filter or selected
text field. If the text is too wide, the input scrolls to show its end.

### The form

The form shows the command usage, one field for each argument and flag, and
the help for the selected field. It also shows the full command that will
run. Some forms leave out an argument. For example, `holo docker new` has no
field for `--set`, because holo asks the questions of a template in the
terminal.

- A field with `*` is required. You cannot run the command until it has a
  value.
- An empty field shows its default value, if it has one.
- Use ↑ and ↓, or Tab and Shift-Tab, to move between fields.
- Press Space to turn a flag on or off.
- Press ← or → to change a choice, or the count of `--verbose` and
  `--quiet`.
- Press Ctrl-U to clear a text field.

The form fills in the selection for you. A command that acts on a stack
gets the selected stack. A command that acts on a service gets
`<stack>/<service>` when the services pane has the focus.
`holo docker new` gets `<stack>/`, so you type only the name. The forms of
`holo backup` and `holo restore` start empty.

The text of a field that takes one value stays one argument, even when it
has spaces. A field that takes more than one value splits at spaces.

To run a plugin, select `run a plugin`, and type the name and the
arguments. The name can contain only letters, digits, `-`, and `_`, and
cannot be the name of a built-in command. See [Plugins](plugins.md).

## Where a command runs

Some commands run in the Output pane. The others run in the terminal
itself.

These commands run in the Output pane:

- `holo agent`: every command.
- `holo completions`.
- `holo config`: `list`, `get`, `set`, `unset`, and `path`.
- `holo env`: `list`, `unset`, and `path`.
- `holo stack`: every command.
- `holo docker`: `up`, `down`, `config`, `ls`, `ps`, `restart`, `enable`,
  `disable`, `templates`, and `new` without a template.
- `holo backup`: `ls`, `show`, `rm`, `verify`, and `schedule show`.
- `holo plugin`: every command.
- `holo system`: `btrfs status` and `doctor`.
- `holo update --check`.

The pane clears, and its title shows the command. It shows the output as
the command writes it, keeps the last 2,000 lines, and cuts off long lines.
When the command ends, the title shows `done`, `failed (exit <code>)`, or
`interrupted`. If holo cannot start the command, the title shows
`failed to start`. These commands cannot read from the keyboard.

Every other command runs in the terminal itself, with your keyboard. Only
the commands in the list above run in the Output pane. A command that asks
you something, opens an editor, or prints a secret always gets the
terminal. Examples are `holo env get`, `holo env set`,
`holo docker override`, `holo docker configure`, `holo docker new` with
`--template`, `holo backup create`, `holo backup upload`, `holo backup prune`,
`holo restore`, `holo system btrfs nocow`, `holo update`, and every plugin.
`holo backup create` and `holo system btrfs nocow` run in the terminal so they
handle Ctrl-C directly: a first Ctrl-C requests a clean stop and restarts any
stopped containers, while a second Ctrl-C forces exit and leaves container
recovery in the stop journal.

The screen closes, and the terminal shows the command, its output, and
then `✓ done`, `✗ interrupted`, or `✗ failed (exit <code>)`. For
`holo docker exec`, the banner replaces the command arguments with
`<command>` so they stay out of terminal scrollback. Press Enter to
go back to the screen. holo ignores the keys that you pressed while the
command ran.

If the terminal disconnects or holo receives SIGTERM, SIGINT, or SIGQUIT
while it controls the screen or waits for Enter, holo exits with an error.
It stops any command in the Output pane, stops any running background
refresh or backup probe, and restores the terminal if it can. The error is
`terminal session ended` when the terminal disconnects, and names the signal
(such as `received SIGTERM` or `received SIGINT`) when the terminal is still
open.

When `holo update` without `--check` ends with `✓ done`, or replaces the
`holo` binary on disk even if a later plugin or template step fails, Enter
stops background probes and starts `holo tui` again from the same path. If
holo updated itself, this starts the new holo with its own command list.

## Commands that ask first

The screen shows the full command and asks before it runs one of these:

- `holo docker up`, `holo docker down`, and `holo docker restart`, including
  `u` and `d`.
- `holo stack rm`.
- `holo plugin rm`.
- `holo env unset`.
- `holo backup create`, `holo backup prune`, `holo restore`, and
  `holo system btrfs nocow`, without `--dry-run`.
- `holo backup rm`, `holo backup upload`, and `holo backup schedule off`.
- `holo update`, without `--check`.

Press `y` to run the command. Press `n`, Esc, or Ctrl-C to cancel. Enter
does nothing here, so that a key that you pressed too early cannot start
the command. Use ↑ and ↓ to scroll a long command.

## Secrets

The screen shows a key setting from `holo env` only masked, and never
shows the resolved Compose configuration.

- The form of `holo env set` has no value field. The command runs in the
  terminal and asks for the value without showing it.
- `holo env get` runs in the terminal, so its value never goes to the
  Output pane.
- The form of `holo docker override` has only the service field. The
  command opens `compose.local.yml` in your editor. To set a label or a
  variable with `--label` or `--env`, run the command in a shell. See
  [Change a service on one host](services.md#change-a-service-on-one-host-holo-docker-override).
- Text that you type in a form appears in the form, in the question before
  the command runs, and in the Output pane title. For a command that runs
  in the terminal, holo prints the full command there too. Do not put a
  secret in a form field.

## If something goes wrong

- If holo stops with `holo tui requires a terminal on stdin and stdout`,
  run `holo tui` directly in a terminal, without a pipe or a redirect.
- If the screen shows only `Terminal too small (need 60x16)`, make the
  window larger. You can still dismiss a dialog, close the screen, or
  interrupt a command.
- If the header shows `docker unavailable`, holo cannot ask Docker for the
  containers. The screen still shows the stacks and services from their
  files, with the state `unknown` and `?` for the counts. Make sure that
  Docker runs, and that your user can use it.
- If the header shows an error after the version, holo cannot read its
  configuration. The screen keeps the last view. Fix the error, for example
  with `holo config`, and the next refresh clears it.
- If the footer says `Wait for the running action to finish.` or
  `An action is running. Press Ctrl-C to interrupt.`, a command still runs
  in the Output pane. From the main screen, press Ctrl-C to interrupt it.
- If a command does not stop after Ctrl-C, press Ctrl-C again from the
  main screen. For `holo docker up`, `down`, `config`, or `restart`, the
  second Ctrl-C asks the command to stop its Docker process group at once,
  and a third Ctrl-C force-kills it if it still does not exit. For other
  commands, the second Ctrl-C force-kills the command and the programs that
  it started at once. During a restart, this also stops the Docker client.
  Docker can still finish a restart it has already accepted.
- If `holo docker config` fails, the Output pane shows the Compose error
  under the step. See [Check a stack](deploy.md#check-a-stack).
