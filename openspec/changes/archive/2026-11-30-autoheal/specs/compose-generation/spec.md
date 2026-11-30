## ADDED Requirements

### Requirement: Autoheal label

While `autoheal_label` is set, `compose.auto.labels.yml` SHALL also give each service the label `<autoheal_label>: "true"`, unless the service sets that label itself in any file Compose merges for it. To read the services' own labels, holo SHALL list them with `config --format json` instead of `config --services`, with the same profile and fallback rules, and SHALL never show that output. While `autoheal_label` is unset, holo SHALL write and run the same as before.

#### Scenario: Label on every service

- **GIVEN** `autoheal_label` is `autoheal`, and the services `redis` and `web` set no `autoheal` label
- **WHEN** holo generates the files
- **THEN** `compose.auto.labels.yml` gives both `autoheal: "true"` besides `holo.managed` and `holo.stack`

#### Scenario: A service opts out

- **GIVEN** `autoheal_label` is `autoheal`, and `app/web/compose.local.yml` sets `autoheal: "false"` on `web`
- **WHEN** holo generates the files
- **THEN** `compose.auto.labels.yml` gives `web` no `autoheal` label, so `web` keeps `autoheal: "false"`

#### Scenario: Autoheal off

- **GIVEN** `autoheal_label` is unset
- **WHEN** the user runs `holo docker up`
- **THEN** holo lists the services with `config --services`, and `compose.auto.labels.yml` holds only `holo.managed` and `holo.stack`
