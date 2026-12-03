## Why

clap still printed an argument of `holo env set` in one kind of error: a value attached to a global flag. `holo env set TOKEN --help=<value>` or `--verbose=<value>` exited 2 with `unexpected value '<value>'`. The stack-env spec says no error repeats an argument of `env set`. This change delivers GitHub issue #391.

## What Changes

- When clap cannot parse `holo env set`, holo prints a fixed error that names no argument: put a value that starts with `-` after `--`, or leave the value out to give it on stdin. It exits 2, as clap does. Help, version and the errors of every other command stay as clap prints them.

## Capabilities

### Modified Capabilities

- `stack-env`: store a variable.

## Non-goals

- A value that is exactly a global flag, such as `-v` or `--help`, which still acts as that flag.

## Impact

One error text of `holo env set` changes. No command, option, preference or file changes.
