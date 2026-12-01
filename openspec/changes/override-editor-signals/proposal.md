# Proposal

## Why

A terminal hangup can end holo before it removes a new, unsaved local
override. Ctrl-C and Ctrl-\ can also end holo while the editor is still
open. This change delivers GitHub issue #135.

## What Changes

- While the editor is open, holo lets the editor handle Ctrl-C and Ctrl-\.
- If the session is interrupted by a hangup or termination signal, holo
  waits for the editor, removes an unchanged skeleton it created, and
  reports the signal. It keeps saved edits and skips validation.
- The signal handling applies to the editor form of `holo docker override`.
  It adds no flags, preferences, or generated file types.

## Capabilities

### Modified Capabilities

- `service-management` covers signals during a local override edit.

## Impact

The change affects the lifetime of `compose.local.yml` during an interrupted
edit. Existing stacks deploy as before and need no migration. The editor
selection and the flag-based edit flow are outside this change.
