# Design

`Deployment::generate` returns a `Generated` value: the generate line and
the former files it removed, each with its new name. `announce` logs both.
`down` and `resolved` log only the removals, and `down` does so after
`check_project_on_down`, because a refusal puts the files back. A quiet
deployment, as backups use, logs the lines at debug level.
