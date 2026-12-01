## Why

GitHub issue #156 reports that an interrupted Docker deployment command exits without naming the signal. If holo handles the signal, it must also stop the current Docker command and avoid treating the interruption as a failure that clears generated files.

## What Changes

- Report SIGINT, SIGTERM and SIGHUP during `holo docker up`, `down` and `config`.
- Stop the active Docker command and preserve the interrupted stack's generated files.
- Keep the existing options, preferences and generated file names. Existing stacks deploy the same way on success.
- Backup, restore and other Docker subcommands keep their own signal handling.

## Capabilities

### Modified Capabilities

- `stack-deployment` covers interruption, exit status and cleanup.
- `terminal-ui` keeps the ability to stop a Docker deployment at once.

## Impact

The Docker deployment crate handles interruption. The binary prints the error and returns the signal's exit status.
