## MODIFIED Requirements

### Requirement: Next steps after a Caddy template

After it creates a service from the Caddy template, holo SHALL log `info` lines with the next steps: allow TCP 80, TCP 443, and UDP 443 to this host, create `${HOLO_DATA_DIR}/<name>` owned by `uid:gid` before the first `holo docker up`, set `public_ip` and give the token `Zone: DNS: Edit` so that `up` creates the DNS records, or else create a DNS-only record by hand for each direct hostname, run `holo docker up`, and give services the labels `holo.ingress: direct` and `holo.port`.

#### Scenario: Created from the template

- **WHEN** the user runs `holo docker new core caddy --template caddy`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, UDP 443, `install -d -o`, `public_ip`, `Zone: DNS: Edit`, a DNS-only record, `holo docker up`, and `holo.ingress: direct`
