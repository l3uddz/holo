# Tasks

## 1. Add per-stack advisory lock (`feat(docker): lock stacks during up, down and config`)

- [x] 1.1 Create `crates/holo-docker/src/lock.rs` with `StackLock::take(config, name)` and `StackLockHeld`, creating `<config_dir>/locks` (mode `0700`) and `stack-<name>.lock` (mode `0600`, `O_NOFOLLOW | O_CLOEXEC`) via `holo_sys::lock`, with unit tests covering mode `0600`, contention, release, invalid stack names, and symbolic links.
- [x] 1.2 Acquire `StackLock::take` before running `docker_gid` or writing generated files in `Deployment::up`, `Deployment::down`, and `Deployment::config` (leaving `resolved_for_backup` lock-free), and verify existing unit tests in `holo-docker` pass.
- [x] 1.3 Add end-to-end tests in `crates/holo/tests/cli.rs` verifying: a held lock fails `up`, `down`, and `config` with the exact error and runs no `docker` command or file write; a held lock on stack `media` does not block `config` on stack `apps`; the lock file is created with mode `0600` outside the stack directory; a symbolic link at the lock path fails safely.

## 2. Docs and verification (`docs(docker): document per-stack deployment locks`)

- [x] 2.1 Update `docs/deploy.md` to explain that `up`, `down`, and `config` lock one stack at a time, and update `AGENTS.md` to add `lock.rs` to the `holo-docker` layout.
- [x] 2.2 Sync the delta spec into `openspec/specs/stack-deployment/spec.md` and run `openspec validate --all --strict`.
- [x] 2.3 Run `mise run ci`.
