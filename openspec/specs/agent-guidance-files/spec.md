# agent-guidance-files Specification

## Purpose

Define the guidance that holo writes into the agent files of a stacks repository, so that a coding agent working there learns holo's rules: where holo writes it, the block format, `holo agent init`, the one-time offer and the refresh by `holo update`.

## Requirements

### Requirement: Guidance folders

The guidance folder of a registered stack SHALL be the top of the git work tree that holds the stack folder, found as the commit offer finds it, even when `GIT_DIR` is set. Outside every git work tree, or without `git`, it SHALL be `stacks_dir` when the stack folder is inside it, and there SHALL be none otherwise. Stacks that share a guidance folder SHALL get one set of files. holo SHALL never use the current folder. Missing stack folders SHALL be skipped instead of using `stacks_dir`.

#### Scenario: Two stacks in one repository

- **GIVEN** the stacks `apps` and `media` in one git repository at `/srv/stacks`
- **WHEN** the user runs `holo agent init`
- **THEN** holo writes the guidance once, into `/srv/stacks`

#### Scenario: Stack outside git and outside stacks_dir

- **GIVEN** a stack registered at `/srv/other/web`, outside every git work tree and outside `stacks_dir`
- **WHEN** the user runs `holo agent init`
- **THEN** holo writes no file for that stack and notes that it has no folder for the guidance

#### Scenario: Missing registered stack directory inside stacks_dir

- **GIVEN** `stacks_dir` is `/srv/stacks` and a registered stack `/srv/stacks/gone` no longer exists on disk
- **WHEN** the user runs `holo agent init`
- **THEN** holo skips `/srv/stacks/gone` instead of falling back to writing guidance into `/srv/stacks`

### Requirement: Guidance block format

holo SHALL write its guidance into `AGENTS.md` between a first line `<!-- holo-agent-guidance version=<n> -->` and a last line `<!-- /holo-agent-guidance -->`, where `<n>` is the version of the guidance in this holo. The block SHALL say that holo writes it, that `holo update` refreshes it, and to put other notes outside it.

#### Scenario: New block

- **GIVEN** a guidance folder without `AGENTS.md`
- **WHEN** the user runs `holo agent init`
- **THEN** `AGENTS.md` holds only the block, starting with `<!-- holo-agent-guidance version=` and ending with `<!-- /holo-agent-guidance -->`

### Requirement: Guidance start line

holo SHALL treat a line as a start line only when it is `<!-- holo-agent-guidance` followed by a space or the end of the line, so another comment that shares the prefix is not a marker.

#### Scenario: Comment that shares the prefix

- **GIVEN** an `AGENTS.md` with the line `<!-- holo-agent-guidance-notes -->` and no block
- **WHEN** the user runs `holo agent init`
- **THEN** holo keeps that line and appends the block

### Requirement: Guidance block content

The block SHALL link to holo's documentation site, and tell an agent to run `holo agent` before any change; that holo acts on the registered stack folders that `holo stack ls` shows, never on the current folder; to make changes on a branch in that checkout, not in a git worktree; to switch back to the default branch and pull after the merge; and to deploy only when the user asks.

#### Scenario: Branch rule in the block

- **WHEN** the user runs `holo agent init` in a new guidance folder
- **THEN** the block in `AGENTS.md` names `holo agent`, `holo stack ls`, a branch in the registered checkout, and git worktrees

#### Scenario: Documentation link in the block

- **WHEN** the user runs `holo agent init` in a new guidance folder
- **THEN** the block in `AGENTS.md` links to `https://l3uddz.github.io/holo/`

### Requirement: Write AGENTS.md

`holo agent init` SHALL write the block into the `AGENTS.md` of each guidance folder. It SHALL create the file with the block when it is missing, append a blank line and the block when the file has no block, and replace the block when its version is older. It SHALL leave a file with a block of this or a newer version unchanged, and keep every byte outside the block.

#### Scenario: Existing AGENTS.md

- **GIVEN** a guidance folder with an `AGENTS.md` of the user's own text and no block
- **WHEN** the user runs `holo agent init`
- **THEN** `AGENTS.md` starts with the user's text unchanged and ends with the block, and holo exits with 0

