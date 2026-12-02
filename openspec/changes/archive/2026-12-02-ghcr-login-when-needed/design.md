## Context

`up` reads the resolved configuration (`docker compose … config --format json`) during the host checks, before the login. The login step resolves the credentials and runs `docker login ghcr.io` whenever a token is set.

## Decisions

- **Where the check lives.** `crates/holo-docker/src/ghcr.rs` gets a pure function that says whether a resolved configuration needs the login. `deploy.rs` calls it with the configuration that `prepare_host` already read, so no extra `docker` command runs.
- **What counts.** A service whose `image` starts with `ghcr.io/` (the host compared without regard to case), or a service with a `build` key. A Dockerfile may start `FROM ghcr.io/…`, and holo does not read Dockerfiles, so a build counts.
- **Order.** The image check runs before the credentials. A stack without ghcr.io images then never fails on a token without a known user.
- **Unknown configuration.** When holo could not read the configuration, it does not know the images. It keeps the old behaviour and logs in when a token is set.
- **Message.** A skipped login is a note, like the other skipped steps: `no image from ghcr.io; skipping GHCR login`.

## Secrets

Nothing new reaches the output. The check reads only image names and the presence of `build`. The token still travels on stdin, and the user still shows masked.
