# Spec Delta

## MODIFIED Requirements

### Requirement: Screen styles

The screen SHALL use named ANSI colors, with words or symbols for each state. It SHALL keep focus and selection visible with text styles when `NO_COLOR` is set and nonempty.

#### Scenario: Responsive columns

- **WHEN** the terminal width drops below 100 columns
- **THEN** the template column is hidden
- **AND** below 80 columns, the route column is also hidden

#### Scenario: Service names in full

- **WHEN** the terminal has enough room for the service names and routes
- **THEN** the table shows them in full

#### Scenario: Space for service names and routes

- **WHEN** ROUTE is visible
- **THEN** SERVICE and ROUTE share space in proportion to the longest text in each column, including its header
- **AND** SERVICE gets at least two fifths of the shared space, up to the width it needs, and ROUTE gets the rest
- **AND** if SERVICE and ROUTE need more space, they use as much spare padding as needed from visible ENABLED, CONTAINER and TEMPLATE columns
- **AND** the table takes padding only beyond each column's widest entry or heading, whichever is wider
- **AND** if SERVICE and ROUTE already fit, the other columns keep their usual widths
- **AND** each heading fits
- **AND** if ROUTE needs less than its share, SERVICE can use the extra space up to the width it needs

#### Scenario: Space before the services pane border

- **WHEN** the screen shows the services table
- **THEN** each table row, including the headings, leaves at least one blank cell before the right border

#### Scenario: Shortened service names and routes

- **WHEN** a service name or route takes more space than its column
- **THEN** the table keeps the characters that fit with a final `…` inside the column

#### Scenario: Space for service names without routes

- **WHEN** ROUTE is hidden
- **THEN** SERVICE can take up to a quarter of the available space or leave 28 columns for ENABLED and CONTAINER, whichever gives SERVICE more space
- **AND** SERVICE takes only the space needed for its longest name or its heading, up to that limit
