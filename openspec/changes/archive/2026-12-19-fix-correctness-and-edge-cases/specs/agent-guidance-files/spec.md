# Spec Delta

## MODIFIED Requirements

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
