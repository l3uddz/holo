# Spec Delta

## ADDED Requirements

### Requirement: Warn inside another checkout of a stack's repository

`holo docker new`, `override`, `config`, `up` and `down` SHALL warn when the current folder is in another work tree of a registered stack's git repository, such as one made with `git worktree add`. The warning SHALL name the stack, the top folder of the current work tree, and the top folder that holo acts on. holo SHALL warn once for each such top folder, before it acts, and SHALL change neither what it acts on nor its exit code.

#### Scenario: Worktree of the stacks repository

- **GIVEN** the stack `media` registered at `/srv/stacks/media` in a git repository whose top is `/srv/stacks`, and a worktree of that repository at `/work/stacks-feature`
- **WHEN** the user runs `holo docker config media` from `/work/stacks-feature`
- **THEN** holo warns that `/work/stacks-feature` is another checkout of the repository of stack `media` and that holo acts on `/srv/stacks`, then checks `/srv/stacks/media` as without the warning, and exits with 0

#### Scenario: Inside the registered checkout

- **GIVEN** the same stack
- **WHEN** the user runs `holo docker up media` from `/srv/stacks`
- **THEN** holo prints no checkout warning

#### Scenario: No git or an unrelated repository

- **GIVEN** the same stack, and a current folder outside every git work tree, in another git repository, or on a host without `git`
- **WHEN** the user runs `holo docker down media`
- **THEN** holo prints no checkout warning
