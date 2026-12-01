## Decisions

The `update` module in `holo-update` logs the note when the plugin scan returns no entries or the plugins directory has no configured path. The `plugins` module supplies the wording shared with `holo plugin ls`. An unreadable directory still gives an error, and a broken plugin keeps its existing report.

The plugin step follows the holo step and precedes the template step. After a self-update, the new process reaches the plugin step once. The note goes to stderr in both update modes and contains only fixed text. The check table still lists one row for each target.
