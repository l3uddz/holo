## 1. Template and code

- [x] 1.1 Dockflare template version 4: route on, `public-default-bypass`, hostname that requires `HOLO_PUBLIC_DOMAIN`; raise the version and the pinned hash
- [x] 1.2 `holo docker new --template dockflare` refuses without `public_domain`; next steps name `https://<name>.<public_domain>`
- [x] 1.3 `holo docker access --check`: an absent `dockflare.enable` is on, and the login check runs only once the local labels match
- [x] 1.4 Update the unit and e2e tests

## 2. Docs

- [x] 2.1 README: setup order, the required domain, the public route, making it private, turning it off, and the note for updating from version 3
- [x] 2.2 Sync the delta specs and archive the change
