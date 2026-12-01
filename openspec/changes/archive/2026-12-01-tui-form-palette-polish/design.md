## Context

`crates/holo-tui/src/palette.rs` builds each entry from clap's tree: the path, the about text, the usage from `render_usage`, and the fields. `EXCLUDED` lists the arguments that no form shows.

## Decisions

- **Usage:** `palette.rs` clones the command, marks each excluded argument hidden with `mut_arg`, then renders the usage. clap's usage leaves out hidden arguments. `mut_arg` panics on an unknown id, so holo calls it only for ids the command has. The drift check already reports a stale `EXCLUDED` row.
- **About:** a table `ABOUTS` in `palette.rs` replaces the about text of `docker override`. The drift check reports a row whose entry does not exist.
- **Order:** `Catalog::matching` gives each match a rank and sorts by rank, then by catalog position. A whole word ranks above the start of the path, so `up` lists `docker up` before `update`. The selection already resets to the first row on each edit of the query, and Enter opens the entry at the selected row of the same ordered list.

## Risks / Trade-offs

- The ranks are simple, so some queries still show a surprising order. The list stays short, so this is acceptable.
- No secret is involved: the forms still have no field for the `env set` value or the override flags.
