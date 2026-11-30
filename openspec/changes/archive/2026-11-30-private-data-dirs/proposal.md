# Proposal

## Why

`holo docker up` creates each missing bind-mount directory under `data_dir`. The new directory takes its mode from the umask. With the usual umask `022` or `002`, every user on the host can enter it and list it. A service then writes its own files there with its own modes. On the test host, Dockflare wrote `dockflare.key` and `dockflare_config.dat` with mode 0664. These two files together give the Cloudflare API token, and any local user could read them (#25). A program that installs holo for someone else must get a safe default without tuning it.

## What Changes

- When holo creates a missing bind-mount directory under `data_dir`, it creates each directory with mode `0750`. That includes parent directories it has to create, such as `/opt/app` for `/opt/app/config`. Other users can then neither enter nor list it.
- The mode is applied when the directory is made, so a stricter umask, such as `077`, can only make it stricter, never wider. A default ACL on the parent still gives the new directory its entries. The kernel limits them to the mode: at most read and enter for the group class, nothing for other users.
- A setgid bit on the parent is still passed on to the new directory, as the kernel does today.
- holo never changes a path that already exists, as today. So nothing changes on existing hosts. The README says how to tighten an existing directory: `chmod 750 <data_dir>/<name>`.
- holo does not change `data_dir` itself.

No new command, option or preference. No generated file changes.

Existing stacks deploy the same way. Only directories that `up` creates from now on get the new mode. A service that writes its data as the directory's owner, as holo's templates do with `uid` set to the user who runs holo, keeps working. A container that relied on writing to a new directory as "other" (neither the owner nor its group) would now be refused. Such a container could not write there before either, because the old default was 0755 or 0775. No migration is needed.

Non-goals:

- Changing the mode or owner of existing directories, or of `data_dir`.
- Changing the owner of new directories. They stay owned by the user who runs holo.
- The modes of files that a service writes inside its directory.
- A preference for the mode.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`: a new requirement "Private data directories" says that holo creates missing bind-mount directories with mode 0750.

## Impact

- Code: `crates/holo-docker/src/mounts.rs` (`ensure`).
- Tests: unit tests in `mounts.rs`, and an end-to-end test in `crates/holo/tests/cli.rs` that runs `holo docker up` with umask `002`.
- README: the "Bind mounts" note and the hint for existing directories.
- Dependencies: none.
- Issue: delivers #25.
