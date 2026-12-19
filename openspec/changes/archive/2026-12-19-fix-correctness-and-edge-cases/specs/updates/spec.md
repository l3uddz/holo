# Spec Delta

## ADDED Requirements

### Requirement: Multi-member gzip and early checksum fetch

holo SHALL accept multi-member gzip release archives (concatenated gzip streams) when unpacking updates, and SHALL download and parse `SHA256SUMS` before downloading the release archive so releases missing a matching checksum fail fast without fetching the archive.

#### Scenario: Multi-member gzip release archive

- **GIVEN** a valid release archive compressed as a multi-member gzip stream matching its `SHA256SUMS` entry
- **WHEN** the user runs `holo update`
- **THEN** holo verifies the checksum, extracts the binary from the full stream, and completes the update

#### Scenario: Missing SHA256SUMS line skips archive download

- **GIVEN** a release's `SHA256SUMS` has no entry for the target archive
- **WHEN** the user runs `holo update`
- **THEN** holo fails immediately without downloading the release archive

## MODIFIED Requirements

### Requirement: Rate limit in the template step

After a rate limit in the template step, `holo update` SHALL send no more network requests, continue using repositories already cached in this run, log that error once, and fail the remaining files from uncached repositories. It SHALL still check the files from built-in templates, finish the command, and exit with 1.

#### Scenario: Rate limit in a check

- **GIVEN** `media/plex` comes from `l3uddz/holo-templates`, for which the API answers 429, and `infra/caddy` is up to date
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the rows `infra/caddy  caddy <version>  up to date` and `media/plex  failed`, stderr has one error about the rate limit, and holo exits with 1

#### Scenario: Cached repository keeps serving after another repository hits a rate limit

- **GIVEN** repo A was already fetched and cached during `holo update --check`, repo B then answers 429, and a later service also comes from repo A
- **WHEN** `holo update --check` continues through the remaining services
- **THEN** the later service from repo A still checks from the cache while repo B reports failed