#### Scenario: Run twice

- **GIVEN** a guidance folder where `holo agent init` already wrote the guidance
- **WHEN** the user runs `holo agent init` again
- **THEN** no file changes, and holo logs that the folder's guidance is up to date

### Requirement: Write CLAUDE.md and GEMINI.md

`holo agent init` SHALL make `CLAUDE.md` import `AGENTS.md` with the line `@AGENTS.md`, and `GEMINI.md` with the line `@./AGENTS.md`. It SHALL create a missing file with that line, and append the line when no line of the file, without surrounding spaces, is `@AGENTS.md` or `@./AGENTS.md`. It SHALL leave a file that is a link unchanged.

#### Scenario: New import files

- **GIVEN** a guidance folder without `CLAUDE.md` and `GEMINI.md`
- **WHEN** the user runs `holo agent init`
- **THEN** `CLAUDE.md` holds `@AGENTS.md` and `GEMINI.md` holds `@./AGENTS.md`

#### Scenario: CLAUDE.md already imports AGENTS.md

- **GIVEN** a `CLAUDE.md` with the line `@AGENTS.md` among other text
- **WHEN** the user runs `holo agent init`
- **THEN** `CLAUDE.md` is unchanged

#### Scenario: CLAUDE.md is a link

- **GIVEN** a `CLAUDE.md` that is a link to `AGENTS.md`
- **WHEN** the user runs `holo agent init`
- **THEN** holo leaves the link as it is and writes the block into `AGENTS.md` once

### Requirement: Safe guidance writes

holo SHALL write each agent file through a new temporary file in the same folder, never through a link, and keep an existing file's owner, group, mode and access ACL. It SHALL log one line for each file it creates or changes. A link or a malformed block in `AGENTS.md` SHALL be an error for that folder: holo SHALL write none of its files, continue with the next folder, and exit with 1.

#### Scenario: AGENTS.md is a link

- **GIVEN** an `AGENTS.md` that is a link
- **WHEN** the user runs `holo agent init`
- **THEN** holo logs an error that names the file and says that holo writes no file through a link, leaves `CLAUDE.md` and `GEMINI.md` as they are, and exits with 1

#### Scenario: Malformed block

- **GIVEN** an `AGENTS.md` with a first marker line and no last marker line, or with two blocks
- **WHEN** the user runs `holo agent init`
- **THEN** holo leaves the file unchanged, logs an error that names it and says to fix or remove the block, and exits with 1

### Requirement: One-time guidance offer

After `holo docker up` or `holo docker down` succeeds, and before the offer to commit stack changes, holo SHALL check the guidance folder of each stack the command acted on, once per folder. It SHALL offer `holo agent init` for a folder only when the folder's `AGENTS.md` is missing or is a regular file without a block, and the folder is not in the record of offered folders. It SHALL then add the folder to the record, so it never offers twice. With `-q` it SHALL make no offer and record nothing.

#### Scenario: Guidance already there

- **GIVEN** a guidance folder whose `AGENTS.md` has a block of any version
- **WHEN** the user runs `holo docker down`
- **THEN** holo makes no guidance offer

### Requirement: No guidance offer for a link

holo SHALL make no guidance offer, and record nothing, for a folder whose `AGENTS.md` is a link, is not a regular file, or cannot be read, because `holo agent init` refuses such a file.

#### Scenario: AGENTS.md is a link at the offer

- **GIVEN** a guidance folder whose `AGENTS.md` is a link
- **WHEN** the user runs `holo docker up`
- **THEN** holo makes no guidance offer and records nothing

#### Scenario: Decline once

- **GIVEN** a stack `media` in a git repository with no guidance block, and a terminal
- **WHEN** the user presses Enter at the guidance question, and later runs `holo docker up media` again
- **THEN** holo writes no file, and the second run asks no guidance question

### Requirement: Guidance offer on a terminal

When stdin and stderr are both terminals, holo SHALL ask `Add holo's guidance for coding agents to AGENTS.md, CLAUDE.md and GEMINI.md in <folder>? [y/N]`. On `y` it SHALL write the guidance for that folder as `holo agent init` does. A failure SHALL be a warning and never change the command's exit code.

