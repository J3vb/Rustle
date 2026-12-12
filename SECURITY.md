# Security

Rustle handles email accounts, passwords and OAuth tokens, so security problems matter.

## Reporting a problem

Please do **not** open a public issue. Report it privately here:
[Report a vulnerability](https://github.com/J3vb/Rustle/security/advisories/new).

Say what the problem is, how to trigger it, and what an attacker could do with it. You will get an answer as soon as possible.

## Supported versions

Rustle is in early alpha. Only the latest `main` gets fixes.

## How Rustle stores secrets

- Passwords and OAuth tokens go to Windows Credential Manager, never to disk or log files.
- OAuth client settings live in `%APPDATA%\Rustle\config\oauth_clients.toml`, outside the repo.
- Mail is cached in a local SQLite database under `%LOCALAPPDATA%\Rustle\`.
