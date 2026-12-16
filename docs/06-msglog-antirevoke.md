# 06 · Local message log: anti-revoke and edit comparison

> Design limits and the storage contract for `msglog`, the passive `daemon` collector, and the anti-revoke compare path.

---

## 0. What the server will and will not return

- On the MTProto server, **a revoke is a hard delete** (the delete notice does not carry the old body). **An edit keeps only the final text** (there is no version-history API).
- The only way to show a revoked message, or the text from before an edit, is a **local cache**. The CLI can compare a message only if it already stored that message. History it never collected cannot be reconstructed.

---

## 1. Layers

```
L1 storage   src/commands/msglog.rs
             msglog_dir / log_message(_to) / read_peer_log(_from) / LogEntry / 32MB rotation
L2 compare   src/commands/revoke.rs
             cmd_revoke / compare_window: server state vs local log → revoked / edited list + backfill
L3 live      src/commands/daemon.rs
             cmd_watch --log / cmd_daemon: append new messages + local single-connection RPC + periodic sweep into events.jsonl
```

- L1 is pure functions (the directory is injectable, so unit tests never touch a real user directory).
- Read-only commands such as `history`, `digest`, and `export` have **no side effects** and never modify `msglog`.

---

## 2. Storage format

- **Path:** `$TATOTALK_HOME/msglog/<ptype>_<id>.jsonl` (default `%APPDATA%\tatotalk-cli\msglog\...` or `~/.local/share/tatotalk-cli/msglog/...`).
- **Format:** JSONL (**append-only**). One version per line, fields in a fixed order:
  ```json
  {"real_id":123,"date":1732000000,"from_id":100001,"fwd_from":0,"reply_to":null,"text":"hello","media":""}
  ```
- **Several versions:** more than one line for the same `real_id` means the message was edited. `versions` is the line count. The last line is the current text.
- **Rotation:** a file over 32 MB is moved to `msglog/archive/<peer>.<ms>.jsonl`. At most the 3 newest archives are kept. If another process holds the file and the rename fails, skip this round and try again next round. Never delete the original.
- **Robustness:** a corrupt line is skipped and does not panic. A missing file is an empty table.

---

## 3. Command behavior

### `revoke (--peer <chat> | --all) [--limit N] [--json]`

1. Fetch the latest `N` messages from the server (default 200, cap 1000). That yields `server_ids` and the window floor `window_floor` (the oldest `real_id` in the window).
2. Read the local log and group it by `real_id`.
3. **Backfill:** a message the server has inside the window, and the local log does not, is written into the log (the `healed` count).
4. **Compare inside the window** (only rows with `real_id >= window_floor`, so older messages are not reported as revoked):
   - Present in the log, missing on the server → **revoked** (print the log's last version and the edit count).
   - Present on both sides, text differs → **edited** (print `before → after`).
5. `--all` scans only chats that already have a local log. Request volume scales with the number of active log files.

### `daemon` collection and the `events` sweep

- `tatotalk daemon [--interval 20] [--sweep 12] [--watch-ids id1,id2]`:
  - If `msglog` already exists at startup, seed each chat's watermark from its local maximum `real_id`. After a restart, messages missed while the process was down are backfilled.
  - Each round rewrites `$TATOTALK_HOME/daemon.json` (`pid`, `last_run`, `dialogs`, `logged_total`, `interval`). At startup it checks that the recorded PID is still alive, so a second instance does not fight over `authkey.bin` and kick the other session.
  - Every `sweep` rounds, each chat that has a local log runs `compare_window` once. Newly found revokes and edits are appended to `$TATOTALK_HOME/events.jsonl`, deduplicated on `(peer, real_id, event)`. Read them with `tatotalk events`.
  - With `--watch-ids`, messages from those senders are also appended to `$TATOTALK_HOME/feed.jsonl`. `tatotalk feed` reads that file locally, in milliseconds.
  - `daemon_rpc` listens on `127.0.0.1:0` (an ephemeral port) and writes a random token to `daemon-rpc.json`, so `send`, `edit`, and `history --json` reuse the long connection.

---

## 4. `draft --text` clipboard fallback

The server does not implement `messages.saveDraft` (it returns `RPC 400: NOT_IMPLEMENTED`), so a draft cannot be written into the desktop compose box over the protocol. `tatotalk draft --text "..."` copies the text to the system clipboard unchanged (Windows `clip`, macOS `pbcopy`, Linux `wl-copy` / `xclip` / `xsel`). Paste it in the client and send it by hand.

---

## 5. Command cheat sheet

```bash
# Start the collector (refuses a second instance)
tatotalk daemon --interval 5 --sweep 6

# Compare revokes and edits for one chat, or for every chat that has a log
tatotalk revoke --peer "Demo Group" --limit 200
tatotalk revoke --all --json

# Read revoke and edit events recorded by the sweep
tatotalk events --last 20

# Copy text to the clipboard (does not send)
tatotalk draft --peer "Demo Group" --text "text to send"
```
