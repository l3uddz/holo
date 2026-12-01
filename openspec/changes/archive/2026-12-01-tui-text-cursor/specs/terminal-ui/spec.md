# Spec Delta

## ADDED Requirements

### Requirement: Text input cursor

The terminal cursor SHALL appear only in the command list filter or the selected form text field. It SHALL mark where the next character goes, after the entered text.

#### Scenario: Type or erase text

- **WHEN** the user types or erases text in the filter or selected text field
- **THEN** the cursor follows the end of the input in terminal columns, including characters that take more than one column
- **AND** in an empty field the cursor marks where typing starts, even when a default value is visible

#### Scenario: Leave text input

- **WHEN** a toggle, count, or choice has focus, or the main screen, help, confirmation, action menu, or small-terminal message is visible
- **THEN** the cursor is hidden

### Requirement: Long text input

The focused input SHALL keep its end and the cursor visible on one row when the text is too wide. A wrapped command preview SHALL leave the cursor in the input row.

#### Scenario: Scroll a long field or filter

- **WHEN** entered text is too wide to show in full
- **THEN** the beginning of the input scrolls out of view and the cursor follows the last visible character
