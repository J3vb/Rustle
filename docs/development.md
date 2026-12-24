# Developing Rustle

## Command-line tool

There is also a command-line tool, `rustle-cli`, for scripting and debugging (`cargo run -p rustle-cli -- --help`).

## Seeing what happens inside

- The app's **Activity** panel (toggle with Ctrl+` or the Activity button) shows live log lines. The status bar shows sync state and the last check time.
- Full logs, one JSON object per line: `%LOCALAPPDATA%\Rustle\data\logs\` (`rustle-cli paths` prints the exact folder).
- Mail addresses are masked in every log output (file, console, Activity panel): `j***@example.com`. The text of a server greeting (it can hold your IP address) is only logged at trace level.
- More detail: set `RUSTLE_LOG=debug`, or `RUSTLE_LOG=info,rustle_protocol=trace` for one area. The libraries that log raw IMAP/SMTP/HTTP traffic (`async_imap`, `imap_proto`, `lettre`, `hyper`, `h2`, `reqwest`, `rustls`) stay off or at info whatever you set: their trace logs hold passwords, tokens and whole mails.
- `RUSTLE_FULL_SYNC=1` makes every sync compare every folder with the server again. Normally a folder the server reports as unchanged is skipped.
- `RUSTLE_NO_WATCH=1` turns off the open connection per Inbox. New mail then comes with the sync every 5 minutes.
- `RUSTLE_DRAW_ALL_LINES=1` draws every line of a long mail again, instead of only the lines near the screen. Try it if a long mail shows empty space or jumps while scrolling.
- `RUSTLE_NO_WEBVIEW=1` turns the original look of mail off. No web view (WebView2) is started and every mail is shown in the clean view. Try it if Rustle crashes or hangs when you open a mail. If the card of a mail stays empty instead, try `GPUI_DISABLE_DIRECT_COMPOSITION=1` (another way for the window to draw itself) and report which of the two helped.
- `RUSTLE_HOME=C:\some\folder` keeps the database, logs and config together in one folder, handy for testing. A folder first used with 0.1 or 0.2 has a known limit with an unlock password, see `SECURITY.md`.

## Tests

```powershell
cargo test --workspace            # everything that needs no network
```

End-to-end tests run against a local [GreenMail](https://greenmail-mail-test.github.io/greenmail/) server (CI does this on every push):

```bash
docker run --rm -p 3025:3025 -p 3143:3143 \
  -e GREENMAIL_OPTS="-Dgreenmail.setup.test.smtp -Dgreenmail.setup.test.imap -Dgreenmail.hostname=0.0.0.0 -Dgreenmail.users=alice:secret@localhost" \
  greenmail/standalone:2.1.17
