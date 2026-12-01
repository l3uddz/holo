## Context

`Deployment::generate` in `crates/holo-docker/src/deploy.rs` wrote the files and logged the line at once, unless the deployment was quiet.

## Decisions

- **`generate(announce)`:**
  - it returns the line;
  - with `announce`, it logs the line before the labels step, as before, so the order of `config`'s log stays the same;
  - without `announce`, it logs the line at debug level.
- **`announce`** logs the line as a finished step, or as a debug line when the deployment is quiet.
- **`up`:**
  - it passes the line to `prepare_host`;
  - `prepare_host` announces the line after `check_project_keeping` passes, or before its "skipping host checks" warning.
- **`down` and `resolved`** don't announce the line. `resolved` serves `holo docker access` and backups.

## Risks / Trade-offs

- On `up`, a warning from the labels step now comes before the generate line. The line is the same.
- No secret is involved.
