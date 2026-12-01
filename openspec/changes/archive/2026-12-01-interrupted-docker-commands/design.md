## Context

Docker steps run in sequence. Several steps continue after a normal Docker failure. Backup also uses the deployment code to read Compose files and already owns its signals.

## Goals / Non-Goals

Handle the three direct Docker deployment commands and preserve the interrupted stack's files. Keep signal ownership for backup and restore. Leave other Docker commands, including `access`, outside this scope.

## Decisions

- The `holo-docker` CLI opens the signal scope. Its `interrupt` module records each delivered signal through a signal-safe socket. A worker handles signals while Docker output or another blocking operation holds the command thread. The command thread also checks for pending signals at safe points.
- The `exec` module starts each subprocess in its own process group. The terminal sends Ctrl-C to holo's foreground group. Holo sends the first signal once to the subprocess group, which also covers signals sent to holo's PID. The subprocess keeps its normal signal handling. Holo waits for it to finish and reaps it. On a second signal, the worker kills the active subprocess group and exits immediately.
- `deploy` checks the signal before starting later steps or taking a failure path. If the current stack is interrupted, it restores its generated files. It checks for signals after both file publications so a first signal cannot split them. The staged file is removed when the listing scope ends.
- The `holo` binary prints a typed interruption error and returns its exit code. Child output keeps the existing rules. Resolved Compose output stays private, and login credentials stay on stdin.

- The `holo-tui` runner sends a second catchable signal to a Docker deployment instead of SIGKILL. When the screen closes, it sends two different signals. This lets the deployment stop its separate Docker group even when the Docker command ignores the first signal.

## Risks / Trade-offs

Holo may wait for a Docker step or an in-flight HTTP request to finish. A second signal skips normal cleanup. The Docker process group bounds cleanup to processes that stay in that group. Holo cannot undo a Docker or DNS operation that already reached its server.
