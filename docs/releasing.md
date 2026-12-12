# Releasing and auto-update

## Publish a new version

1. Raise `version` in the root `Cargo.toml` (for example `0.2.0`) and merge that to `main`.
2. Tag it and push the tag:

   ```
   git tag v0.2.0
   git push origin v0.2.0
   ```

The **Release** workflow builds `rustle.exe` on Windows, runs the tests, and publishes a GitHub Release with two files: `rustle.exe` and `rustle.exe.sha256`. It stops if the tag doesn't match `Cargo.toml`. The Gmail and Outlook sign-in ids come from repository secrets; see [oauth-setup.md](oauth-setup.md#for-the-maintainer-the-built-in-ids).

## How the app updates

- At startup and then once a day, Rustle asks GitHub for the latest release. Pre-releases and drafts are skipped.
- If it is newer, the status bar shows **Rustle 0.2.0 is available · Download**. Nothing is downloaded until you click.
- The download goes to `%LOCALAPPDATA%\Rustle\data\updates\` and must match the published SHA-256, otherwise it is thrown away.
- Then the status bar shows **Restart to update**. Clicking it swaps `rustle.exe` for the new one and starts it. With an unsent message open it asks you to send or discard it first.
- Only release builds on Windows check for updates. Set `RUSTLE_NO_UPDATE=1` to turn it off.

The exe is not code-signed, so Windows SmartScreen may warn the first time a new download runs.
