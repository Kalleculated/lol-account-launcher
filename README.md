# Warded

Warded stores your League of Legends accounts, logs you in with one click and shows each
account's rank. It used to be called "Account Launcher". Updating from it keeps your vault,
settings and keys.

## Download

Download `Warded-vX.exe` or the zip from the
[latest release](https://github.com/Kalleculated/warded/releases/latest). There is nothing to
install. The exe isn't code-signed, so Windows SmartScreen may warn you the first time. Click
**More info**, then **Run anyway**.

Warded is not affiliated with or endorsed by Riot Games. It types your login into the Riot Client
for you. Use it at your own risk. Rank refresh needs your own Riot API key (Settings). Never
share that key.

## Setup

You don't need to follow this section by hand. Warded walks you through every step when you
start it: after you create your vault, a setup guide takes you through GitHub sync and the Riot
API key, with buttons that open the right pages. You can skip either step. The steps below are
here for reference.

### 1. Create your vault (first start)

1. Start `Warded.exe` and click **Create new vault**.
2. Pick a **master password**. It encrypts all your accounts and passwords. It can't be
   recovered. If you forget it, neither the vault nor any synced or backed-up copy can be opened.
3. Leave **Remember on this PC** on to type the master password only once per PC. Warded then
   keeps the derived key in Windows Credential Manager. Settings → **Forget this PC** removes it.
4. Click **Add account** and enter the username and password. The Riot ID (`Name#TAG`) and region
   are optional. If you leave the Riot ID empty, Warded fills it in after the first login.

### 2. Optional: sync the vault between PCs with GitHub

Warded can store the encrypted vault file in a **private** GitHub repo. GitHub only gets the
encrypted file. Your master password stays on your PC.

**Create the repo**

1. Sign in on [github.com](https://github.com). A free account works.
2. Go to [github.com/new](https://github.com/new).
3. Name the repo, for example `lol-vault`, set it to **Private** and click **Create repository**.
   You don't need a README or any other files.

**Create an access token**

The token lets Warded read and write that one repo and nothing else.

1. Open [github.com/settings/personal-access-tokens/new](https://github.com/settings/personal-access-tokens/new).
   The same page is under Settings → Developer settings → Personal access tokens →
   **Fine-grained tokens** → **Generate new token**.
2. **Token name**: for example `Warded`. **Expiration**: any. When the token expires, sync stops
   until you paste a new one.
3. **Repository access**: **Only select repositories**, then pick your `lol-vault` repo.
4. **Permissions** → **Repository permissions** → **Contents**: **Read and write**. Nothing else
   is needed. GitHub adds Metadata: Read-only by itself.
5. Click **Generate token** and copy it. It starts with `github_pat_`, and GitHub shows it only
   once.

**Connect Warded**

- *First PC, with a vault already created:* open Settings → **Cloud sync (GitHub)**. Enter the
  repo as `yourname/lol-vault` (the full `https://github.com/...` URL also works), paste the token
  and click **Connect & sync**. Warded uploads the vault as `vault.lolvault`.
- *Other PCs:* on the first start, click **Connect to GitHub vault** instead of creating a vault.
  Enter the same repo and token, then unlock with your master password.

From then on, every change syncs automatically. You can also sync by hand with **Sync now** in
Settings or the tray menu. Each sync is a commit, so the repo history keeps older versions. The
token is stored in Windows Credential Manager, not in the repo or in `settings.json`. When it
expires, paste a new one under Settings → **Replace token**. Keep the repo private and don't share
the token.

### 3. Optional: Riot API key for rank refresh

Without a key, rank, LP and level update each time you log in with "Start League after login"
turned on. With a key, the refresh button in the header updates every account that has a Riot ID.
While it runs, the button turns into a ring that fills as accounts finish; hover over it to see
which account it's on. Warded also refreshes on start if the last refresh is more than 30 minutes old.

1. Go to [developer.riotgames.com](https://developer.riotgames.com), click **Login** and sign in
   with any Riot account. Accept the developer terms the first time.
2. On your dashboard, under **Development API Key**, tick the captcha. If the key has expired,
   click **Regenerate API Key**. Copy the key. It starts with `RGAPI-`.
3. In Warded, open Settings → **Riot API key (rank refresh)**, paste the key and click **Save**.

A development key expires **24 hours** after it was generated. After that, repeat step 2 and paste
the new key. For a key that doesn't expire, apply for a **Personal API Key** on the same site
(**Register Product** → Personal API Key). Riot reviews each application, which can take a while.
The key is stored in Windows Credential Manager on this PC only. It is never synced, backed up or
written to a file. Don't share it or post it anywhere.

## Build (Windows)

```
cargo build --release
```

The binary is `target\release\warded.exe`.

## How it works

- Accounts and passwords are stored in one encrypted vault file,
  `%APPDATA%\LolAccountLauncher\config\vault.lolvault`. The master password goes through Argon2id,
  and the vault is encrypted with XChaCha20-Poly1305. Settings are in `settings.json` in the same
  folder. The folder still has the app's old name, so versions from before and after the rename
  use the same data.
- "Remember on this PC" stores the derived key in Windows Credential Manager, so you type the
  master password only once per PC.
- The vault can sync to a private GitHub repo. See
  [Setup](#2-optional-sync-the-vault-between-pcs-with-github).
- Older installs kept accounts in `accounts.json` and each password in its own Credential Manager
  entry. Warded moves these into the vault on the first start after you set a master password.
- Logging in works like this:
  1. Warded closes all Riot and League processes and clears the saved "stay signed in" session.
  2. It starts the Riot Client and waits for the login form.
  3. It fills in the username and password through Windows UI Automation and presses Sign in.
     This doesn't need the Riot window to have focus, so you can keep working in another window.
     If UI Automation can't fill the form, Warded focuses the window and types the username, Tab,
     the password and Enter.
  4. League starts afterwards. You can turn that off in Settings.

  If the Riot Client closes right after starting, or its window doesn't open within 45 seconds,
  Warded restarts it once. If that fails too, it stops and shows an error.
- After Sign in, Warded asks the Riot Client's local API whether the login worked and shows the
  result. Possible results are a wrong username or password, too many attempts (Riot then blocks
  logins for a while), a ban, another error from Riot, or a request for a 2FA code. While Riot
  waits for the code you can start another account. Closing the Riot Client or pressing Back stops
  the wait.
- With "Start League after login" on, Warded asks the Riot Client to start League once the login
  has worked. This covers the case where the client only opens the League page. If League is
  updating (the client shows "Updating" instead of Play), Warded waits until the update is done
  and then starts League.
- **Close the Riot Client to its tray after login** (off by default): as soon as League starts,
  Warded closes the Riot Client's window. The client keeps running in its tray. Without "Start
  League after login" it closes the window right after the login.
  - **Shut it down completely once League has loaded** (shown when the setting above is on):
    Warded ends RiotClientServices.exe and its window processes once the League client has
    finished loading (its local API reports the login done and play available). Closing it
    earlier breaks the League login. This frees memory, but the next login or game launch has
    to start the Riot Client again.
- You can switch accounts while logged in. Warded closes the Riot Client and League first and
  waits until they have exited. If a game is running, it asks before closing it.
- The status bar shows at the bottom left whether the Riot Client is running and which Riot ID
  the League client is signed in to ("In game" while a game runs). Warded checks every 3 seconds;
  the Riot ID comes from the League client's local API.

## Ranks

- Accounts are listed by Riot ID (Name#TAG). With "Start League after login" on, Warded reads the
  rank (Solo/Duo and Flex), LP, wins and losses, win rate and level from the League client after
  each login. It also fills in the Riot ID.
- Each card shows the summoner icon with the account level, then the #TAG, server, rank crest, LP
  and the last 5 games. Wins, losses and win rate are in the details. Icons and crests are
  downloaded once from CommunityDragon and cached in
  `%APPDATA%\LolAccountLauncher\config\icons`.
- **Recent form**: dots after the LP show the last 5 Solo/Duo games, oldest on the left. Green is a
  win, red a loss, gray a remake. The card's details list each game. The games come from the League
  client at each login (with "Start League after login" on) and from the Riot API on each refresh.
  A refresh costs one request per account plus one per game Warded hasn't seen yet.
- **Decay warning** (Diamond and above, Solo/Duo only): at each login with "Start League after
  login" on, the League client reports how many days are banked before LP starts to decay. With 7
  or fewer days left, the card shows "Decay in Nd". It turns red at 3 days and reads "Decaying" at
  0. The card's details always show the banked days. When the Riot API finds a newer Solo/Duo
  game, Warded adds that game's days: 7 in Diamond (up to 28), 1 in Master and above (up to 14).
  For lower tiers the details say that the rank can't decay.
- **Season countdown**: at each login with "Start League after login" on, the League client also
  reports when the ranked season ends on that account's server. The status bar then shows
  "Ranked season ends in N days". It turns orange in the last week and red on the last day. Hover
  over it for the exact time per server and when the next season starts.
- **Details**: click a card outside its buttons, or the arrow on its right, to open the details.
  They show Solo/Duo and Flex (rank, wins and losses, decay, MMR estimate), the LP chart, the
  recent Solo/Duo games (champion, result, K/D/A, CS per minute, length) and the account's note.
  Open cards stay open after a restart. To open cards only with the arrow, turn off Settings →
  **Click a card to show its details**.
- **LP history**: whenever the Solo/Duo rank changes (read from the League client at login or from
  a Riot API refresh), Warded records it. The details show a chart with tier borders, the peak
  rank and the LP won or lost in the last 7 and 30 days. Riot doesn't publish past LP, so the chart
  starts at the last saved rank and grows from the next change on.
- Recent games saved before the details view existed show "—" until the next refresh or login
  downloads them again.
- A Riot API key lets you refresh every account with a Riot ID at once. See
  [Setup](#3-optional-riot-api-key-for-rank-refresh).

### Estimated MMR

With a Riot API key, each refresh also estimates the account's MMR from its last 5 ranked Solo/Duo
games. Flex games are never used. The estimate is the average current Solo/Duo rank of the other
players in those games, counting each ranked player once. Other MMR sites use similar methods, but
they don't publish the details.

The card shows "MMR" after the recent games, with the estimated rank's crest and division (for
example an Emerald crest and "I", without LP), colored by tier. The details show the estimate with
LP. A green up arrow or red down arrow appears when it is at least one division (100 LP) above or
below the account's Solo/Duo rank. Hover over either one for an explanation: the lobby rank with
LP, the wins and losses in those games and the distance from your rank.

Riot doesn't publish MMR, so this is only an estimate. It uses the players' current ranks, not
their ranks at the time of the game. Unranked players are left out, and a game only counts if it
had at least 3 ranked players.

Each new game costs about 10 extra API requests per account: the match itself and the other
players' ranks. Games that were already looked up aren't fetched again. The first refresh after
updating looks up all 5 games. Warded spaces out requests to stay within the development key's
rate limits, so refreshing many accounts after new games can take a few minutes. To turn the
estimate off, use Settings → Riot API key → **Estimate MMR from the last ranked games**.

### Champion mastery

- **Top champions**: each card shows the account's top 3 champions by mastery points. Hover over a
  champion for its name, mastery level and points. They hide on narrow windows so the Riot ID and
  the profile link buttons keep their room. To hide them, turn off Settings → **Show each account's
  top 3 champions on its card**.
- **Mastery across all accounts**: the trophy button in the top bar opens a summary of every
  account. It shows the total mastery points, the mastery score (all champion levels added), how
  many champions you've played and how many accounts have mastery data. Below that is a list of
  champions, with a bar split by account, the total points and a combined mastery level: the level
  all accounts' points together would reach on one account, by Riot's point thresholds (Marks of
  Mastery aren't counted). Hover over a champion to see each account's own level and points. Search
  with Ctrl+F and sort by points, level, number of accounts or name. Esc goes back.
- The list shows champions with a combined level of 7 or higher by default. Pick
  another level, or **Mastery: all**, from the menu next to the search; the choice is remembered.
  Game-mode copies of champions (like the ones in Swarm) aren't counted as champions of their own.
- Mastery is read from the League client at each login (with "Start League after login" on) and
  from the Riot API on each refresh, which costs one extra request per account. Champion names and
  icons come from CommunityDragon; the name list is cached and refreshed every 3 days.

## Updates

On start, Warded checks GitHub for a newer release. You can turn this off in Settings. If there is
one, an **Update** button appears in the top right. It downloads the new exe, checks it against the
SHA-256 checksum GitHub publishes for the release, replaces the old exe and restarts. The download
icon next to the gear runs the check by hand. If the exe is in a protected folder such as Program
Files, Warded can't replace it, and you need to download the release yourself.

## Profile links

Settings → Profile links adds buttons next to Play that open an account on DPM.LOL, DeepLoL,
U.GG, OP.GG or League of Graphs. The buttons appear for accounts with a Riot ID. All sites except
DPM.LOL also need a region. Site icons are downloaded once through Google's favicon service and
cached.

## Tray

Warded adds an icon to the notification area. Left-click it to show the window. Right-click it for
a menu with Show/Hide, Quick login (pinned and recent accounts), Play last account, Refresh ranks
(needs a Riot API key), Sync now (needs cloud sync), Lock vault, Check for updates, Start with
Windows and Quit. Quick login on a locked vault opens the window so you can unlock it first.

Settings:

- **Close to tray** (on by default): the X button hides the window, and Quit in the tray menu
  exits. "Close Warded to tray after login" hides it in the tray after a successful login, whether
  or not this is on.
- **Start minimized to tray**: Warded starts without showing the window.
- **Start with Windows**: adds an entry under `HKCU\…\CurrentVersion\Run` that starts Warded in the
  tray. If you move the exe, the entry stops working. Turn the setting off and on again to fix it.

The window is drawn with OpenGL, which keeps memory use at about 75 MB. If OpenGL can't start,
which happens on some remote desktops and virtual machines, Warded switches to Direct3D or Vulkan
through wgpu. That uses more memory. Set the environment variable `LOLVAULT_RENDERER=wgpu` to skip
OpenGL.

## Auto-lock

Settings → Master password → Auto-lock locks the vault on its own:

- **Lock when there is no keyboard or mouse input for** 5, 10, 15 or 30 minutes, 1 or 2 hours (on,
  15 minutes by default). Input anywhere on the PC counts, so the vault stays open while you play.
- **Lock when Windows locks** (on by default): Win+L, or the lock screen after sleep.
- **Lock when Windows shuts down, restarts or signs out** (off by default): Warded forgets
  "Remember on this PC" just before Windows ends it, so the next start asks for the master
  password. Without this, a vault that was open opens again on its own after a reboot.

A login that is still running finishes first. Like Lock vault in the tray menu, auto-lock also
forgets "Remember on this PC", so the next unlock needs the master password. Turn both options
off to keep the vault open until you lock it yourself.

## Backup

Settings → Backup → "Export backup…" writes an encrypted `.lolvault` file with the same master
password. "Import backup…" merges a backup into your vault. If the backup has a different master
password, Warded asks for it.

## Tips

- You can use other windows while Warded logs in. The exception is when it has to type the login
  itself and brings the Riot window to the front. Then don't touch the mouse or keyboard for the few
  seconds it takes.
- Accounts with 2FA still need you to enter the code in the Riot Client. Warded tells you when Riot
  is waiting for it, and starts League and reads the rank once the code is in.
- Only one copy of Warded runs at a time. Starting it again brings up the window of the running
  copy, also when it's in the tray.
- Ctrl+F searches by name, username, Riot ID, region, note or rank (for example "gold"). Esc clears
  the search.
- The star next to a name (visible on hover) pins the account to the top, under "Pinned".
- The Sort menu next to the search box sorts accounts by last login, rank (Solo/Duo, then Flex),
  MMR estimate or name. Pinned accounts stay on top and are sorted the same way. Warded remembers
  your choice.
- The ⋯ menu on a row edits the account or copies its username, password or Riot ID. Copied
  passwords are kept out of the Windows clipboard history and cleared after 30 seconds.
- To try the UI with fake data, set `LOLVAULT_DATA_DIR` to an empty folder and run
  `cargo test write_demo_vault -- --ignored`. Then start the app with the same variable set. That
  folder gets its own credential entries, so your real vault, token and keys aren't touched.

## License

[MIT](LICENSE)

The app uses the [Plus Jakarta Sans](https://github.com/tokotype/PlusJakartaSans) font by
Tokotype, under the SIL Open Font License 1.1 ([assets/fonts/OFL.txt](assets/fonts/OFL.txt)).
