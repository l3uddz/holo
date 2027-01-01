# holo

holo is a command-line tool, written in Rust, that helps you manage Docker Compose stacks on a Linux host. You can extend it with plugins.

```sh
holo config set public_domain example.com   # host preferences
holo env set TUNNEL_TOKEN                   # a key setting, asked for without echo
holo stack new media                        # create ~/holo/media and register it
holo docker new whoami --image traefik/whoami:v1.10 --public 80   # add a service
holo docker up media                        # deploy one stack
holo docker up                              # deploy every registered stack
holo tui                                    # view stacks in a terminal
holo backup create                          # save the configuration, stacks and app data
holo backup verify                          # check the backup repository
holo system btrfs status                    # see how the btrfs filesystem of data_dir uses its space
holo update                                 # update holo, its plugins and templates
holo plugin add health example/holo-health  # install a plugin from its releases
holo <name> ...                             # runs the holo-<name> plugin
```

## Install

Each release publishes a static x86_64 Linux binary and its checksum file, `SHA256SUMS`. Download both, check the archive and install the binary into `~/.local/bin`:

```sh
cd "$(mktemp -d)"
base=https://github.com/l3uddz/holo/releases/latest/download
curl -fsSLO "$base/holo-x86_64-unknown-linux-musl.tar.gz"
curl -fsSLO "$base/SHA256SUMS"
sha256sum -c SHA256SUMS
tar -xzf holo-x86_64-unknown-linux-musl.tar.gz holo
install -D -m 0755 holo ~/.local/bin/holo
holo --version
```

Keep holo in a folder that your user can write to, so that `holo update` can replace it. [Getting started](https://l3uddz.github.io/holo/getting-started.html#install-holo) has the details.

To install from source, run `cargo install --git https://github.com/l3uddz/holo --locked holo`, or run `mise run install` from a checkout.

## Documentation

The [documentation site](https://l3uddz.github.io/holo/) explains each task
in plain English and lists the words holo uses.

- [Set up a host](docs/host-setup.md): prepare a new Debian or Ubuntu server for holo, with a btrfs `/opt` and BBR congestion control.
- [Getting started](docs/getting-started.md): install holo, create a first stack and service, and deploy it.
- [Configuration](docs/configuration.md): set host preferences with `holo config`, and store key settings with `holo env`.
- [Stacks](docs/stacks.md): create, register, enable, and disable stacks, and use the infra stack.
- [Deploying stacks](docs/deploy.md): use `holo docker up`, `down`, `config`, and `ls`, and learn what `up` does.
- [Services](docs/services.md): add a service, change it on one host, and keep managed template files up to date.
- [Community templates](docs/templates.md): create a service from a community template, change its answers, and publish your own templates.
- [Networks](docs/networks.md): understand per-stack network isolation and connect services across stacks with `holo.networks`.
- [Routes](docs/routes.md): reach a service through the tunnel or through Caddy.
- [Dockflare](docs/dockflare.md): set up the tunnel, reach its UI, and keep that UI safe.
- [Caddy](docs/caddy.md): set up direct routes, manage their DNS records, and learn what they expose.
- [Autoheal](docs/autoheal.md): restart containers whose healthcheck fails.
- [Terminal UI](docs/tui.md): see stacks and run holo commands on one screen with `holo tui`.
- [Coding agents](docs/agents.md): let a coding agent change your stacks, with the rules from `holo agent`.
- [Backup and restore](docs/backup.md): back up a host, check that a backup is intact, and restore it.
- [Updating holo](docs/updating.md): update holo, its plugins, and its template files.
- [Upgrade notes](docs/upgrade-notes.md): move an older host or service to the current version.
- [Plugins](docs/plugins.md): run, install, and publish plugins.

## Roadmap

- `holo server up`: host maintenance such as package updates.

## Development

Run `mise run setup` once per clone to install the pinned Rust toolchain (including `llvm-tools`) and configure the local `.githooks/pre-push` hook.

[mise.toml](mise.toml) defines the development tasks, and CI runs the same ones:

```sh
mise run setup          # configure .githooks and install the pinned toolchain
mise run check          # fmt, clippy, proptest:audit, doc, docs, typos, links, actionlint
mise run test           # unit, property, integration, and enforcement script tests
mise run proptest:diff  # check that changed production code is covered by property tests
mise run proptest       # run the full property-test suite
mise run mutants        # mutation tests on changes against origin/main
mise run deny           # advisories, licenses, bans, sources
mise run msrv           # build on the minimum supported Rust version
mise run build-musl     # build the static release target
mise run ci             # all of the above (except setup, proptest alone, and mutants)
mise run dist           # release archive and SHA256SUMS in dist/
```

Every added or modified executable production line must be covered by a `proptest_*` property test (`mise run proptest:diff`, enforced in the `pre-push` hook and PR CI) and kill all mutants (`mise run mutants`, enforced in [mutants.yml](.github/workflows/mutants.yml)). Proptest generates 256 cases per property by default and shrinks failures to a small example. The CI test job uses its GitHub Actions run ID as the seed. To replay a failure, replace `12345` in `PROPTEST_RNG_SEED=12345 mise run proptest` with that ID. Set `PROPTEST_CASES` to explore more inputs. Strictly for non-property-testable wiring or untestable OS/error paths, annotate the line, block, or function with `//noprop: <reason>`.

`mise run mutants` runs `cargo-mutants` in two passes on code changed against `origin/main`. The first pass runs each affected crate's unit tests, including its properties. By default, the baseline and every mutant get the same 32 cases per property (seed 42). The second pass runs mapped integration tests for surviving mutants. Run `mise run mutants:pkg <crate>` to test one crate in full. The [mutants.yml](.github/workflows/mutants.yml) workflow runs `mise run mutants` on pull requests. Every exclusion in `.cargo/mutants.toml` requires an adjacent `# <reason>` comment.

`mise run test:docker` runs the tests in `crates/holo/tests/docker_real.rs` against a real Docker daemon (background service). It creates and removes containers, images, and networks on that host. For that reason, only the [docker.yml](.github/workflows/docker.yml) workflow runs it on throwaway CI runners.

`build-musl` and `dist` need a C compiler for musl, because `ring` compiles C code. On Debian or Ubuntu, install it with `sudo apt-get install musl-tools`.

To release a new version, set the new `version` under `[workspace.package]` in `Cargo.toml` in a pull request. After the pull request merges, tag that commit on `main` as `v<version>`. Then push the tag. [release.yml](.github/workflows/release.yml) checks that the tag matches the version, and runs `mise run ci` and `mise run dist`. It then publishes the archive and `SHA256SUMS` as a GitHub Release.

`holo update` rewrites a managed template file only when its template version is newer. When you change a file in `crates/holo-templates/src/templates/`, raise its version in `Template::version`. Also update the pinned hash in the `template_versions_match_their_text` test. That test fails with a message that reminds you. The new version must keep existing services working. Preserve their data in `data_dir`, their `compose.local.yml` overrides, and the names that other services use to reach them.

See [AGENTS.md](AGENTS.md) for the architecture and contribution rules.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
