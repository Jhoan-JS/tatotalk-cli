# 02 · CLI reference

> Command reference for developers and agents. Every core command accepts `--json` and prints output that can be parsed directly.

---

## 0. Invocation

```bash
tatotalk [global options] <subcommand> [args...]
```

- **Global options:**
  - `--json`: machine-readable JSON. It may appear before or after the subcommand, and it is not swallowed when it is an option value.
  - `--proxy <host:port|none>`: SOCKS5 proxy (falls back to a direct connection on failure), or `none` to force direct.
  - `--dc <host:port>`: DC endpoint to connect to (used when a file lives on another DC).
  - `--tz <±HH:MM>`: display time zone. Default `+08:00` (for example `--tz +00:00`, `--tz -05:00`).
- **State directory:** set with `TATOTALK_HOME` (or `POTATO_CLI_HOME`). If unset, Windows uses `%APPDATA%\tatotalk-cli` and Unix uses `$XDG_DATA_HOME/tatotalk-cli` or `~/.local/share/tatotalk-cli`.
- **AuthKey setup:** extract on Windows (process memory scan), then reuse the same 256-byte `authkey.bin` on Linux/macOS. The Windows PC does not need to stay running. `python scripts/extract-authkey.py` lists candidates and does not write anything. `--save` probes each candidate with a short MTProto handshake (needs network + `tatotalk`) and writes the working key; override with `--index N` (1-based) or `--key-id 0x...`, or use `--no-probe` for the offline pick. `--save-all` writes every candidate. See [04 · Pitfalls §7](04-pitfalls.md).
- **Where `authkey.bin` is loaded from** (first existing 256-byte file wins):
  1. `$TATOTALK_HOME/authkey.bin` or `$POTATO_CLI_HOME/authkey.bin`
  2. Windows: `%APPDATA%\tatotalk-cli\authkey.bin` · Linux/macOS: `$XDG_DATA_HOME/tatotalk-cli/authkey.bin` else `~/.local/share/tatotalk-cli/authkey.bin`
  3. Windows only: `%LOCALAPPDATA%\tatotalk-lab\authkey.bin` (legacy fallback)

- **Debug:** `TATOTALK_DEBUG=1` prints TCP connect, obfuscated2, handshake ping/pong, and frame reads on stderr. `TATOTALK_EXPECT_KEY_ID` aborts when the loaded key id does not match.

---

## 1. Connectivity and identity: `status`

Checks the current `authkey.bin`, the endpoint, `server_salt`, `pts` / `qts`, and the signed-in account.

```bash
tatotalk status
tatotalk --json status
```

JSON example:
```json
{
  "status": "online",
  "protocol": "MTProto 2.0 (obfuscated2 TCP)",
  "endpoint": "13.248.205.64:20334",
  "proxy": "direct",
  "self": "Alice (user_100001)",
  "auth_key_id": "0x0123456789ABCDEF",
  "server_salt": "0x1122334455667788",
  "pts": 12045,
  "qts": 0,
  "seq": 1,
  "unread_count": 0,
  "date": "2026-12-01 10:00:00"
}
```

---

## 2. Peer resolution and lists: `resolve` / `dialogs` / `groups` / `chatinfo` / `members`

### `resolve <name>`
Resolves a display name or username to a canonical `peer` (`channel_<id>` / `chat_<id>` / `user_<id>`) and its `access_hash`.

```bash
tatotalk resolve "Demo Group"
tatotalk --json resolve "Demo Group"
```

### `dialogs [--limit N]`
Lists dialogs with type, unread count, and `@` mention count (`--limit` max `1000`).

```bash
tatotalk dialogs --limit 40
tatotalk --json dialogs --limit 40
```

### `groups` / `pinned` / `unread` / `mentions` / `read` / `readall`
- `tatotalk groups`: counts joined supergroups, channels, and basic groups (private chats excluded).
- `tatotalk pinned`: lists pinned dialogs.
- `tatotalk unread`: summarizes dialogs that have unread messages.
- `tatotalk mentions --peer "Demo Group" [--limit 20]`: unread messages in the group that `@` you.
- `tatotalk read --peer "Demo Group" [--max-id N]`: marks that dialog read (omit `--max-id` to mark everything read).
- `tatotalk readall`: marks every unread dialog read.
- `tatotalk chatinfo --peer "Demo Group"`: dialog details (member count, description, activity).
- `tatotalk members --peer "Demo Group" [--limit 50]`: lists group members (max `200`).

---

## 3. Reading, aggregating, and exporting: `history` / `get` / `digest` / `export` / `search`

### `history`
```bash
tatotalk history --peer "Demo Group" --limit 20
tatotalk history --peer channel_200001 --offset-id 850 --limit 50
tatotalk history --peer "Demo Group" --from 100001 --days 7 --json
tatotalk history --peer "Demo Group" --since "2026-12-01 00:00" --until "2026-12-02 00:00"
```

- `message.id` is always `16`. The number in brackets is the real message id (`real_id`). Pagination and lookups take `real_id`.
- Filters: `--from <user_id>`, `--days N` (`0` means unlimited), `--since`, `--until`, `--offset-id`.

### `get`
Reads one message, including sender name, reply reference, forward source, and media metadata:
```bash
tatotalk get --peer "Demo Group" --id 838 --json
```

### `digest`
Fetches recent messages across dialogs concurrently, grouped by chat, with an incremental watermark:
```bash
tatotalk digest --days 2 --per-chat 30 --chats 60
tatotalk digest --from 100001 --since-last --days 7 --json
tatotalk digest --chat "Demo Group" --since-ts 1733000000
```

