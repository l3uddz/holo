# Design

## Context

The editor runs through `sh` in holo's foreground process group. That
lets the editor read the terminal and receive its signals. The terminal
can also send those signals to holo while it waits.

## Goals / Non-Goals

**Goals:** Keep holo alive through the editor wait, clean up the unchanged
skeleton after a hangup or termination, and restore default signal
handling before validation.

**Non-Goals:** Changes to editor command syntax, terminal job control, or
the way holo checks whether the override has changed.

## Decisions

- Keep signal handling in `holo-docker`'s `overrides.rs`. Use
  `signal-hook` conditional defaults as the TUI does. Enable the default
  actions outside the editor wait, including when the wait fails.
- Record SIGHUP and SIGTERM in separate flags. Check the flags while
  waiting for the shell and use `rustix` to send SIGTERM to that child if
  holo receives one. A terminal hangup already reaches the foreground
  group.
- Return a signal error through the existing cleanup path. The error
  names the signal and omits the editor command and override contents.

## Risks / Trade-offs

A signal can arrive before the shell starts or just as it exits. Install
the handlers before spawning the shell and check the flags again when
the wait ends. Check for child exit before forwarding to avoid signalling
a reaped child. A short wait between checks bounds the wait overhead.
