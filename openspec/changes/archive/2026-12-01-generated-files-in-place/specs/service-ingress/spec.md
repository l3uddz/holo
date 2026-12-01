## MODIFIED Requirements

### Requirement: Fresh ingress on every run

holo SHALL keep the old ingress file while resolving the configuration and omit it from that resolution. It SHALL replace it atomically after planning when there is wiring, or remove it after an empty plan or failed resolution. `holo docker down` SHALL omit the ingress file throughout and remove it after Compose returns.

#### Scenario: Generate twice

- **GIVEN** a stack with one public service
- **WHEN** the user runs `holo docker config` twice
- **THEN** both runs write the same `.compose.auto.ingress.yml`

#### Scenario: Route removed

- **GIVEN** an earlier run wrote `.compose.auto.ingress.yml` for `web`
- **WHEN** `web` changes to `holo.ingress: none` and the user runs `holo docker config`
- **THEN** no `.compose.auto.ingress.yml` remains

#### Scenario: Interrupted resolution

- **GIVEN** a previous run wrote an ingress file
- **WHEN** a signal stops holo during the Compose resolution used to plan routes
- **THEN** the ingress file keeps its original bytes

#### Scenario: Failed resolution

- **GIVEN** a previous run wrote an ingress file
- **WHEN** Compose cannot resolve the configuration used to plan routes
- **THEN** holo removes the old ingress file

#### Scenario: Down with an old ingress file

- **GIVEN** a previous run wrote an ingress file
- **WHEN** holo runs `docker compose down`
- **THEN** the command omits the ingress file and holo removes it after the command returns
