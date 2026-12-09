## Tasks

- [x] 1.1 `feat(config): add --json output to config list and stack ls helpers` — Add `serde`/`serde_json` to `crates/holo-config/Cargo.toml`, add `--json` to `holo config list`, add JSON stack list writer in `crates/holo-config/src/cli.rs`, and wire `holo stack ls --json` in `crates/holo-docker/src/stacks.rs`.
- [x] 1.2 `feat(docker): add --json output to docker ls and docker ps` — Add `serde` to `crates/holo-docker/Cargo.toml` and support `--json` in `holo docker ls` (`lib.rs`) and `holo docker ps` (`ops.rs`).
- [x] 1.3 `feat(backup): add --json output to backup ls and backup show` — Support `--json` in `holo backup ls` (local, `--remote`, `--all`) and `holo backup show` (masking stored `holo env` values in rules and errors).
- [x] 1.4 `feat(system): add --json output to btrfs status, doctor, and plugin ls` — Add `serde`/`serde_json` to `crates/holo-system/Cargo.toml` and `serde` to `crates/holo-update/Cargo.toml`, and support `--json` in `holo system btrfs status`, `holo system doctor`, and `holo plugin ls`.
- [x] 1.5 `test(cli): add JSON output tests and documentation` — Add unit and end-to-end JSON parsing tests across `crates/holo/tests/{cli,backup,system,update}.rs`, update `docs/` and `openspec/specs/cli/spec.md`, and run `openspec validate --all --strict` and `mise run ci`.