#### Scenario: Accept on a terminal

- **GIVEN** a stack `media` in a git repository with no `AGENTS.md`, and a terminal
- **WHEN** the user runs `holo docker up media` and answers `y` to the guidance question
- **THEN** holo writes `AGENTS.md`, `CLAUDE.md` and `GEMINI.md`, and the commit offer that follows lists them

### Requirement: Guidance offer without a terminal

Without a terminal, holo SHALL ask nothing, write no agent file, and note that `holo agent init` adds holo's guidance for coding agents to the folder.

#### Scenario: No terminal

- **GIVEN** a stack in a git repository with no guidance block, and stdin that is not a terminal
- **WHEN** an agent runs `holo docker up media`
- **THEN** holo notes `holo agent init` and the folder, writes no agent file, exits with 0, and a second run notes nothing

### Requirement: Record of offered folders

holo SHALL keep the offered folders, one absolute path per line, in `$XDG_STATE_HOME/holo/agent-guidance-offered`, or in `~/.local/state/holo/agent-guidance-offered` when `XDG_STATE_HOME` is unset, empty or not absolute. It SHALL create the folder when needed and save the file through a new temporary file that it creates, never through a link, and remove that file when the save fails. `holo agent init` SHALL neither read nor change the record. Reads SHALL refuse links and limit size.

#### Scenario: Record in the state folder

- **GIVEN** `XDG_STATE_HOME` set to `/home/user/.state`
- **WHEN** the user declines the guidance offer for `/srv/stacks`
- **THEN** `/home/user/.state/holo/agent-guidance-offered` has the line `/srv/stacks`

#### Scenario: Symlinked offered-folders record is refused

- **GIVEN** `$XDG_STATE_HOME/holo/agent-guidance-offered` is a symbolic link
- **WHEN** holo reads or saves the offered-folders record
- **THEN** holo refuses to follow the link and does not overwrite its target

### Requirement: Record that holo cannot use

When holo cannot find, read or save the record of offered folders, it SHALL warn, make no offer, and keep the command's exit code.

#### Scenario: Record cannot be saved

- **GIVEN** a state folder that holo may not write
- **WHEN** the user runs `holo docker up` for a stack whose folder has no guidance
- **THEN** holo warns that it cannot save the record of offered folders, asks nothing, and exits with 0

### Requirement: Refresh the guidance on update

After the template step, `holo update` SHALL replace each guidance block that is older than the guidance of this holo, as `holo agent init` does, log the change, and say to commit the file. It SHALL never create a file, add a block, or change `CLAUDE.md` or `GEMINI.md`. A malformed block, or an older block in an `AGENTS.md` that is a link, SHALL be an error for that file: holo SHALL continue and exit with 1.

#### Scenario: Older block

- **GIVEN** a guidance folder whose `AGENTS.md` has a block at version 0 and the user's own text around it
- **WHEN** the user runs `holo update`
- **THEN** the block is at the current version, the user's text is unchanged, and holo says to commit `AGENTS.md`

#### Scenario: No block

- **GIVEN** a guidance folder whose `AGENTS.md` has no block
- **WHEN** the user runs `holo update`
- **THEN** `AGENTS.md` is unchanged

### Requirement: Nothing to refresh

For `holo update`, a guidance folder that does not exist, an `AGENTS.md` that is not UTF-8 and holds no marker, and an `AGENTS.md` link whose target is not a regular file SHALL be nothing to refresh: holo SHALL change nothing and report no error for them.

#### Scenario: Missing stacks_dir

- **GIVEN** a stack outside git inside `stacks_dir`, and `stacks_dir` does not exist
- **WHEN** the user runs `holo update`
- **THEN** the guidance step changes nothing and does not make holo exit with 1

#### Scenario: AGENTS.md that is not UTF-8

- **GIVEN** a guidance folder whose `AGENTS.md` is not UTF-8 and holds no marker
- **WHEN** the user runs `holo update`
- **THEN** `AGENTS.md` is unchanged and the guidance step does not make holo exit with 1
