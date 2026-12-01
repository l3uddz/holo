## Context

clap takes the first paragraph of a subcommand's doc comment as its short description and the whole comment as its long help, which only `--help` shows.

## Decisions

- **Second paragraph in the doc comment** of `StackCommand::Disable` in `crates/holo-docker/src/stacks.rs`. `holo stack -h`, `holo stack disable -h` and `holo tui` keep the one-line description.

## Risks / Trade-offs

- None. Only help text changes, and no secret is involved.
