# Releasing and auto-update

## Publish a new version

1. Raise `workspace.package.version` in the root `Cargo.toml` (for example to `0.4.0`).
2. Run `cargo update --workspace` to refresh the workspace package versions in `Cargo.lock`. Review the diff for unexpected dependency changes.
3. Run `cargo test --locked --workspace` and `cargo build --locked --release -p rustle-app` on Windows. The release workflow also uses `--locked` and cannot repair a stale lockfile.
4. Commit both `Cargo.toml` and `Cargo.lock` and merge them to `main`.
5. On the merged commit, tag the exact version and push the tag.

   ```
   git tag v0.4.0
   git push origin v0.4.0
   ```

The tag must point at a commit that is on `main`: the workflow stops for any other commit, before it builds or signs anything.

The **Release** workflow also builds the Linux download `rustle-linux-x86_64.tar.gz` (with its `.sha256`; not signed). It builds `rustle.exe` on Windows, runs the tests, signs it, and publishes a GitHub Release with `rustle.exe`, `rustle.exe.minisig` (the signature) and `rustle.exe.sha256` (for copies from before signing). It also publishes `Rustle-LICENSE.txt`, `AtkinsonHyperlegible-LICENSE.txt` and `OpenDyslexic-LICENSE.txt` as separate downloads. The Windows test archive includes these three files alongside the executables. It stops if the tag doesn't match `Cargo.toml`. The phone app joins the release as described under "The Android key". No Gmail or Outlook sign-in ids go in: every user brings their own ([oauth-setup.md](oauth-setup.md)).

The standalone executable includes Rustle’s MIT license and both bundled fonts’ SIL Open Font License texts, including their copyright notices. Check **Settings → About → Show licenses** offline in the release build.

## The release key

Updates are signed with [minisign](https://jedisct1.github.io/minisign/). The key was made once with `minisign -G -W` (no password, so the workflow can use it):

- The public half is in `crates/engine/update-key.pub` and is built into every `rustle.exe`. It is an SLH-DSA key (minisign2 format) with key id `C54DD826B738FCA8`.
- The secret half is the repository secret `RUSTLE_UPDATE_KEY` (the whole `minisign.key` file). Set it from the file so both lines arrive: `Get-Content minisign.key -Raw | gh secret set RUSTLE_UPDATE_KEY --repo J3vb/Rustle` (PowerShell). The signer also takes it when the newline was lost on the way. Only the sign job of the Release workflow can read it. Keep an offline copy; never commit it.
- The sign job compiles nothing. It runs `rustle-release-sign` (`crates/release-sign`, which depends on `minisign` alone), built in a separate job that never sees the key. So no build script or code of the app's many dependencies runs next to the key.
- Files go from job to job as artifacts. The jobs that build the signer and `rustle.exe` also pass on their SHA-256 as a job output, which another job of the run cannot change. The sign job checks both files against it before the step that gets the key, and the publish job checks `rustle.exe` once more.
- The signer uses the trusted comment `rustle <version>` and checks its signature with `update-key.pub`, so a wrong secret stops the release before anything is published. A job without the key then checks it again with the app's own code (`check_release` example).
- To replace the key: make a new pair and put the new public half in `update-key.pub`. That one version must be signed with the **old** key, which the workflow refuses (its checks use `update-key.pub`), so sign it by hand: `minisign -S -s old.key -t "rustle <version>" -m rustle.exe`, and add `rustle.exe.minisig` to the release yourself. Only then change the secret. Copies that never got that version can no longer update by themselves.

## The Android key

The phone app `rustle.apk` is part of every release, because `android/release-cert.sha256` is in the repository. Without that file a release is Windows only.

Android only installs an update that is signed with the same key as the app on the phone. **If the key is lost, nobody can update any more**: everyone has to remove the app and start again. So keep a copy somewhere that is not your PC.

Set it up once, in the repository folder:

1. Run `bash scripts/android-key.sh` in Git Bash, or `& "C:\Program Files\Git\bin\bash.exe" scripts/android-key.sh` in PowerShell (plain `bash` there starts WSL). It makes the folder `rustle-android-key` in your user folder, with the key (`rustle-android.p12`) and its password (`password.txt`).
2. With the `gh` tool signed in, the script also stores both on GitHub, as the secrets `RUSTLE_ANDROID_KEY` and `RUSTLE_ANDROID_KEY_PASSWORD` of the `release` environment. Without it, the script says which text goes where: **Settings → Environments → release → Add environment secret**.
3. Copy the folder to a safe place, for example a USB stick. Never commit it.
4. The script ends with a fingerprint of 64 letters and numbers. It is not a secret. Put it in `android/release-cert.sha256` and merge that to `main`.

From then on every release tag also builds `rustle.apk`:

- The `android` job builds and tests the app without the key. The `sign-android` job compiles nothing: it runs Android's own `apksigner`, and it is the only job that sees the key. Before the key is there it checks the APK against the SHA-256 the build job passed on.
- It then checks that the signature belongs to the fingerprint in the repository. With a wrong or missing key the whole release stops before anything is published.
- `rustle.apk.sha256` is published next to it.
- The version comes from the root `Cargo.toml`, the same as for Windows. Android's own version number is made from it (0.5.0 becomes 5000) and must go up with every release.

## How the app updates

- At startup and then once a day, Rustle asks GitHub for the latest release. Pre-releases and drafts are skipped.
- A newer release appears on an update card. **Download** checks that the offered version is still current. A replacement needs another click and a withdrawn offer disappears.
- The download goes to `%LOCALAPPDATA%\Rustle\data\updates\` and must carry a good signature by the release key, made for exactly that version; otherwise it is thrown away. A release without a signature is never offered. A file already in that folder is checked again before it is offered again.
- **Restart now** checks the downloaded files again. If a file is missing or invalid, use **Download** again. Rustle asks you to finish open edits before installing. After swapping `rustle.exe`, it shuts down the old engine before launching the new copy.
- Only release builds on Windows check for updates. Set `RUSTLE_NO_UPDATE=1` to turn it off.

The exe is not code-signed, so Windows SmartScreen may warn the first time a new download runs.

## How the phone app updates

- When Rustle is opened it asks GitHub for the latest release, at most once a day while it stays open. **Settings > Help** can turn that off, and checks on request.
- A newer release with `rustle.apk` shows on a card under the mail list. **Download** and then **Install**; Android asks to confirm, and the first time also to let Rustle install apps.
- The download goes to the app's own cache. Before **Install** shows, Rustle checks that it is `com.j3vb.rustle`, has a higher version number and is signed with the same key. There is no minisign signature: Android's own signature does that job.
- A debug build never looks: no release can replace it.
- A phone app without **Check for updates** under **Settings > Help** is from before this. Install a newer `rustle.apk` over it by hand once.

## Updating from 0.1.0 or 0.2.0

Wait for the Outbox to finish sending before clicking **Restart** in either older version. Both installers can launch the new copy while the old one is still closing. The new Windows app waits for the previous process to exit before opening the Outbox. If Windows cannot identify the launching process, choose **Retry** to check again or **Cancel** to stop the new copy. Wait for the old copy to close before reopening Rustle.

- **0.1.0** may still hold the single-instance lock. If no window appears, wait for the old copy to exit and open Rustle again.
- **0.2.0** can release the lock while a send is still finishing. If a message looks interrupted, check **Sent** and confirm delivery before manually retrying. Retrying a delivered message can send a duplicate.
