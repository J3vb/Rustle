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
- The secret half is the repository secret `RUSTLE_UPDATE_KEY` (the whole `minisign.key` file). Set it from the file so both lines arrive: `Get-Content minisign.key -Raw | gh secret set RUSTLE_UPDATE_KEY --repo J3vb/Rustle` (PowerShell). The signer also takes it when the newline was lost on the way. Only the sign job of the Release workflow can read it. Keep an offline copy; never commit it.
- The sign job compiles nothing. It runs `rustle-release-sign` (`crates/release-sign`, which depends on `minisign` alone), built in a separate job that never sees the key. So no build script or code of the app's many dependencies runs next to the key.
- The signer uses the trusted comment `rustle <version>` and checks its signature with `update-key.pub`, so a wrong secret stops the release before anything is published. A job without the key then checks it again with the app's own code (`check_release` example).
- To replace the key: make a new pair and put the new public half in `update-key.pub`. That one version must be signed with the **old** key, which the workflow refuses (its checks use `update-key.pub`), so sign it by hand: `minisign -S -s old.key -t "rustle <version>" -m rustle.exe`, and add `rustle.exe.minisig` to the release yourself. Only then change the secret. Copies that never got that version can no longer update by themselves.

## How the app updates

- At startup and then once a day, Rustle asks GitHub for the latest release. Pre-releases and drafts are skipped.
- If it is newer, the status bar shows **Rustle 0.2.0 is available · Download**. Nothing is downloaded until you click.
- The download goes to `%LOCALAPPDATA%\Rustle\data\updates\` and must carry a good signature by the release key, made for exactly that version; otherwise it is thrown away. A release without a signature is never offered. A file already in that folder is checked again before it is offered again.
- Then the status bar shows **Restart to update**. Clicking it swaps `rustle.exe` for the new one and starts it. With an unsent message open it asks you to send or discard it first.
- Only release builds on Windows check for updates. Set `RUSTLE_NO_UPDATE=1` to turn it off.

The exe is not code-signed, so Windows SmartScreen may warn the first time a new download runs.
