# Design

## Context

We ran v0.14.5 in a Linux pseudo-terminal (PTY). We closed its master and
traced holo on the main screen, with a fake Docker command running in the
Output pane, and at the Enter prompt after a command used the terminal.

| PTY setup | Main screen | Output pane command | Enter prompt |
| --- | --- | --- | --- |
| Controlling terminal | SIGHUP killed holo | SIGHUP killed holo. The command group survived. | SIGHUP killed holo |
| No controlling terminal | Repeated EOF reads | Repeated EOF reads. The command group survived. | Repeated EOF reads |

Without a controlling terminal, the kernel sent no SIGHUP. In all three
cases, the reads returned EOF. The trace showed no input EIO. Crossterm
spun inside its event read loop for the full observation window of 3.5
seconds. The screen normally wrote cursor and style codes even when its
contents stayed the same. After hangup, it never reached another draw,
even when the three-second refresh interval elapsed.

## Goals and scope

End the session within about a second on the main screen, in a dialog,
during an Output pane command, or while waiting for Enter. Preserve the job
control of a command that has the terminal.

## Decisions

- In `holo-tui/src/terminal.rs`, mark SIGHUP and SIGTERM with a signal flag.
  Check the flag and both terminal descriptors around each timed event poll.
  Use Crossterm's poll-based backend so a hangup during the poll can only
  delay the check until that poll ends. Set raw reads to return when no bytes
  are ready, so a partial key cannot block signal checks. Use the same
  input path at the Enter prompt.
- In `holo-tui/src/lib.rs`, let event and draw errors leave the session through
  the existing cleanup path. In `terminal.rs`, attempt each restoration step
  even if an earlier one fails. If showing the cursor fails, give the screen
  a writer that discards output. The screen retries on drop and prints to
  stderr on failure, which can panic when stderr is also gone.
- In `holo-tui/src/runner.rs`, stop an active pane command's process group with
  SIGKILL, as on the second Ctrl-C, and reap the pane child. This covers a
  command that ignores SIGINT.

The checks report terminal state and I/O errors. They never read or log
command output or stored values.
