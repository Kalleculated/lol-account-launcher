# Account Launcher (League of Legends)

Save multiple Riot accounts and log in with one click.

## Build (Windows)

```
cargo build --release
```

Binary: `target\release\lol-login.exe`

## How it works

- Accounts **and** passwords live in one encrypted vault:
  `%APPDATA%\LolAccountLauncher\config\vault.lolvault`
  (master password -> Argon2id -> XChaCha20-Poly1305). Settings: `settings.json` next to it.
- "Remember on this PC" stores the derived key in Windows Credential Manager, so you
  only type the master password once per PC.
- Optional sync to a private GitHub repo (Settings -> Cloud sync): create a private repo
  and a fine-grained token with access to only that repo and *Contents: Read and write*.
  On another PC choose "Connect to GitHub vault". Each sync is a commit, so old versions
  stay in the repo history. GitHub only ever sees the encrypted file.
- Old installs (accounts.json + per-account Credential Manager entries) are migrated on
  first start after you set a master password.
- Login: closes all Riot/League processes, clears the saved "stay signed in" session,
  starts the Riot Client, waits for its window, then types username → Tab → password → Enter.
  League starts automatically afterwards (toggle in Settings).

## Tips

- If the typing happens before the login screen is ready, raise the delay in Settings (⚙).
- Don't touch mouse/keyboard for the few seconds while it types.
- Double-click a card to log in.
- Accounts with 2FA still need the code entered manually.
