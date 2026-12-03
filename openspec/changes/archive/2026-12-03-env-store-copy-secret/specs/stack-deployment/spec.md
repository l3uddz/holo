## MODIFIED Requirements

### Requirement: Offer to commit stack changes

After `holo docker up` or `holo docker down` succeeds, holo SHALL check each git repository that holds a stack the command acted on, once per repository. It SHALL ignore holo's generated `.compose.auto*.yml` files. On a terminal it SHALL list the changes and ask before it commits or pushes; without one it SHALL only print the git commands. The offer SHALL never change the command's exit code.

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

#### Scenario: Quiet run

- **GIVEN** a changed file in the repository of the stack and a terminal
- **WHEN** the user runs `holo -q docker up`
- **THEN** holo makes no git offer and runs no git command

#### Scenario: Inherited repository variables

- **GIVEN** `GIT_DIR` and `GIT_WORK_TREE` that name another repository
- **WHEN** the user runs `holo docker up` for a stack with changes
- **THEN** holo checks and names the repository that holds the stack folder
