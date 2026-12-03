## Why

Compose's error for a value with a broken `${`, `invalid interpolation format for <field>.`, prints the whole value on the next lines. holo passed those lines to stderr, so `holo docker override web --env 'TOKEN=<value>${'` showed the value it was given, even though the edit failed and holo restored the file. `holo docker config` and `up` showed it the same way. This change delivers GitHub issue #389.

## What Changes

- holo keeps the line with `invalid interpolation format for` and its field, adds that it hides the rest and that `$$` writes a literal `$`, and drops the later lines of that command, as it does for an env file error.

## Capabilities

### Modified Capabilities

- `stack-deployment`: secrets stay out of the output.
- `service-management`: override values stay out of logs.

## Non-goals

- Other Compose messages, which name a variable or print only the stack author's own `:?` text.

## Impact

Compose's interpolation error loses the value, and any later lines. No command, option, preference or generated file changes.
