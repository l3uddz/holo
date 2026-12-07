# Preferences and key settings

How to set host preferences with `holo config` and secrets with `holo env`.

## Preferences: `holo config`

A preference is a host setting. holo passes each one to Docker Compose and
plugins as `HOLO_` and the key in uppercase, such as `data_dir` as
`HOLO_DATA_DIR`.

- List all: `holo config list`.
- Read one: `holo config get data_dir`.
- Set one: `holo config set public_domain example.com`.
- Reset one to its default: `holo config unset lan_ip`.

`holo config list` and the host facts of `holo agent` show every key.

Change a preference only when the user asks. Many change every stack:
`docker_network`, `tunnel_network`, `direct_network`, `data_dir`, `uid`, `gid`
and `autoheal_label` among them. `docker_network`, `tunnel_network` and
`direct_network` are per-stack prefixes and must all be distinct.

## Key settings: `holo env`

A key setting is a value that only the user has, such as a token. holo stores
it in `env.toml` (mode 0600) and passes it to Docker Compose and plugins.

1. Ask the user to run `holo env set <NAME>` in their own terminal. It asks
   for the value and does not show it.
2. If you must set it yourself, pass the value on stdin from a source the user
   gives you, so it stays out of the shell history and your output:

   ```sh
   printf '%s' "$VALUE" | holo env set API_KEY
   ```

3. Check that it exists: `holo env list`. It shows values masked.
4. Use it in a Compose file as `${API_KEY}`, or as
   `${API_KEY:?run holo env set API_KEY}` to stop with a hint when it is
   missing.
5. Remove one: `holo env unset <NAME>`.

Names use uppercase letters, digits and `_`. holo refuses a reserved name,
such as one that starts with `HOLO_`, and says why. A name applies to every
stack on the host.

## Never

- Never give a secret as an argument, as in `holo env set <NAME> <value>`.
  The shell history keeps it.
- Never run `holo env get <NAME>`, unless the user asks for that value. It
  prints the value in full.
- Never print, log, echo or commit a secret, and never write one in a
  Compose file, `.env` or `compose.local.yml`.
- Never print the output of `docker compose config`. It holds resolved
  secrets. Use `holo docker config <stack>`.

## Check

- A value set in the shell environment wins over the stored one for that
  run. `holo env list` marks such a value `(from the environment)`.

Details: https://l3uddz.github.io/holo/configuration.html
