# Spec Delta

## MODIFIED Requirements

### Requirement: Config archive

`holo.tar.zst` SHALL hold the config file, `env.toml` when it exists, and the files of every registered stack, including `.env`, `.holo-stack`, `.disabled` and `compose.local.yml`, and SHALL exclude the generated `.compose.auto*.yml` files and their former names `compose.auto*.yml`. holo SHALL write it first, as the user. holo SHALL skip a stack file that the user can't read with a warning that names it, and list it in the manifest.

#### Scenario: Unreadable stack file

- **GIVEN** a file in a stack folder that the user can't read
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names the file, leaves it out of `holo.tar.zst`, lists it in the manifest, and finishes the run
