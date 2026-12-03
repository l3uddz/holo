## Why

#346 hid the rest of a forwarded line that starts with `failed to read `. Compose's `required variable X is missing a value: <message>` error can expand a value of several lines into the message, so the later lines of the value still printed. This change delivers GitHub issue #353.

## What Changes

- After a forwarded line that starts with `failed to read `, holo drops every later line of that Docker command. That line is Compose's fatal load error and its last output. The exit status and holo's error stay.

## Capabilities

### Modified Capabilities

- `stack-deployment`: secrets stay out of the output.

## Non-goals

- Hiding Compose's `error while interpolating` message, which shows the user's own `:?` text.

## Impact

Display only. No command, exit code or generated file changes.
