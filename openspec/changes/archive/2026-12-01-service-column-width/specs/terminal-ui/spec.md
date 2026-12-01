## MODIFIED Requirements

### Requirement: Screen styles

The screen SHALL use named ANSI colors, with words or symbols for each state. It SHALL keep focus and selection visible with text styles when `NO_COLOR` is set and nonempty.

#### Scenario: Responsive columns

- **WHEN** the terminal width drops below 100 columns
- **THEN** the template column is hidden
- **AND** below 80 columns, the route column is also hidden

#### Scenario: Service names in full

- **GIVEN** the selected stack has the service `autoheal-socket-proxy`
- **WHEN** the terminal is 120 columns wide
- **THEN** the service column shows the whole name, and the route column keeps at least 20 columns
- **AND** at narrower widths, the service column keeps at least its share of two fifths of the flexible width

