# Spec: encrypted vault + GitHub sync

## Goal

Today account metadata lives in `%APPDATA%\LolAccountLauncher\config\accounts.json`
and passwords in Windows Credential Manager, so nothing follows the user to a
second PC. Replace that with **one encrypted vault file** (accounts *and*
passwords) protected by a **master password**, kept locally and synced to a
**private GitHub repo** through the GitHub REST API. No extra tools installed.

Single user, 1–3 PCs, ~5–30 accounts. Proportionality: handle what a real user
hits (offline start, edits on two PCs, expired token, wrong password); do not
build multi-user or real-time machinery.

## Files (all under `store::data_dir()` = `%APPDATA%\LolAccountLauncher\config\`)

| File | Contents | Synced |
|---|---|---|
| `settings.json` | `Settings` (unchanged struct: riot path, delay, launch_league, close_after_login) + `sync: SyncConfig` | no — per machine |
| `vault.lolvault` | encrypted vault, envelope below | yes (this exact file is what goes to GitHub) |
| `accounts.json` | legacy; read only for migration, then renamed `accounts.json.migrated` | no |

Credential Manager (keyring service `lol-account-launcher`) keeps only:
- `github-token` — the GitHub token.
- `vault-key` — the remembered derived key, only if "Remember on this PC" is on.
  Stored as base64 of `salt || key` (16 + 32 bytes) so a key derived for an old
  salt is recognisably stale.

Legacy per-account keyring entries (account id as user) are deleted after a
verified migration.

`SyncConfig` (in `settings.json`, `#[serde(default)]`):
```rust
struct SyncConfig {
    repo: String,            // "owner/name", empty = sync off
    path: String,            // default "vault.lolvault"
    branch: String,          // default "" = repo default branch
    last_remote_sha: String, // blob sha of the remote file we last merged
    pending_push: bool,      // local has changes not yet pushed
    last_sync: Option<u64>,  // unix secs of last successful sync
}
```

## Vault envelope — PERSISTED FORMAT, must be exact

`vault.lolvault` is UTF-8 JSON:
```json
{
  "format": "lolvault",
  "version": 1,
  "kdf": { "alg": "argon2id", "m_kib": 65536, "t": 3, "p": 1, "salt": "<b64 16 bytes>" },
  "cipher": "xchacha20poly1305",
  "nonce": "<b64 24 bytes>",
  "ciphertext": "<b64>"
}
```
- base64 = standard alphabet with padding.
- Key = Argon2id(master_password UTF-8, salt, m_kib, t, p) → 32 bytes, params
  read from the file (never hard-coded on decrypt) so they can be raised later.
- AAD = the bytes `lolvault-v1`.
- Fresh random nonce on **every** encryption. Salt is created with the vault and
  only changes when the master password changes.
- Readers reject `format != "lolvault"` or `version > 1` with a clear message
  ("vault was made by a newer version of the launcher").
- Plaintext = JSON of:
```rust
struct VaultContents {
    accounts: Vec<VaultAccount>,
}
struct VaultAccount {
    id: String,
    label: String,
    username: String,
    password: String,
    region: String,
    note: String,
    last_used: Option<u64>,
    updated_at: u64,   // unix secs; bumped on create/edit/delete, NOT on login
    deleted: bool,     // tombstone; password/username cleared when deleted
}
```
All fields `#[serde(default)]` except `id`. Tombstones are never shown in the UI.
Tombstones older than 90 days are dropped on save (cheap; keeps the file small).
In-memory `password` fields and the derived key use `zeroize::Zeroizing` where
practical; no heroic effort beyond that.

## Merge (pure function, `vault::merge(local, remote) -> VaultContents`)

Union by `id`:
- only on one side → take it.
- on both → take the side with greater `updated_at` (tie: prefer local);
  then set `last_used = max(local.last_used, remote.last_used)`.
- Output sorted by `id` for deterministic bytes-before-encryption (not required
  for correctness, makes tests simple).

This gives: add on PC A + add on PC B → both kept; delete on A, untouched on B →
stays deleted; edit on both → newer edit wins. Accepted limitation: two edits to
the same account within the same second on two PCs — local wins. Clock skew
between PCs only matters for concurrent edits of the same account; accepted.

## GitHub remote

Use the Contents API with a fine-grained personal access token (user creates
it with access to **one** repo, permission *Contents: Read and write*).

- `GET /repos/{owner}/{repo}/contents/{path}[?ref={branch}]`
  → 200 `{content (b64 with newlines), sha}`, 404 = no file yet.
- `PUT /repos/{owner}/{repo}/contents/{path}` body
  `{message: "Update vault", content: b64, sha?: <last sha>, branch?}`
  → 200/201 returns `content.sha`. **409 or 422 with a sha mismatch = conflict.**
  Works on an empty repo (creates the first commit).
- Headers: `Authorization: Bearer <token>`, `Accept: application/vnd.github+json`,
  `X-GitHub-Api-Version: 2022-11-28`, `User-Agent: lol-account-launcher`.
- Error mapping (user-facing text):
  401 → "GitHub token invalid or expired — paste a new one in Settings";
  403/404 on the repo → "Repo not found or token has no access to it";
  network error → "Offline — changes saved locally, will sync later".
- HTTP client: `ureq` (blocking, rustls) on a background thread. 15 s timeout.

Abstract behind a trait so the sync engine is testable with an in-memory fake:
```rust
trait Remote {
    fn get(&self) -> Result<Option<(Vec<u8>, String)>, RemoteError>; // (bytes, sha)
    fn put(&self, bytes: &[u8], prev_sha: Option<&str>) -> Result<String, RemoteError>; // new sha
}
enum RemoteError { Conflict, Auth, NotFound, Network(String), Other(String) }
```