cargo test -p rustle-engine --test greenmail -- --ignored
```

CI also lints and tests the app on Linux. On Ubuntu that needs these packages first:

```bash
sudo apt-get install libfontconfig-dev libfreetype-dev libwayland-dev libx11-xcb-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libvulkan1
```

### Windows startup and upgrades

CI builds the original 0.1.0, 0.2.0, 0.3.0 and 0.4.0 command-line tools from pinned revisions on separate GitHub-hosted Windows runners. Each creates an encrypted demo mailbox. The current CLI opens it twice and checks the account, folders and messages. 0.1.0 and 0.2.0 share a Windows credential even when `RUSTLE_HOME` differs. Run this check only on a fresh hosted runner.

Separate process tests exercise the updater handoff with the mutex held or released during a send. The desktop check launches the built Windows app in demo mode with a temporary profile. These tests do not require a live account or signed release.

### Android app

The phone app is a Gradle project in `android/`. It needs Java 21, the Android SDK (Android Studio brings both), the Android NDK and Rust. The build runs `scripts/android-native.sh`, which compiles `crates/mobile` and generates the Kotlin code for it. That script needs Linux; on Windows use WSL. The first build takes a while, later ones only compile what changed. From that folder:

```bash
./gradlew testDebugUnitTest   # tests on the PC, no phone needed; pictures of the screens go to app/build/outputs/roborazzi
./gradlew installDebug        # puts "Rustle debug" on a connected phone, next to a normal Rustle
./gradlew phoneDebugAndroidTest   # tests of the web view on an emulator that Gradle starts itself
```

The screens (`ui/`) know the mail engine only as the Kotlin interface `core/MailCore.kt`. `core/BridgeCore.kt` answers it with the Rust core (`crates/mobile`, opened by `core/PhoneCore.kt`); `sample/SampleCore.kt` answers it with made-up mail for the tests, because the Rust library is only built for phones. `AppModel.kt` holds what the screens show and has no Android in it. Searching, writing, settings and adding an account each have a model of their own next to it. A file that is picked to send along is copied into the cache folder of the app, because the pick can not be read later; the copy goes once the engine has taken it in. A mail's page is drawn by the web view in `mailpage/`: every request of the page is answered by `MailPage`, so the web view never goes online. Opening a connection ahead of time is no request, so the web view also has a proxy that is not there.

The fingerprint lock (off by default) hides the screens; it does not encrypt anything itself. `LockModel.kt` decides when Rustle is locked, `PhoneLock.kt` lets the phone ask for the fingerprint, face or PIN.

A file of a mail goes to another app through `HandOver.kt`: a copy in the cache folder, which only that app may read, gone the next time Rustle starts. `MailFiles.kt` makes the name safe and knows which kinds may open, the same ones as on the desktop.

Getting the accounts from the computer: `FromComputer.kt` holds the steps, `CodeCamera.kt` asks for the camera and shows it, and `QrReader.kt` finds the code in its pictures on the phone itself. The text of the code holds a key, so it is never logged or shown.

The workflow `.github/workflows/android.yml` does the same for a PR that touches the app. Its run page has two downloads: `android-screens` (the pictures) and `rustle-android-debug` (an APK to try). Each run signs the debug APK with another key, so remove the old "Rustle debug" from the phone before installing a newer one.

The release build is shrunk, which can remove code that is only looked up by name. So the workflow also starts the signed release build on an emulator and waits until it asks for the first account, which it only does after the Rust core opened its store (`scripts/android-release-check.sh`). If that fails, a rule is missing in `android/app/proguard-rules.pro`.

Library versions live once, in `android/gradle/libs.versions.toml`. To raise Gradle itself, run `./gradlew wrapper --gradle-version <version> --gradle-distribution-sha256-sum <checksum>` twice, with the checksum from [gradle.org](https://gradle.org/release-checksums/), and put the new wrapper checksum in `crates/repo-rules/tests/release.rs`.

### Dependencies

`cargo deny check` (rules in `deny.toml`, workflow `.github/workflows/deny.yml`) fails on a known security hole, a licence that is not on the list, or a crate from outside crates.io. It runs when a `Cargo.toml` or `Cargo.lock` changes, on main, and every day. Add a crate only when it saves real work, and say why in the PR.

Every version lives once, in `[workspace.dependencies]` of the root `Cargo.toml`. A crate writes `name.workspace = true`, or `name = { workspace = true, features = [...] }` when it needs more features. A `crates/repo-rules` test fails on any version written in a crate's own `Cargo.toml`.

### Database migrations

A migration that has shipped never changes, because people's databases already ran it. `crates/storage/shipped-migrations.txt` holds a fingerprint of each one, and a test compares them. When you add a migration, the test fails and prints the line to add. When it says a migration changed, put the old text back and add a new migration instead.

See [architecture.md](architecture.md) for how the pieces fit.

## File size and code layout

`cargo test` also checks the repository itself (`crates/repo-rules`):

- **A Rust file has at most 1000 lines**, tests and comments included. Aim for 200 to 600 in new files.
- Files that were bigger when the rule came in are listed in `crates/repo-rules/oversized.txt` with the most lines each may have. They may shrink freely. A PR that splits one lowers its number, and removes the line once the file is under the limit. Never raise a number: move code out instead.
- **Every `.rs` file starts with a `//!` line** that says what it is for.

Where code goes when a file gets big:

| Kind | Where |
|---|---|
| Short unit tests (under about 150 lines) | `mod tests` at the bottom of the file |
| Longer unit tests | `foo.rs` says `#[cfg(test)] mod tests;`, the tests go in `foo/tests.rs` |
| Unit tests on many topics | `foo/tests.rs` keeps the shared helpers, topics go in `foo/tests/<topic>.rs` (like `view/tests/web.rs`) |
| Integration tests past the limit | `tests/<suite>/main.rs` plus topic files next to it: still one test binary |
| Parts of a big module | `foo.rs` plus `foo/<part>.rs`. Never `mod.rs` |

A split moves code and changes nothing else, so the review only has to check that nothing changed.

## Lints

The root `Cargo.toml` sets the lints for every crate (`[workspace.lints]`, thresholds in `clippy.toml`), and CI fails on any warning:

- No `unwrap()` outside tests. A lock uses `.lock().unwrap_or_else(PoisonError::into_inner)`; `expect("why this cannot fail")` is only for a real invariant.
- No `dbg!`, `todo!` or `unimplemented!`, and no `mod.rs`.
- To switch a lint off, write `#[expect(lint, reason = "...")]`, never `#[allow]`. It warns once it is not needed any more.
- `unsafe` only for Windows calls, in a module that says `#![expect(unsafe_code, reason = "...")]`, and every block has a `// SAFETY:` comment.
- A function stays under 150 lines. A long GPUI builder gets `#[expect(clippy::too_many_lines, reason = "...")]` until it is split.
- Output goes through `tracing`; only the command-line tools print.
- A test module behind `#[cfg(all(test, windows))]` counts as real code for clippy: write `#[cfg(test)]` and `#[cfg(windows)]` as two lines.
