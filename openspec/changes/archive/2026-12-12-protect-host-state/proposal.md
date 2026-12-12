# Proposal

## Why

A restore can remove the configuration that controls it. Deployment, backup and update can also act on incomplete information, and interrupting a command can leave a child running. Eight reproduced failures need focused fixes.

## What Changes

- Refuse an app restore that would move or remove live configuration, environment files, locks or the stop recovery journal. Show the same refusal in a dry run.
- Mask stored values in backup exclusion previews, verbose helper commands and errors for invalid patterns.
- Protect a managed plugin replaced after discovery, even while an earlier plugin downloads.
- Stop `holo docker config` and `up` on a broken link for an enabled service's required `compose.yml`, or when a generated ingress network would take over a stack network key.
- Use literal bind paths in mount convention warnings.
- Stop the Docker client when a user cancels a restart in `holo tui` or loses the terminal.
- Wait for plugins, `docker logs` and `docker exec` to handle terminal interrupts and return their exit status.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `restore` protects the live configuration during app replacement.
- `backup` keeps stored values out of exclusion diagnostics.
- `updates` covers plugin replacement during an earlier download.
- `stack-deployment` checks required links and treats escaped bind paths consistently.
- `service-ingress` prevents network key collisions.
- `terminal-ui` extends cancellation and shutdown to restarts.
- `cli` and `service-management` preserve child exit status on terminal interrupts.

## Impact

No GitHub issue. This change adds no commands, options, preferences, environment variables or generated file formats. Existing valid stacks deploy as before. A stack with a broken required link or a conflicting ingress key fails before deployment. The command pages explain how to repair the link or rename the key.

The fixes use existing workspace libraries. They leave backup formats, retention policy, DNS selection, plugin publication, template versions and the stack layout unchanged. They do not cancel work the Docker daemon has already accepted.
