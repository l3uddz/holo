# Spec Delta

## MODIFIED Requirements

### Requirement: Bind-mount paths

Before `up`, holo SHALL create each missing bind-mount source of the resolved configuration that lies strictly inside `data_dir`. A source whose last path part contains a `.` SHALL count as a file, so holo creates only its parent directory. holo SHALL leave alone every path that already exists (including files, sockets, and broken symlinks), paths outside `data_dir`, and paths with `..`. Unreadable parent permissions SHALL fail, and dangling symlink parents SHALL stay preserved.

#### Scenario: Paths inside and outside the data directory

- **GIVEN** the default `data_dir` `/opt` and bind sources `/opt/app/config`, `/opt/app/app.conf`, and `/srv/other`
- **WHEN** the user runs `holo docker up`
- **THEN** holo creates `/opt/app/config` and `/opt/app`, and does not create `/srv/other`

#### Scenario: Permission denied checking a bind-mount path

- **GIVEN** a parent directory inside `data_dir` denies search permission when checking a bind source
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails with the permission error instead of skipping the path

### Requirement: Offer to commit stack changes

After `holo docker up` or `holo docker down` succeeds, holo SHALL check each git repository that holds a stack the command acted on, once per repository, ignoring `.compose.auto*.yml`. It SHALL skip the offer during a merge, cherry-pick, rebase, or detached HEAD, and resolve upstream without globbing. On a terminal it SHALL list changes and ask before committing or pushing; without one it SHALL only print the git commands. The offer SHALL never change the command's exit code.

#### Scenario: Commit and push on a terminal

- **GIVEN** the stack `media` in a git repository with a changed `media/plex/compose.yml`, a branch with an upstream, and a terminal
- **WHEN** the user runs `holo docker up media` and answers `y` twice
- **THEN** holo lists `media/plex/compose.yml`, commits it with the message `chore(media): update stack files after holo docker up`, and pushes the branch

#### Scenario: The default answer is no

- **GIVEN** a changed file in the repository of the stack and a terminal
- **WHEN** the user presses Enter at the commit question
- **THEN** holo commits nothing and exits 0

#### Scenario: Untracked env file

- **GIVEN** an untracked `media/plex/.env`, `.env.<name>`, `<name>.env`, `env.toml` or `env.toml.<name>`, and a changed `media/plex/compose.yml`
- **WHEN** the user runs `holo docker up media` on a terminal and answers no to the question about `.env` files, then yes to the commit
- **THEN** holo commits only `media/plex/compose.yml`

#### Scenario: No terminal

- **GIVEN** a changed file in the repository of the stack, and stdin that is not a terminal
- **WHEN** the user runs `holo docker up media`
- **THEN** holo asks nothing, notes the number of changed files and the git commands to commit and push them, runs no `git add` or `git commit`, and exits 0

#### Scenario: Several stacks in one repository

- **GIVEN** the stacks `apps` and `media` in one git repository, both with changes
- **WHEN** the user runs `holo docker up` on a terminal and answers yes
- **THEN** holo asks once and commits with the message `chore(stacks): update stack files after holo docker up`

#### Scenario: Only generated files changed

- **GIVEN** a repository whose only changes are `.compose.auto.yml` files
- **WHEN** the user runs `holo docker up`
- **THEN** holo says nothing about git

#### Scenario: No repository or no git

- **GIVEN** a stack folder outside any git work tree, or no `git` on `PATH`
- **WHEN** the user runs `holo docker down`
- **THEN** the output is as without this requirement

#### Scenario: Git fails

- **GIVEN** a commit hook that rejects the commit
- **WHEN** the user answers yes to the commit question
- **THEN** holo warns with git's message and exits 0

#### Scenario: Unmerged files

- **GIVEN** a repository with an unmerged file after a `git stash pop` with a conflict
- **WHEN** the user runs `holo docker up` on a terminal
- **THEN** holo notes that it skips the git offer because the repository has unmerged files, asks nothing, and leaves the index as it was

#### Scenario: Merge in progress with resolved conflicts

- **GIVEN** a stack repository has `MERGE_HEAD` present after resolving merge conflicts
- **WHEN** `holo docker up` succeeds
- **THEN** holo skips the commit offer without creating a premature merge commit

#### Scenario: Branch name contains special characters

- **GIVEN** a stack repository is on a branch named `feat/{1,2}.v1` with an upstream configured
- **WHEN** the user accepts the commit and push offer
- **THEN** holo resolves the upstream branch literally via `git config` without pattern matching

#### Scenario: Quiet run

- **GIVEN** a changed file in the repository of the stack and a terminal
- **WHEN** the user runs `holo -q docker up`
- **THEN** holo makes no git offer and runs no git command

#### Scenario: Inherited repository variables

- **GIVEN** `GIT_DIR` and `GIT_WORK_TREE` that name another repository
- **WHEN** the user runs `holo docker up` for a stack with changes
- **THEN** holo checks and names the repository that holds the stack folder
