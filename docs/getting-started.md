# Getting started

## Logging

Logs go to stderr at `info` by default, with a line for each step. `-v` adds
debug output (every command holo runs), `-vv` adds trace output (exported
variables), and `-q` shows warnings and errors only. Command output such as
`holo docker ls` goes to stdout. Trace output masks the value of every
variable that is not a `HOLO_*` preference.

At the default level and with `-q`, each line starts with an icon: `→` a step
that starts, `✓` a step that finished, `·` a note, `!` a warning and `✗` an
error. The output of `docker` appears live under the step that ran it,
indented by four spaces, as plain lines:

```text
→ ensuring bind-mount paths under /opt exist
    created /opt/redis
✓ bind-mount paths ready: 1 created, 0 existed
→ pulling images
     Image redis:alpine Pulled
→ starting containers
     Container stack-redis-1 Started
→ removing images the stack replaced
    removed image 73aaf090f3d8
✓ removed 1 replaced image(s)
✓ stack is up
```

The icons are coloured only when stderr is a terminal and `NO_COLOR` is not
set. `-v` and `-vv` show timestamps, targets and level names instead of icons.
