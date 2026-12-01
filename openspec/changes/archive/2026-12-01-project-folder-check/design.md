## Context

#55: two users on one host, each with a stack folder `media`, share the Compose project `media` on the one Docker daemon. `up -d --remove-orphans` from one folder removes the other folder's containers, and `down` stops them. Compose writes each container's folder in the label `com.docker.compose.project.working_dir`. Fable settled the open questions for the maintainer.

## Goals / Non-Goals

**Goals:**
- `up` and `down` never change another folder's containers of the same project.
- The guard can never block a stack forever: each state it refuses has a fix the user can make.

**Non-Goals:** see the proposal.

## Decisions

### D1 Refuse, with no override

A warning just before Compose removes another user's containers helps nobody. holo fails for the stack and says what to do.

### D2 What the check reads

The project name comes from the resolved configuration (`name`), as the image step reads it. Then holo runs one command, with the environment of `docker compose`:

```text
docker ps -a --no-trunc --filter label=com.docker.compose.project=<project> --format '{{.ID}} {{.Label "com.docker.compose.project.working_dir"}}'
```

- One command means that no container can vanish between a `ps` and an `inspect`.
- Each line is read loosely: the first word is the ID, and the rest of the line is the label. The label may hold spaces, and it may be empty.

### D3 The rule for "another folder"

One pure function takes the label and the result of resolving it (`io::Result<PathBuf>`), so tests can inject errors. It matches on `io::ErrorKind`. The stack folder is made canonical too.

| Label | Result |
|---|---|
| No label | not another folder |
| Resolves to the stack folder, or a folder inside it | ours |
| Resolves to any other folder | another folder |
| `NotFound` or `NotADirectory`: the folder is gone | not another folder; `debug!` only |
| Any other error, such as permission denied | another folder |

`.ok()`, `exists()` and `is_dir()` would read another user's unreadable home folder as "gone", and that is the main case on a shared host. The image step's old check erred the other way: it blocked a moved stack's cleanup forever.

### D4 Where the check runs

- **`up`:** in the host checks, right after holo reads the configuration. That is before the default network check, the ingress file, the bind-mount paths, the network, any Cloudflare request, the login and the pull.
- **`down`:** after the files are generated, and before the DNS session and `compose down`.
- **`holo docker access`:** in `deploy`, after the resolved labels pass and before `up`. A failure there takes the "holo started nothing" path, which restores `compose.local.yml`. After a failed `up`, holo stops the service's containers by their project label, which would stop the other folder's container. `up` runs the check again; that costs one `docker ps`.

`holo docker config` and the quiet view of `holo backup` don't run the check.

### D5 On a clash

The error names the project and the other folder:

- **Most stacks:**
  - give this stack another folder name: `holo stack rm <name>`, move the folder, then `holo stack add <new path>`;
  - or set `name:` in the stack's `compose.yml`;
  - if the other folder is an old copy of this stack, run `docker compose -p <project> down` first.
- **`infra`:**
  - the host-wide services run once per host, so only one user keeps an infra stack;
  - unregister this one with `holo stack rm infra`, or use the old-copy step;
  - a rename doesn't help, because the template containers and networks have fixed names.

### D6 When the check can't run

- `docker ps` fails: `up` or `down` fails. Docker is unreachable, so the next step would fail too.
- `up` can't read the configuration, or it names no project: holo skips the check under the existing "skipping host checks" warning, with the other host checks.
- `down` in the same case: one `warn!`, then `compose down` runs and shows Compose's own error.

### D7 The image step drops its own folder check

Every `up` that reaches the image step has passed the new check with the same project name and configuration. The image step's listing no longer reads the folder label. This leaves one rule in one place.

### D8 Ownership

- `crates/holo-docker/src/project.rs` owns the check: the `docker ps` command, the line parser, the rule of D3, and the message of D5.
- `deploy.rs` calls it from `prepare_host` on `up` and from `down`, and gives `access.rs` a method to call it.
- Each function stays below a cognitive complexity of 10. The error is an `anyhow` error. The check reads no secret: the folder label and the project name are not secret, and `docker compose config` output is still never shown.

## Why it can't get stuck

| State | Result |
|---|---|
| The stack's own containers, or plain `docker compose` from the stack folder | continue |
| Plain Compose on one service file (`-f plex/compose.yml -p media`) | continue |
| The stack folder moved, and the old path is gone | continue |
| The stack is reached through a link | continue |
| A container with the project label and no folder label | continue |
| Another user's folder, readable or not | refuse |
| An old copy of the stack still on disk | refuse; `docker compose -p <p> down` or removing the copy fixes it |
| Two stacks with the same `name:` | refuse |

## Risks / Trade-offs

- `down` gains one `config --format json` call, and `up` and `down` each gain one `docker ps`.
- A user who can't read the other folder sees its path from the label only; that is enough to find its owner.
