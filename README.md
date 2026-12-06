# Account Launcher (League of Legends)

Save multiple Riot accounts and log in with one click.

## Download

Grab `Account Launcher.exe` (or the zip) from the
[latest release](https://github.com/Kalleculated/lol-account-launcher/releases/latest) — no install needed.
The exe isn't code-signed, so Windows SmartScreen may warn the first time: **More info → Run anyway**.

Not affiliated with or endorsed by Riot Games. It types your login into the Riot Client for you;
use at your own risk. For rank refresh, use your own Riot API key (Settings); never share it.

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

- Switching accounts while already logged in is fine: the Riot Client and League are
  closed first and the launcher waits until they are gone. If a game is running, it asks
  before closing it.

## Ranks

- Accounts are shown by their Riot ID (Name#TAG). With "Start League after login" on,
  rank (Solo/Flex), LP, wins/losses, win rate and level are read from the
  League client after each login, and the Riot ID is filled in automatically.
- Cards show the equipped summoner icon with the level, then #TAG · server · rank crest.
  Icons and crests are fetched once from CommunityDragon and cached in
  `%APPDATA%olaccountlaunchernfigicons`.
- Optional: paste a Riot API key (developer.riotgames.com) in Settings to refresh all
  accounts with a Riot ID at once (🔄 in the header, and automatically every 30 min on
  start). Personal dev keys expire after 24 h. The key stays in Windows Credential
  Manager and is never synced or committed.

## Updates

The launcher checks GitHub for a newer release on start (Settings can turn this off). When one is
out, an **Update** button appears top right: it downloads the new exe, checks it against the
SHA-256 checksum GitHub publishes for the release, swaps it in and restarts. The download icon
next to the gear checks by hand. If the exe sits in a protected folder (e.g. Program Files), the
swap fails; then download the release manually.

## Profile links

Settings → Profile links adds buttons next to Play that open an account on DPM.LOL, DeepLoL,
U.GG, OP.GG or League of Graphs. They show for accounts with a Riot ID (and a region, except
DPM). Site icons are fetched once via Google's favicon service and cached.

## Tray

The launcher puts an icon in the notification area. Left-click shows the window; right-click
opens a menu with: Show/Hide, Quick login (pinned and recent accounts), Play last account,
Refresh ranks (with a Riot API key), Sync now (with cloud sync), Lock vault, Check for updates,
Start with Windows, and Quit. Quick login on a locked vault opens the window to unlock first.

Settings:

- **Close to tray** (on by default): the X button hides the window; Quit from the tray menu exits.
  This also applies to "Close launcher after login".
- **Start minimized to tray**: start without showing the window.
- **Start with Windows**: adds an entry under `HKCU\…\CurrentVersion\Run` that starts the launcher
  in the tray. Moving the exe breaks it; toggle it off and on again afterwards.

The window is drawn with OpenGL, which keeps memory low (about 75 MB). If OpenGL can't start
(some remote desktops and virtual machines), the launcher falls back to Direct3D/Vulkan via wgpu
on its own, using more memory. Setting the environment variable `LOLVAULT_RENDERER=wgpu` skips
OpenGL.

## Backup

- Settings → Backup → "Export backup…" writes an encrypted `.lolvault` file (same master
  password). "Import backup…" merges one back in; a backup with another master password
  asks for it.

## Tips

- If the typing happens before the login screen is ready, raise the delay in Settings (gear icon).
- Don't touch mouse/keyboard for the few seconds while it types.
- Accounts with 2FA still need the code entered manually.
- Ctrl+F searches by name, username, Riot ID, region, note or rank (e.g. "gold"); Esc clears.
- The star next to a name (shown on hover) pins the account to the top, under "Pinned".
- The ⋯ menu on a row edits the account or copies its username, password or Riot ID. Copied passwords stay out of the
  Windows clipboard history and are cleared after 30 s.
- To preview the UI with fake data, point `LOLVAULT_DATA_DIR` at an empty folder and run
  `cargo test write_demo_vault -- --ignored`, then start the app with the same variable set.
  That folder gets its own credential entries, so your real vault, token and keys are untouched.
