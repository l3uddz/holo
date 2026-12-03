## 1. Checks

- [x] 1.1 Add `conventions.rs` with the four checks, the `holo.check.<check>` labels and the managed-template skip, with unit tests.
- [x] 1.2 Read the configuration without interpolation in `config` and `up`, and warn after the resolved configuration is read.

## 2. Tests, docs and checks

- [x] 2.1 End-to-end test of the warnings on `holo docker config`, with no secret value in the output; update the tests that list the Docker calls.
- [x] 2.2 Document the conventions in `docs/services.md` and `docs/deploy.md`, and finish with `mise run ci`.
