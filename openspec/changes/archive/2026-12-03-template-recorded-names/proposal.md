## Why

The name check of `holo docker new` derived a template service's Compose service names from its folder. The file's names follow the service name that its `# holo-template:` header records, which `holo update` also uses. After a template service's folder was renamed by hand, the check reserved the wrong names: a new service could take a name the file still defines, and Compose merged the two without a word. This change delivers GitHub issue #406.

## What Changes

- For a template service, the check also reserves the name its header records and that name's helper names, beside the folder's. The messages name the folder.

## Capabilities

### Modified Capabilities

- `service-management`: create a service from an image.

## Non-goals

- Reading Compose service names from files the user writes.

## Impact

`holo docker new` refuses a few more names after a renamed template folder. Nothing else changes.