- `--since-last`: reads and updates the watermark in `$TATOTALK_HOME/digest-state.json`.
- `--since-ts N`: a stateless timestamp window. It does not read or write the state file, so an external scheduler can call it.

### `export`
Pages through a dialog and writes the history to a file as `txt`, `md`, `json`, or `jsonl` (UTF-8, `--max` cap `100000`):
```bash
tatotalk export --peer "Demo Group" --out history.jsonl --format jsonl --max 5000 --days 30
```

### `search`
```bash
tatotalk search --peer "Demo Group" --query "deploy" --limit 20
tatotalk search --query "release" --from 100001 --offset-id 1000
```
- Without `--peer`, search uses `messages.searchGlobal`.
- The server ignores `from_id` on `messages.search`. With `--from`, the CLI fetches a wider window and filters locally.

---

## 4. Send, edit, delete, and chat management

### `send` / `edit` / `delete` / `forward`
```bash
tatotalk send --peer self --text "hello"
tatotalk send --peer "Demo Group" --text-file report.md --reply-to 838 --json
echo "multi-line text" | tatotalk send --peer self --stdin

tatotalk edit --peer "Demo Group" --id 839 --text "updated text"
tatotalk delete --peer "Demo Group" --id 839,840
tatotalk forward --peer "Group A" --id 62,64 --to "Group B"
```
- `send --json` returns the new message `real_id`. `forward --json` returns `new_real_id`. Both confirm by reading the message back.
- Prefer `--text-file` or `--stdin` for long text. A Windows command line is about 32 KB.

### `pin` / `set-photo` / `draft`
```bash
tatotalk pin --peer "Demo Group" --id 838 --silent
tatotalk pin --peer "Demo Group" --unpin
tatotalk set-photo --peer "Demo Group" --file avatar.jpg
tatotalk draft --peer "Demo Group" --text "pending review"
```
- The server has no cloud drafts (`messages.saveDraft` returns `NOT_IMPLEMENTED`). `draft --text` writes the text to the system clipboard so it can be pasted and sent by hand.

---

## 5. Media upload and resumable download

### `send-photo` / `send-media`
```bash
tatotalk send-photo --peer "Demo Group" --file shot.png --caption "screenshot"
tatotalk send-media --peer "Demo Group" --file package.zip --caption "build artifact"
```
- Uploads in 32 KB parts (`upload.saveFilePart`) with `documentAttributeFilename`, then confirms by reading the message back.

### `download` / `save`
```bash
tatotalk download --peer "Demo Group" --id 822 --out ./downloads/file.zip
tatotalk save --peer "Demo Group" --limit 20 --dated --dir ./archive
```
- `download` streams into `<target>.part`, prints progress to stderr every 8 MB, checks `document.size`, then renames. Re-running the same command resumes. One file is limited by the server's 4-byte offset.
- If `--out` is omitted or is a directory, files land in `$TATOTALK_DOWNLOAD_DIR/<MMDD>/` (default `./downloads/<MMDD>/`).

---

## 6. Daemon collection, local RPC reuse, and anti-revoke

### `daemon`
```bash
tatotalk daemon --interval 5 --sweep 6
tatotalk daemon --interval 10 --sweep 12 --watch-ids 100001,100002
```
- **Anti-revoke collection:** polls every dialog and appends new messages to `$TATOTALK_HOME/msglog/<peer>.jsonl` (rotates above 32 MB and keeps 3 archives).
- **Single-connection local RPC:** on start it binds `127.0.0.1:0`, writes a 32-character random token to `daemon-rpc.json`, and later `send`, `edit`, and `history --json` reuse the daemon's long connection (<150 ms) without kicking the other session.
- **Single instance and self-exit:** `daemon.json` records the live PID so a second instance does not start. If the main loop stalls for more than 180 seconds, the process exits with code 2.
- On Windows, `--autostart` / `--autostart-remove` adds or removes the `HKCU\...\Run` startup entry.

### `revoke` / `events` / `feed`
```bash
tatotalk revoke --peer "Demo Group" --limit 200
tatotalk revoke --all --json
tatotalk events --last 20
tatotalk feed --last 10 --json
```
- `revoke` compares the server window with the local `msglog`, recovers revoked text and the text before and after an edit, and backfills messages the log missed.
- `events` reads revoke and edit events that `daemon --sweep` appended to `events.jsonl`.
- `feed` reads `feed.jsonl` locally, with no network call. The daemon writes that file for senders listed in `--watch-ids`.

### `watch` / `live` / `typing` / `diff`
- `watch --peer <chat> --interval 2 --timeout 60 [--log]` or `watch --all [--log]`: foreground poll for new messages.
- `live [--seconds 30] [--direct]`: reads `typing.json`, or connects directly, to watch typing and file-upload state.
- `typing --peer <chat> [--upload]`: broadcasts typing or upload state to that chat.
- `diff [--seconds 30] [--pts N]`: calls `updates.getDifference` and shows the incremental state.

---

## 7. Protocol debugging: `schema` / `rpc` / `raw-getfile`

```bash
tatotalk schema getDialogs
tatotalk rpc updates.getState --json
tatotalk rpc messages.getHistory --peer "Demo Group" --arg offset_id=0 --arg offset_date=0 --arg add_offset=0 --arg limit=5 --arg max_id=0 --arg min_id=0 --arg hash=0
```

`rpc` accepts the type prefixes `int:`, `uint:`, `long:`, `ulong:`, `str:`, `vec:1,2,3`, `ctor:0x...`, `raw:<hex>`, and `bool:true`, plus an inline peer placeholder `--arg peer="Demo Group"`.
