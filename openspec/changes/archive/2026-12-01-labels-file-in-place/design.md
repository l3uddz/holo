# Design

## Context

Compose can fail when a generated label refers to a removed service. Reading the generated labels can also make an autoheal label look like one the service set.

## Goals / Non-Goals

Keep the last labels file available during service listing. Keep ingress generation outside this change.

## Decisions

- In `holo-docker`, share the argument builder in `compose.rs` between the usual command and the variant that omits the labels file.
- In `deploy.rs`, use that variant for both listing attempts. Keep the existing warning or debug message on failure. Keep the captured Compose output private because it can hold secrets.
- In `labels.rs`, replace the file through the existing atomic write when the list has services. Remove the file when the list is empty or the listing fails. Keep the existing snapshot and restore path for a refused deployment.

## Risks / Trade-offs

holo writes `.compose.auto.yml` before it refreshes the labels. If holo stops in that window, the two files may describe different sets of services until the next successful generation.
