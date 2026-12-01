## Context

`Deployment::generate` in `crates/holo-docker/src/deploy.rs` removes the ingress file, writes `compose.auto.yml`, and writes the labels file. The project check runs after it, because Compose resolves the project name from those files. `holo docker access` resolves the configuration, which also writes the ingress file, and checks it before it deploys.

## Decisions

- **`files::Snapshot`** in `crates/holo-docker/src/files.rs` reads a list of files, and records a missing file as missing. `restore` writes each file back with `write_atomic`, and removes each file that was missing.
- **Paths** come from the modules that own them: `compose::AUTO_FILE`, `labels::FILE` and `ingress::FILE`.
- **`Deployment::generated_files`** takes the snapshot. `up` and `down` take it before `generate`. `check_project_keeping` puts the files back when the project check refuses.
- **`access.rs`** takes the snapshot before its checks. It puts the files back when any of them fails, and then restores `compose.local.yml` as before.
- **`put_back`** logs a failure to restore as a warning and returns the original error.

## Risks / Trade-offs

- A refused run reads three small files more. They are generated YAML, written by holo.
- A user who edits a generated file during the run loses that edit on a refusal. These files are holo's own, and holo rewrites them on every run.
- No secret is involved: the files hold the generated Compose layers, never resolved values, and holo never prints them.
