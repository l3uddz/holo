# Plugins

This page helps you run, install, and publish plugins. For other terms, see
[Words holo uses](README.md#words-holo-uses).

A plugin is a separate program named `holo-<name>`. It adds the command
`holo <name>` to holo, as `git` and `cargo` do with their subcommands. You
can write a plugin in any language.

## Run a plugin

```sh
holo <name> [args...]
```

If `<name>` is not a built-in command, holo runs `holo-<name> [args...]`.
The built-in commands are `agent`, `backup`, `config`, `docker`, `env`, `help`,
`plugin`, `restore`, `stack`, `system`, `tui`, and `update`.
holo looks for the plugin in two places:

1. A plugin that you installed with `holo plugin add`.
2. If there is none, `holo-<name>` on `PATH`.

Plugin names can contain only ASCII letters, digits, `-`, and `_`.

If you press `Ctrl-C` or `Ctrl-\`, holo waits for the plugin to finish handling
the signal. holo returns the plugin's exit code. If a signal kills the plugin,
holo returns 128 plus the signal number.

If holo can't read the signal settings from `/proc/self/status`, it keeps
the shell's settings for both signals. An interrupt can then end holo
before the plugin finishes.

A plugin gets the environment of holo, plus:

- The `HOLO_*` preferences. See [Configuration](configuration.md#preferences).
- The key settings that you stored with `holo env`.
- `HOLO_LOG`: the log level of holo (`off`, `error`, `warn`, `info`, `debug`,
  or `trace`).

## Install a plugin: `holo plugin`

```sh
holo plugin add health example/holo-health   # install the latest release
holo plugin ls                               # name, repository and version
holo plugin rm health
```

holo keeps installed plugins in `~/.local/share/holo/plugins`. If
`$XDG_DATA_HOME` is set, holo uses it instead of `~/.local/share`. Each
plugin is a folder that holds its binary and a `release.toml` with the
repository and version that it came from. `holo update` keeps these plugins
up to date. See [Updating holo](updating.md).

## Publish a plugin

A plugin repository must publish releases in the same format as holo:

- A tag `vMAJOR.MINOR.PATCH`.
- An asset `holo-<name>-x86_64-unknown-linux-musl.tar.gz` that holds the
  binary `holo-<name>` at its top level.
- An asset `SHA256SUMS` with a `<sha256>  <asset name>` line for that
  archive.

The asset names must carry no version, so that holo always finds the latest
release.

## If something goes wrong

If the folder of a plugin is damaged, `holo plugin ls` lists the plugin as
`broken`. `holo <name>` and `holo update` then fail for it, and do not run
another program of the same name. Run `holo plugin rm <name>`. Then run
`holo plugin add` again.

If `holo plugin add` reports that the plugin is already installed, an entry
with that name exists in the plugins folder. An empty folder with the same
name also counts. If holo cannot inspect the path or rename the new folder
into place, it reports the path and the cause. `holo plugin rm` validates the
plugin name first and reports filesystem errors when it cannot inspect the
plugins folder.

If `holo plugin add` or `holo plugin rm` reports that another command holds
the backup lock, wait until that command finishes. Then try again. You can
still run `holo plugin ls`.
