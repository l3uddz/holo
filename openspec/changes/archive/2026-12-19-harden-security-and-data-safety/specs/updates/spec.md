# Spec Delta

## MODIFIED Requirements

### Requirement: The token stays private

holo SHALL validate repository names as `owner/name` before requesting a release, send the token only to `https://api.github.com`, and follow at most five redirects. An API redirect SHALL stay on that origin; a download may move to another HTTPS origin, which gets no `Authorization` or `X-GitHub-Api-Version` header, and no later redirect back SHALL re-attach them. holo SHALL never put the token, a header, or a download URL in a log line, an error, or stdout, at any verbosity.

#### Scenario: Redirect to asset storage

- **GIVEN** a token is set, and the API answers an asset download with a redirect to another host or port
- **WHEN** the user runs `holo update`
- **THEN** the request to that origin carries neither `Authorization` nor `X-GitHub-Api-Version`

#### Scenario: Redirect bounces back to the API origin

- **GIVEN** a token is set, the API redirects an asset download to another origin, and that host redirects back to the API origin
- **WHEN** holo follows the second redirect
- **THEN** the request back to the API origin carries neither `Authorization` nor `X-GitHub-Api-Version`

#### Scenario: Trace output

- **GIVEN** the token `ghp_example123`, and a download that fails after a redirect to a URL with `?sig=secret456`
- **WHEN** the user runs `holo -vv update`
- **THEN** stderr contains neither `ghp_example123` nor `secret456`
