# Design

## Context

The final Compose files live beside the stack's optional base file. Compose uses that directory for the project and for relative paths in its first file.

## Decisions

- In `holo-docker`, `compose.rs` builds every Compose file list. The first resolution omits the old ingress file, so earlier route labels and networks stay out of planning. Later commands pass the ingress file if this run wrote it.
- `deploy.rs` removes ingress after `compose down` returns. This preserves the usual end state and keeps the old file through a possible interruption. A project refusal restores the snapshot.
- Stage the new auto file beside the final file under `.compose.auto.next.yml`. After listing, publish the labels first so labels for a removed service are gone before the new auto file takes effect. Keep these operations adjacent. If the final rename fails, restore the previous labels. Include the staging name in the refusal snapshot.
- Continue to capture Compose resolution and service listing privately. Generated files use service names, network settings, and route metadata.

## Limits

Publishing still takes two file operations. #156 covers signal handling in that interval. A killed process can leave a staged file. The next generation refreshes it before listing. Runs against the same stack still share its generated files.
