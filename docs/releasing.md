# Releasing and auto-update

## Publish a new version

1. Raise `version` in the root `Cargo.toml` (for example `0.2.0`) and merge that to `main`.
2. Tag it and push the tag:

   ```
   git tag v0.2.0
   git push origin v0.2.0
   ```

The **Release** workflow builds `rustle.exe` on Windows, runs the tests, signs it, and publishes a GitHub Release with three files: `rustle.exe`, `rustle.exe.minisig` (the signature) and `rustle.exe.sha256` (for copies from before signing). It stops if the tag doesn't match `Cargo.toml`. The Gmail and Outlook sign-in ids come from repository secrets; see [oauth-setup.md](oauth-setup.md#for-the-maintainer-the-built-in-ids).

## The release key

Updates are signed with [minisign](https://jedisct1.github.io/minisign/). The key was made once with `minisign -G -W` (no password, so the workflow can use it):

- The public half is in `crates/engine/update-key.pub` and is built into every `rustle.exe`. It is an SLH-DSA key (minisign2 format) with key id `C54DD826B738FCA8`.
- The secret half is the repository secret `RUSTLE_UPDATE_KEY` (the whole `minisign.key` file). Only the sign step of the Release workflow can read it. Keep an offline copy; never commit it.
- The workflow signs with the trusted comment `rustle <version>` and then checks the signature with `update-key.pub`, so a wrong secret stops the release before anything is published.
- To replace the key: make a new pair, put the new public half in `update-key.pub`, release that version signed with the **old** key, and only then change the secret. Copies that never got that version can no longer update by themselves.

## How the app updates

- At startup and then once a day, Rustle asks GitHub for the latest release. Pre-releases and drafts are skipped.
- If it is newer, the status bar shows **Rustle 0.2.0 is available · Download**. Nothing is downloaded until you click.
- The download goes to `%LOCALAPPDATA%\Rustle\data\updates\` and must carry a good signature by the release key, made for exactly that version; otherwise it is thrown away. A release without a signature is never offered. A file already in that folder is checked again before it is used.
- Then the status bar shows **Restart to update**. Clicking it swaps `rustle.exe` for the new one and starts it. With an unsent message open it asks you to send or discard it first.
- Only release builds on Windows check for updates. Set `RUSTLE_NO_UPDATE=1` to turn it off.

The exe is not code-signed, so Windows SmartScreen may warn the first time a new download runs.
