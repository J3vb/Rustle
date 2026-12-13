# Gmail and Outlook sign-in (OAuth2)

Gmail and Microsoft no longer accept plain passwords for IMAP/SMTP. Rustle signs in through the browser instead, which needs a "client id" registered with each provider.

- **Released builds** (from GitHub Releases) already contain Rustle's own client ids. Users just sign in.
- **Gmail without browser sign-in:** on the Gmail tab pick **Use an app password**. Create one at https://myaccount.google.com/apppasswords (your Google account needs 2-step verification). Rustle then logs in to imap.gmail.com and smtp.gmail.com with it.
- **Your own build, or your own ids:** register Rustle yourself as below. This is free and takes about 10 minutes each. Your own ids always win over the built-in ones.

Put your own ids in `oauth_clients.toml` in the config folder. On Windows that is `%APPDATA%\Rustle\config\oauth_clients.toml` (`rustle-cli paths` shows the exact place, and the app names it when Gmail or Outlook sign-in is not set up yet). See `oauth_clients.example.toml`.

## Google (Gmail)

1. Go to https://console.cloud.google.com/ and create a project, e.g. "Rustle".
2. APIs & Services → Library → enable **Gmail API**.
3. OAuth consent screen: User type **External**. Add your own Gmail address as a test user. Add the scopes `https://mail.google.com/`, `https://www.googleapis.com/auth/calendar`, `https://www.googleapis.com/auth/contacts.readonly` and `https://www.googleapis.com/auth/contacts.other.readonly`. Also enable the **CalDAV API** (for calendars) and the **People API** (for contacts) under APIs & Services → Library.
4. Credentials → Create credentials → OAuth client ID → Application type **Desktop app**.
5. Copy the client id and client secret into `[google]`.

Note: while the app is in "Testing" status, Google expires refresh tokens after 7 days, so you have to sign in again weekly. Switching the consent screen to "In production" (no verification needed for personal use, you just get an "unverified app" warning on sign-in) removes that limit.

## Microsoft (Outlook.com, Hotmail, Microsoft 365)

1. Go to https://entra.microsoft.com/ → App registrations → New registration.
2. Supported account types: **Accounts in any organizational directory and personal Microsoft accounts**.
3. Redirect URI: platform **Public client/native (mobile & desktop)**, value `http://localhost`.
4. API permissions → Add → **APIs my organization uses** → search "Office 365 Exchange Online" → Delegated → `IMAP.AccessAsUser.All` and `SMTP.Send`. Under **Microsoft Graph** (delegated) add `offline_access`, `Calendars.ReadWrite` and `Contacts.ReadWrite` (calendar and contacts).
5. Copy the Application (client) id into `[microsoft]`. No secret is needed.

## When sign-in fails

Rustle knows the common Microsoft and Google errors. The sign-in dialog shows them in plain words with the steps to fix them, and keeps the provider's own text behind **Details**. The texts live in `crates/accounts/src/help.rs`.

Some errors only show as a page in the browser, and Rustle never hears about them. The dialog has a list for those under **The browser shows an error?**. After fixing the setting, press **Open the browser again**; there is no need to wait.

| The page or error says | What is wrong | Where to change it |
| --- | --- | --- |
| Microsoft: "Selected user account does not exist in tenant…" (AADSTS50020) | The app registration only allows work or school accounts | Authentication → Supported account types: "Accounts in any organizational directory and personal Microsoft accounts". If it can't be changed, make a new registration and use its client id |
| Microsoft: "…was not found in the directory" (AADSTS700016), "not enabled for consumers" | Wrong or old client id | `client_id` under `[microsoft]` in `oauth_clients.toml` must be the Application (client) ID |
| Microsoft: "The redirect URI … does not match" (AADSTS50011) | Return address not allowed | Authentication → platform "Mobile and desktop applications" → `http://localhost` |
| Microsoft: "…must contain client_assertion or client_secret" (AADSTS7000218) | Registered as a web app | Redirect under "Mobile and desktop applications", and "Allow public client flows": Yes |
| Microsoft: signed in, then the mail server refuses | IMAP is off for the mailbox | Outlook.com: Settings → Mail → Forwarding and IMAP. Work account: ask the admin |
| Google: "Access blocked: … has not completed the Google verification process" (Error 403: access_denied) | Your address is not a test user | Google Auth Platform → Audience: add it under Test users, or publish the app |
| Google: "The OAuth client was not found" (Error 401: invalid_client), deleted_client | Wrong id or secret | `[google]` in `oauth_clients.toml` must match the client in the console |
| Google: "Error 400: redirect_uri_mismatch" | Client is not a "Desktop app" | Create a client of type Desktop app |
| Google: calendar or contacts say "the API is switched off" | CalDAV API or People API not enabled | APIs & Services → Library |
| Google: calendar or contacts say "a permission is missing" | A box was not ticked at sign-in | Sign in again and tick every box |

## For the maintainer: the built-in ids

The Release workflow bakes the ids into `rustle.exe` from these GitHub Actions secrets (repo → Settings → Secrets and variables → Actions → New repository secret). They are never in the source.

| Secret | Value |
| --- | --- |
| `RUSTLE_MICROSOFT_CLIENT_ID` | Application (client) id from the Microsoft steps above |
| `RUSTLE_GOOGLE_CLIENT_ID` | Client id from the Google steps above |
| `RUSTLE_GOOGLE_CLIENT_SECRET` | Client secret from the Google steps above |

A missing secret just means that provider has no built-in id; users can still bring their own or, for Gmail, use an app password.

For Google, set the consent screen to **In production**. Without Google's verification it then works for up to 100 users, who see an "unverified app" warning when they sign in. Full verification of the `https://mail.google.com/` scope needs a privacy policy, a verified domain and a yearly paid security audit. Microsoft shows "unverified" until you do (free) publisher verification.

Local builds pick the ids up the same way if these variables are set while compiling.

## Then

```powershell
rustle-cli accounts add --email you@gmail.com
```

A browser tab opens, you approve, and the refresh token is stored in Windows Credential Manager under "rustle".
