## Why

clap printed the arguments of `holo env set` in its errors. `holo env set EXAMPLE --example-value` exited 2 and printed the whole value in the error and the usage hint. An unquoted value with a space printed its second word, and a misplaced value in the name position, such as `holo env set --secretvalue`, printed that value. Values are secrets. This change delivers GitHub issue #385.

## What Changes

- A name or a value of `holo env set` may start with `-`. A value that does is stored, and a name that does fails the name rule, which never repeats the name.
- `holo env set` refuses a second value with `holo env set takes one value; quote a value that holds spaces`, and shows neither value.

## Capabilities

### Modified Capabilities

- `stack-env`: store a variable.

## Non-goals

- Values that are exactly a global flag of holo, such as `-v` or `--help`. `--` before the value, or stdin, stores them.

## Impact

`holo env set NAME --value` now stores the value instead of failing. No other command, option, preference or file changes.