## Sync engine (`sync::sync_once`)

Input: `&dyn Remote`, the unlocked key + salt + KDF params, local `VaultContents`,
`last_remote_sha`, `pending_push`. Output: merged `VaultContents`, new
`last_remote_sha`, whether anything changed, or an error.

```
remote = get()
if remote is None:
    if local has any account or pending_push: put(encrypt(local), None) -> sha
    return
(bytes, sha) = remote
if sha == last_remote_sha:
    merged = local
    need_push = pending_push
else:
    remote_contents = decrypt(bytes)        # NeedsPassword error if salt differs
    merged = merge(local, remote_contents)
    need_push = merged != remote_contents   # compare after sorting by id
if need_push:
    put(encrypt(merged), Some(sha)) -> new sha
    on Conflict: restart from the top, max 3 attempts, then error
return (merged, sha_now, changed = merged != local)
```
- Remote salt differs from ours (master password changed on another PC) →
  return `NeedsPassword`; the UI shows the unlock prompt for the remote vault,
  then the user's vault adopts the remote salt/key.
- The engine never writes files; the caller persists.

### Threading in the UI
- One background sync at a time (`Arc<Mutex<SyncState>>`). The UI thread takes a
  snapshot (contents + a `generation` counter), the worker runs `sync_once`,
  returns the result. On completion, if `generation` is unchanged the UI adopts
  the merged contents; if the user edited meanwhile, it merges the result into
  the current local contents (`merge(current, merged)`) and marks `pending_push`.
- Triggers: after unlock (startup), after every save (debounced ~2 s), and the
  "Sync now" button. No periodic polling.

## UI

### Startup states
1. **No vault, legacy `accounts.json` with accounts** → *Migrate* screen:
   "Set a master password" (+confirm, min 8 chars, "Remember on this PC"
   checkbox default **on**). On submit: read every legacy password from the
   keyring; accounts whose password is missing are migrated with an empty
   password and listed in the status line. Write the vault, read it back and
   decrypt to verify, then delete the legacy keyring entries and rename
   `accounts.json` → `accounts.json.migrated`. Settings move to `settings.json`.
2. **No vault, nothing legacy** → *Welcome* screen with two choices:
   "Create new vault" (set master password) or "Connect to existing GitHub
   vault" (repo + token → download → unlock with master password).
3. **Vault exists** → try remembered key; if it decrypts, go straight in.
   Otherwise *Unlock* screen (password field + remember checkbox, Enter submits,
   "Wrong master password" on failure).

Argon2 runs on the UI thread with a spinner frame first (≈0.3–0.5 s); acceptable.

### Main screen
Unchanged except: login reads the password from the vault instead of the
keyring; add/edit/delete set `updated_at` and write the vault; delete writes a
tombstone. Status bar right side shows sync state: "Synced 2m ago" /
"Syncing…" / "Offline" / "Sync error" (hover for detail).

### Settings additions
- **Cloud sync (GitHub)**: repo field `owner/name`, token field (masked; saved to
  keyring on Save; shown as "token saved" when present), "Connect & sync"
  button, "Sync now", "Disconnect" (clears repo + token; keeps local vault).
  Short help text: create a private repo, then a fine-grained token at
  github.com/settings/personal-access-tokens with only that repo and
  *Contents: Read and write*.
- **Master password**: "Change master password" (old, new, confirm) → new salt,
  re-encrypt, update remembered key, push.
- "Forget this PC" → deletes the remembered key.
- Info line: paths of the local files.

## Crates to add
`argon2`, `chacha20poly1305` (XChaCha20Poly1305), `rand` or `getrandom`,
`base64`, `ureq` (rustls, json off is fine — use serde_json), `zeroize`.
Use current versions; let cargo resolve.

## Modules
- `src/vault.rs` — envelope, encrypt/decrypt, KDF, `VaultContents`, `merge`,
  tombstone pruning. Pure, no I/O except a `read_file/write_file` pair
  (atomic tmp+rename like today's `Data::save`).
- `src/sync.rs` — `Remote` trait, `GitHubRemote`, `sync_once`, `RemoteError`.
- `src/store.rs` — `Settings`, `SyncConfig`, paths, keyring helpers
  (token, remembered key, legacy password read/delete), legacy load, migration.
- `src/main.rs` — screens and wiring.

## Tests (cargo test, no network)
- vault: roundtrip; wrong password fails; tampered ciphertext fails; tampered
  envelope field (e.g. version 2) rejected; two encryptions of same contents
  differ (fresh nonce); decrypt uses params from the file.
- merge: one-sided adds; newer edit wins; delete beats older edit, older delete
  loses to newer edit; `last_used` = max; tie prefers local; pruning drops only
  tombstones > 90 days.
- sync_once with an in-memory fake Remote: empty remote → push; remote ahead →
  pull+merge; both changed → merged and pushed; conflict on first put → retries
  and succeeds; 3 conflicts → error; salt differs → NeedsPassword; Auth/Network
  errors surface unchanged and leave local intact.
- migration: given a temp dir with legacy accounts.json and a fake password
  source (closure / trait, not the real keyring), produces a vault with the
  right accounts and passwords and renames the legacy file.
- GitHub client: parse a captured GET response JSON (content with embedded
  newlines) and map status codes → RemoteError; no live calls in tests.

## Out of scope
Multiple vaults, sharing, auto-lock timers, periodic background polling,
2FA codes, macOS.
