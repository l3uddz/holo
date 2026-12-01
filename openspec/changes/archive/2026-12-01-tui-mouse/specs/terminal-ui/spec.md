## ADDED Requirements

### Requirement: Mouse navigation

The mouse wheel SHALL move the selection or scroll the text in the pane
under the pointer without changing focus. While a dialog is open, the
wheel SHALL act as its vertical arrows. A left click SHALL focus the
pane or select its visible row. A click SHALL run no command and change
no dialog.

#### Scenario: Wheel over a pane

- **WHEN** the user rolls the wheel over the stacks or services pane
- **THEN** the selected row moves one row per notch
- **AND** the focus stays in the same pane

#### Scenario: Wheel over output

- **WHEN** the user rolls the wheel over the Output pane
- **THEN** the output scrolls three lines per notch and stops following new output
- **AND** End follows new output again when the Output pane has focus

#### Scenario: Mouse input during a dialog

- **WHEN** the user rolls the wheel or clicks while a dialog is open
- **THEN** the wheel acts as Up or Down in that dialog
- **AND** the click has no effect

#### Scenario: Click a row or pane

- **WHEN** the user left-clicks a row or the inside of a pane
- **THEN** that pane gets focus and a clicked row becomes selected
- **AND** a click on a table header or pane border has no effect

### Requirement: Mouse capture

`holo tui` SHALL capture the mouse while it shows its screen. It SHALL
turn off capture when it leaves the screen, including on quit, error,
panic, command hand-off, and self-update restart. Help SHALL show mouse
controls and explain how to copy text with capture on.

#### Scenario: Command in the terminal

- **WHEN** the user runs a command that uses the terminal itself
- **THEN** mouse capture turns off before the command starts
- **AND** capture turns back on when the TUI screen returns

#### Scenario: Exit or restart

- **WHEN** the TUI quits, exits with an error, panics, or restarts after an update
- **THEN** mouse capture is off when control leaves the TUI
