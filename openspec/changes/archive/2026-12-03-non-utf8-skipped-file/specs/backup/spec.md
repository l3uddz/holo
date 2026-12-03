## MODIFIED Requirements

### Requirement: Config archive

`holo.tar.zst` SHALL hold the config file, `env.toml` when it exists, and the files of every registered stack, including `.env`, `.holo-stack`, `.disabled` and `compose.local.yml`, and SHALL exclude the generated `.compose.auto*.yml` files and their former names `compose.auto*.yml` in the stack root. holo SHALL write it first, as the user. holo SHALL skip a stack file that the user can't read with a warning that names it, and list it in the manifest.

#### Scenario: Unreadable stack file

- **GIVEN** a file in a stack folder that the user can't read
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names the file, leaves it out of `holo.tar.zst`, lists it in the manifest, and finishes the run

#### Scenario: Config archive written

- **WHEN** holo finishes the config archive
- **THEN** it logs `✓ archived the config and stacks (<size>)` with the size in the units of `holo backup ls`

#### Scenario: Unreadable stack file with a name that is not UTF-8

- **GIVEN** a file whose name holds the byte `0xE9`, in a stack folder, that the user can't read
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns and names the file with U+FFFD in place of that byte, lists it in the manifest the same way, and finishes the run
