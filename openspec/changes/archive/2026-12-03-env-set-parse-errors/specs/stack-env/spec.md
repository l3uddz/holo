## MODIFIED Requirements

### Requirement: Store a variable

`holo env set NAME VALUE` SHALL store the value. Without `VALUE`, holo SHALL ask for it without echoing when stdin is a terminal, and fail with a hint to use stdin when it cannot; otherwise it SHALL read all of stdin and drop one trailing line break. holo SHALL refuse an empty value, one with a NUL character, or a second value, and no error SHALL repeat an argument. It SHALL log `stored NAME in <path>` and never the value.

#### Scenario: Value from stdin

- **WHEN** the user runs `printf 'abc123xyz\n' | holo env set TUNNEL_TOKEN`
- **THEN** `holo env get TUNNEL_TOKEN` prints `abc123xyz`
- **AND** stderr shows `stored TUNNEL_TOKEN in <path>` and not the value

#### Scenario: Empty value

- **WHEN** the user runs `holo env set TUNNEL_TOKEN ""`
- **THEN** holo fails with an error that says to use `holo env unset` instead

#### Scenario: Value that starts with a dash

- **WHEN** the user runs `holo env set TUNNEL_TOKEN --abc123xyz`
- **THEN** `holo env get TUNNEL_TOKEN` prints `--abc123xyz`

#### Scenario: Second value

- **WHEN** the user runs `holo env set TUNNEL_TOKEN abc 123xyz`
- **THEN** holo fails with an error that says to quote a value that holds spaces, shows neither word, and stores nothing

#### Scenario: Value that looks like an option with a value

- **WHEN** the user runs `holo env set TUNNEL_TOKEN --verbose=abc123xyz`
- **THEN** holo fails with exit code 2 and an error that says to put such a value after `--`, shows no `abc123xyz`, and stores nothing
