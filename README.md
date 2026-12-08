# Warded

Save multiple League of Legends accounts, log in with one click and keep an eye on their ranks.
Formerly "Account Launcher": updating keeps your vault, settings and keys.

## Download

Grab `Warded-vX.exe` (or the zip) from the
[latest release](https://github.com/Kalleculated/warded/releases/latest) — no install needed.
The exe isn't code-signed, so Windows SmartScreen may warn the first time: **More info → Run anyway**.

Not affiliated with or endorsed by Riot Games. It fills your login into the Riot Client for you;
use at your own risk. For rank refresh, use your own Riot API key (Settings); never share it.

## Setup

### 1. Create your vault (first start)

1. Start `Warded.exe` and click **Create new vault**.
2. Pick a **master password**. It encrypts all your accounts and passwords. It can't be recovered:
   if you forget it, the vault (and any synced or backed-up copy) can't be opened.
3. Leave **Remember on this PC** on if you only want to type it once per PC. The derived key is
   then kept in Windows Credential Manager; Settings → **Forget this PC** undoes that.
4. Click **Add account** and enter username, password and (optionally) Riot ID `Name#TAG` and
   region. The Riot ID is filled in after the first login if you leave it empty.

### 2. Optional: sync the vault between PCs with GitHub

The launcher can keep the encrypted vault file in a **private** GitHub repo. GitHub only ever sees
the encrypted file; your master password never leaves the PC.

**Create the repo**

1. Sign in on [github.com](https://github.com) (free account is enough).
2. Go to [github.com/new](https://github.com/new).
3. Name it e.g. `lol-vault`, set it to **Private**, and click **Create repository**. No README or
   other files are needed.

**Create an access token** (lets the launcher read and write only that repo)

1. Open [github.com/settings/personal-access-tokens/new](https://github.com/settings/personal-access-tokens/new)
   (Settings → Developer settings → Personal access tokens → **Fine-grained tokens** →
   **Generate new token**).
2. **Token name**: e.g. `Warded`. **Expiration**: your choice; when it runs out, sync
   stops until you paste a new token.
3. **Repository access**: **Only select repositories** → pick your `lol-vault` repo.
4. **Permissions** → **Repository permissions** → **Contents**: **Read and write**. Nothing else
   is needed (Metadata: Read-only is added automatically).
5. Click **Generate token** and copy it (starts with `github_pat_`). GitHub shows it only once.

**Connect the launcher**

- *First PC (vault already created):* Settings → **Cloud sync (GitHub)** → enter the repo as
  `yourname/lol-vault` (the full `https://github.com/...` URL works too), paste the token and
  click **Connect & sync**. The vault is uploaded as `vault.lolvault`.
- *Other PCs:* on the first start click **Connect to GitHub vault** instead of creating one,
  enter the same repo and token, and unlock with your master password.

After that every change syncs on its own (also **Sync now** in Settings or the tray menu). Each
sync is a commit, so older versions stay in the repo history. The token is stored in Windows
Credential Manager, not in the repo or `settings.json`. When it expires, paste a new one under
Settings → **Replace token**. Keep the repo private and don't share the token.

### 3. Optional: Riot API key for rank refresh

Without a key, rank, LP and level update each time you log in with "Start League after login"
on. With a key, the refresh button in the header updates all accounts with a Riot ID at once
(and runs on start if the last refresh is older than 30 minutes).

1. Go to [developer.riotgames.com](https://developer.riotgames.com) and click **Login** to sign in
   with any Riot account (accept the developer terms on first sign-in).
2. On your dashboard, under **Development API Key**, tick the captcha and click
   **Regenerate API Key** if the key is expired, then copy the key (starts with `RGAPI-`).
3. In the launcher: Settings → **Riot API key (rank refresh)** → paste it and click **Save**.

The development key expires **24 hours** after it was generated: then repeat step 2 and paste the
new key. For a key that doesn't expire, you can apply for a **Personal API Key** on the same site
(**Register Product** → Personal API Key; Riot reviews it, which can take a while). The key stays
in Windows Credential Manager on this PC only: it's never synced, backed up or written to a file.
Don't share it or post it anywhere.

## Build (Windows)

```
cargo build --release
```

Binary: `target\release\warded.exe`

## How it works

- Accounts **and** passwords live in one encrypted vault:
  `%APPDATA%\LolAccountLauncher\config\vault.lolvault`
  (master password -> Argon2id -> XChaCha20-Poly1305). Settings: `settings.json` next to it.
  The folder keeps the app's old name, so versions before and after the rename share it.
- "Remember on this PC" stores the derived key in Windows Credential Manager, so you
  only type the master password once per PC.
- Optional sync to a private GitHub repo: see [Setup](#2-optional-sync-the-vault-between-pcs-with-github).
- Old installs (accounts.json + per-account Credential Manager entries) are migrated on
  first start after you set a master password.
- Login: closes all Riot/League processes, clears the saved "stay signed in" session,
  starts the Riot Client, waits for its login form and fills username and password through
  Windows UI Automation, then presses Sign in. This runs in the background: the Riot window
  doesn't need focus, so you can keep working in another window. If the form can't be filled
  that way, the launcher falls back to focusing the window and typing
  username → Tab → password → Enter. League starts automatically afterwards (toggle in Settings).
  If the Riot Client closes right after starting, or its window doesn't open within 45 seconds,
  the launcher restarts it once before giving up.
- After Sign in, the launcher asks the Riot Client (its local API) whether the login went
  through and shows the answer: a wrong username or password, too many attempts (Riot blocks
  logins for a while), a ban or another error from Riot, or that Riot wants a 2FA code.
  While it waits for the code you can start another account; closing the Riot Client or
  pressing Back ends the wait.
- With "Start League after login" on, the launcher asks the Riot Client to start League once
  the login went through, in case the client only opened the League page.

- Switching accounts while already logged in is fine: the Riot Client and League are
  closed first and the launcher waits until they are gone. If a game is running, it asks
  before closing it.

## Ranks

- Accounts are shown by their Riot ID (Name#TAG). With "Start League after login" on,
  rank (Solo/Flex), LP, wins/losses, win rate and level are read from the
  League client after each login, and the Riot ID is filled in automatically.
- Cards show the equipped summoner icon with the level, then #TAG · server · rank crest, LP
  and the last 5 games; wins/losses and win rate are in the details.
  Icons and crests are fetched once from CommunityDragon and cached in
  `%APPDATA%\LolAccountLauncher\config\icons`.
- Recent form: dots after the LP for the last 5 Solo/Duo games, oldest left (green win, red
  loss, gray remake); the card's details list each game. They come from the League client at each
  login with "Start League after login" on, and from the Riot API on each refresh (one request
  per account, plus one per game not seen before).
- Decay warning (Diamond and above, Solo/Duo only): the League client reports how many days
  are banked before LP starts to decay, read at each login with "Start League after login" on.
  From 7 days left the card shows "Decay in Nd" (red from 3 days, "Decaying" at 0); the card's
  details always show the days banked. A newer Solo/Duo game seen with the Riot API adds one
  game's days (Diamond 7, max 28; Master+ 1, max 14). For lower tiers the details say they
  can't decay.
- Details: a click on a card (outside its buttons) or the arrow at its right folds out Solo/Duo
  and Flex (rank, wins/losses, decay, MMR estimate), the LP chart, the recent Solo/Duo games
  (champion, result, K/D/A, CS per minute, length) and the account's note. Open cards stay open
  after a restart. To fold cards with the arrow only, turn off Settings → **Click a card to show
  its details**.
- LP history: each rank update (League client at login, or Riot API refresh) records the
  Solo/Duo rank when it changed. The details show it as a chart with tier borders, the peak rank and the LP
  gained or lost in the last 7 and 30 days. Riot doesn't publish past LP, so the chart starts
  from the last rank already saved and fills in from the next rank change on.
- Recent games saved before the details existed show "—" until the next refresh or login
  fetches them again.
- Optional: a Riot API key refreshes all accounts with a Riot ID at once: see
  [Setup](#3-optional-riot-api-key-for-rank-refresh).

### Estimated MMR

With a Riot API key, each refresh also estimates the account's MMR from its last 5 ranked games
(Solo/Duo only, never Flex): the average current Solo/Duo rank of the other players in those
games, with every ranked player counting once. Other MMR sites work along the same lines, but
their exact methods aren't published. After the recent games, the card shows "MMR" with the
estimated rank's crest and division (e.g. Emerald crest and "I"; no LP), colored by tier. The
card's details show it with LP and a green up or red down arrow when it's a division (100 LP) or
more above or below the account's Solo/Duo rank. Hovering either explains it (lobby rank with LP,
wins/losses in those games, how far from your rank). Riot doesn't publish MMR, so this is
only a guess, based on the players' ranks now (not at game time). Unranked players are left out,
and a game counts only with at least 3 ranked players.

Each new game costs about 10 extra API requests per account (match + the other players' ranks);
games already looked up aren't fetched again. The first refresh after updating looks up all 5
games. The launcher spaces requests out to stay within the development key's limits, so
refreshing many accounts after new games can take a few minutes. Turn it off under Settings →
Riot API key → **Estimate MMR from the last ranked games**.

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

- You can use other windows while it logs in. Only if it falls back to typing (the Riot window
  comes to the front), don't touch mouse/keyboard for the few seconds while it types.
- Accounts with 2FA still need the code entered in the Riot Client; the launcher says when
  Riot is waiting for it and carries on (League start, rank) once the code is in.
- Only one launcher can be open at a time; starting it again brings up the window of the one
  that's already running (also when it sits in the tray).
- Ctrl+F searches by name, username, Riot ID, region, note or rank (e.g. "gold"); Esc clears.
- The star next to a name (shown on hover) pins the account to the top, under "Pinned".
- The Sort menu next to search orders accounts by last played, rank (Solo/Duo, then Flex), MMR
  estimate or name. Pinned accounts stay on top, sorted the same way. The choice is remembered.
- The ⋯ menu on a row edits the account or copies its username, password or Riot ID. Copied passwords stay out of the
  Windows clipboard history and are cleared after 30 s.
- To preview the UI with fake data, point `LOLVAULT_DATA_DIR` at an empty folder and run
  `cargo test write_demo_vault -- --ignored`, then start the app with the same variable set.
  That folder gets its own credential entries, so your real vault, token and keys are untouched.

## License

[MIT](LICENSE)

The app's font is [Plus Jakarta Sans](https://github.com/tokotype/PlusJakartaSans) by Tokotype,
under the SIL Open Font License 1.1 ([assets/fonts/OFL.txt](assets/fonts/OFL.txt)).
