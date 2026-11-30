# Design

## Context

`mounts::ensure` in `crates/holo-docker/src/mounts.rs` calls `fs::create_dir_all` for each missing bind-mount directory. `create_dir_all` creates directories with mode `0777`, and the umask narrows it. A default ACL on the parent replaces the umask. See proposal.md for why that is too open.

## Goals / Non-Goals

**Goals:** new directories are private to their owner and group, also with a loose umask, without breaking setgid or ACL inheritance.

**Non-Goals:** see proposal.md.

## Decisions

### 1. Mode at creation, not a `chmod` afterwards

`ensure` uses `std::fs::DirBuilder` with `recursive(true)` and `std::os::unix::fs::DirBuilderExt::mode(0o750)`. Every directory that `mkdir` makes, parents included, gets that mode from the kernel:

- the umask can only remove bits, so `077` gives `0700`;
- with a default ACL on the parent, the kernel copies its entries and limits them by the mode: the mask becomes at most `r-x`, and other users get nothing;
- a setgid parent still passes its setgid bit to the new directory.

Alternative: `create_dir_all`, then `chmod 0750` on each new directory. Rejected:
- it clears the setgid bit that the kernel passed on;
- it would need to know which parents it created;
- it widens the mode under a stricter umask;
- there is a short window in which the directory is open.

### 2. Only new directories

`ensure` keeps its rule that a path that exists is left alone. It still creates the directory of a file mount, and not the file. `data_dir` itself is never a bind source holo creates (`bind_sources` excludes it). If it is missing, `DirBuilder` creates it as a parent, so it also gets `0750`. That matches what holo creates for a service.

`DirBuilderExt` is Unix-only, as `holo-docker` already is (`rustix`, `socket.rs`).

### 3. Tests

- **Unit tests in `mounts.rs`:**
  - a new directory and its new parent have no permission bits for other users and no group write (`mode & 0o027 == 0`, which holds under any umask the test runs with);
  - an existing directory with mode `0755` keeps it;
  - a parent with the setgid bit passes it on.

  No unit test changes the umask, because the umask belongs to the whole test process and would affect other tests that run in parallel.
- **End-to-end test in `crates/holo/tests/cli.rs`:** runs `holo docker up` through `sh -c 'umask 002 && exec "$0" "$@"'`, so only that process gets the umask. It checks mode `0750` on the new directory `a` under the test's `data_dir`, and that a directory created beforehand with `0755` keeps its mode.

No secret is involved.

## Risks / Trade-offs

- [A setup that relied on group write in a new directory, such as a container that runs as another user in the directory's group] → It now gets read and enter only. holo's templates run as `uid`:`gid` and write as the owner. The README tells such a user to create the directory first, as the caddy template's next steps already say (`install -d -o <uid> -g <gid>`).
- [A default ACL that grants named users write] → The kernel masks that write in new directories. The README says so.

## Migration Plan

None.
