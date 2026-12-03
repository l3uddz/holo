## 1. Refuse a folder holo cannot check

- [x] 1.1 Check the services strictly at the start of `up` and `config`, with one shared error text that `holo backup` also uses. An end-to-end test: `config` and `up` fail with no Compose command and the generated file unchanged, `down` runs.
- [x] 1.2 Update the spec, `docs/deploy.md` and `docs/upgrade-notes.md`, and finish with `mise run ci`.
