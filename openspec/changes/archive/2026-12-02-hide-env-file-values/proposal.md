## Why

When a stack's `.env` or a service `env_file` has a malformed line, Docker Compose's error quotes the value, for example `failed to read /srv/app/.env: line 2: unterminated quoted value <value>`. `holo docker up`, `down` and `config` forwarded that line as it was, so a secret could reach the terminal or a log file. holo's own `.env` reader already never shows a line. This change delivers GitHub issue #346.

## What Changes

- When holo forwards Docker output, a line with `failed to read ` keeps the file and the `line N` part, and holo replaces the rest with `(holo hides the rest: it can quote a value)`. Other lines stay as they are.

## Capabilities

### Modified Capabilities

- `stack-deployment`: secrets stay out of the output.

## Non-goals

- Rewriting other Compose diagnostics.

## Impact

Display only. A deploy that failed before still fails, with the same exit code.
