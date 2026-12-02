## 1. GHCR login only when needed

- [x] 1.1 Commit as `fix(docker): log in to ghcr.io only when a stack needs it`. Add the check to `ghcr.rs` with unit tests, call it from the login step of `up`, give the fake `docker` of `crates/holo/tests/cli.rs` a ghcr.io image with an override, add end-to-end tests for a stack without ghcr.io images and for an unreadable configuration, update `docs/deploy.md` and the spec, and finish with `mise run ci`.
