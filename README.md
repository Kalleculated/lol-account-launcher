# Account Launcher (League of Legends)

Save multiple Riot accounts and log in with one click.

## Build (Windows)

```
cargo build --release
```

Binary: `target\release\lol-login.exe`

## How it works

- Account list: `%APPDATA%\LolAccountLauncher\config\accounts.json`
- Passwords: Windows Credential Manager (never in the JSON)
- Login: closes all Riot/League processes, clears the saved "stay signed in" session,
  starts the Riot Client, waits for its window, then types username → Tab → password → Enter.
  League starts automatically afterwards (toggle in Settings).

## Tips

- If the typing happens before the login screen is ready, raise the delay in Settings (⚙).
- Don't touch mouse/keyboard for the few seconds while it types.
- Double-click a card to log in.
- Accounts with 2FA still need the code entered manually.
