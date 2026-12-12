# Gmail and Outlook sign-in (OAuth2)

Gmail and Microsoft no longer accept plain passwords for IMAP/SMTP. Rustle signs in through the browser instead, and you register Rustle once with each provider to get a client id. This is free and takes about 10 minutes each.

Put the ids in `oauth_clients.toml` in the config folder. On Windows that is `%APPDATA%\Rustle\config\oauth_clients.toml` (`rustle-cli paths` shows the exact place, and the app names it when Gmail or Outlook sign-in is not set up yet). See `oauth_clients.example.toml`.

## Google (Gmail)

1. Go to https://console.cloud.google.com/ and create a project, e.g. "Rustle".
2. APIs & Services → Library → enable **Gmail API**.
3. OAuth consent screen: User type **External**. Add your own Gmail address as a test user. Add the scope `https://mail.google.com/`.
4. Credentials → Create credentials → OAuth client ID → Application type **Desktop app**.
5. Copy the client id and client secret into `[google]`.

Note: while the app is in "Testing" status, Google expires refresh tokens after 7 days, so you have to sign in again weekly. Switching the consent screen to "In production" (no verification needed for personal use, you just get an "unverified app" warning on sign-in) removes that limit.

## Microsoft (Outlook.com, Hotmail, Microsoft 365)

1. Go to https://entra.microsoft.com/ → App registrations → New registration.
2. Supported account types: **Accounts in any organizational directory and personal Microsoft accounts**.
3. Redirect URI: platform **Public client/native (mobile & desktop)**, value `http://localhost`.
4. API permissions → Add → **APIs my organization uses** → search "Office 365 Exchange Online" → Delegated → `IMAP.AccessAsUser.All` and `SMTP.Send`. Also add `offline_access` (Microsoft Graph, delegated).
5. Copy the Application (client) id into `[microsoft]`. No secret is needed.

## Then

```powershell
rustle-cli accounts add --email you@gmail.com
```

A browser tab opens, you approve, and the refresh token is stored in Windows Credential Manager under "rustle".
