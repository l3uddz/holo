# Plugins

## Plugins

`holo <name> [args...]` runs `holo-<name> [args...]` when `<name>` is not a
built-in command, like `git` and `cargo` subcommands. holo looks for the
plugin in two places:

1. A plugin installed with `holo plugin add`.
2. Otherwise, `holo-<name>` on `PATH`.

Plugins can be written in any language. They inherit the environment plus:

- the `HOLO_*` preferences listed above, and
- `HOLO_LOG`: holo's log level (`off`, `error`, `warn`, `info`, `debug` or `trace`).

holo exits with the plugin's exit code. Plugin names may contain only ASCII
letters, digits, `-` and `_`.

### Installing plugins: `holo plugin`

```sh
holo plugin add health example/holo-health   # install the latest release
holo plugin ls                               # name, repository and version
holo plugin rm health
```

holo keeps installed plugins in `~/.local/share/holo/plugins` (`$XDG_DATA_HOME` is honoured). Each plugin is a directory that holds its binary and a `release.toml` with the repository and version it came from. `holo update` keeps these plugins current.

If a plugin's directory is damaged, `holo plugin ls` lists the plugin as `broken`. `holo <name>` and `holo update` then fail for it, rather than run another program of the same name. Run `holo plugin rm <name>`, then `holo plugin add` again.

A plugin repository must publish releases in the same format as holo itself:
- a tag `vMAJOR.MINOR.PATCH`;
- an asset `holo-<name>-x86_64-unknown-linux-musl.tar.gz` that holds the binary `holo-<name>` at its top level;
- an asset `SHA256SUMS` with a `<sha256>  <asset name>` line for that archive.

The asset names must carry no version, so that the latest release is always found.
