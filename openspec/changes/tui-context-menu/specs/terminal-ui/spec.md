## ADDED Requirements

### Requirement: Action menu

A right-click on a stack or service row SHALL select it and open a menu of
that row's commands at the pointer. Enter SHALL open the same menu for the
selected row of the focused Stacks or services pane. Each item SHALL show
its name, its key when it has one, and the exact `holo` command it runs.
An item SHALL run as its key or command list entry runs. The menu SHALL
not open while an action runs.

#### Scenario: Menu of a stack

- **WHEN** the user right-clicks a stack row
- **THEN** the menu lists Check, Start, Stop, Enable stack or Disable stack, and More commands…

#### Scenario: Menu of a service

- **WHEN** the user right-clicks a service row that has a folder
- **THEN** the menu lists Turn on or Turn off, Edit override, the Check, Start and Stop commands of its stack, and More commands…
- **AND** a helper row lists only the stack commands and More commands…

#### Scenario: Run an item

- **WHEN** the user presses Enter on an item or left-clicks it
- **THEN** the menu closes and the item's command runs
- **AND** Start and Stop ask for confirmation, and Edit override hands the terminal to the editor
- **AND** More commands… opens the command list

#### Scenario: Close the menu

- **WHEN** the user presses Esc or Ctrl-C, or clicks outside the menu
- **THEN** the menu closes and no command runs

#### Scenario: Menu while an action runs

- **WHEN** an action is running and the user right-clicks a row or presses Enter
- **THEN** no menu opens
- **AND** a footer hint explains that an action is running

## MODIFIED Requirements

### Requirement: Mouse navigation

The mouse wheel SHALL move the selection or scroll the text in the pane
under the pointer without changing focus. While a dialog is open, the
wheel SHALL act as its vertical arrows. A left click SHALL focus the
pane or select its visible row. Outside the action menu, a click SHALL
run no command and change no dialog.

#### Scenario: Wheel over a pane

- **WHEN** the user rolls the wheel over the stacks or services pane
- **THEN** the selected row moves one row per notch
- **AND** the focus stays in the same pane

#### Scenario: Wheel over output

- **WHEN** the user rolls the wheel over the Output pane
- **THEN** the output scrolls three lines per notch and stops following new output
- **AND** End follows new output again when the Output pane has focus

#### Scenario: Mouse input during a dialog

- **WHEN** the user rolls the wheel or clicks while a dialog other than the action menu is open
- **THEN** the wheel acts as Up or Down in that dialog
- **AND** the click has no effect

#### Scenario: Click a row or pane

- **WHEN** the user left-clicks a row or the inside of a pane
- **THEN** that pane gets focus and a clicked row becomes selected
- **AND** a click on a table header or pane border has no effect
