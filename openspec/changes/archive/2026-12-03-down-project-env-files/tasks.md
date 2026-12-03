## 1. Check the project without env files

- [x] 1.1 On a failed read during `down`, read the project name with `config --no-env-resolution` and run the folder check. Tests with the fake Docker: a clash refused, the stack's own folder passes, and both reads failing keeps the warning.
- [x] 1.2 Add a real-Compose test with a missing `env_file` in a second folder of the same project.
- [x] 1.3 Update the spec, and finish with `mise run ci`.
