# 04 · Pitfalls (grouped by failure domain)

> Each entry is a failure hit while implementing the protocol, with a fix that was verified.

## Quick reference

| Symptom / trigger | Cause and fix | Section |
| :--- | :--- | :--- |
| TCP connects, but `recv()` stays silent until the 30s timeout | Do not write `EF EF EF EF` into the `obfuscated2` header. Reverse the whole `hdr[8:56]` block, then split key and iv | §1 |
| `history --peer` returns 0 messages or `limit <= 0` | An `inputPeer` id is `int32` (4 bytes, not 8). Take the ctor from the schema (`peerChannel=0xBDDDE532`) | §2 |
| `messages.sendMedia` times out silently at 30s | When `flags & 4 == 0`, do not write a trailing `int(0)`. Four extra bytes break frame alignment | §2 |
| `getDialogs` / `history` drops the connection, or every user becomes `unknown` | The server strictly checks all 6 fields of `getDialogs#A0EE3B73`. `msgs_ack` must carry the `Vector` ctor, and `user` uses the standard `0x2E13F4C3` | §2 |
| Every `message.id` is 16, or `dialogs` is 4 bytes off | The real number is at `+0x0c` (`real_id`). Split `dialogs` on constructors instead of a fixed stride | §3 |
| Garbled responses, an expired salt, or an ack storm | Accept both `GzipPacked` ctors. Re-handshake after a timeout to take the new salt. Ack only server-pushed `updates`, with `seq_no=0` | §4 |
| Local clock skew makes the handshake time out | The server returns `bad_msg_notification#A7EFF811` (codes 16/17), often inside `msg_container#73F1F8DC`. Calibrate `time_offset` automatically | §4 |
| History export truncates, read-back reports a false success, or a flag is silently ignored | Read back with `real_id` above the baseline, reject unknown flags, and pick the extension from the magic bytes | §6 |
| TCP timeout, a short read on the first frame byte, unencrypted `-404`, or `401 SESSION_REVOKED` | The process holds several AuthKeys. Pick the live one with `--index` / `--key-id`, and connect to that key's DC. Trace it with `TATOTALK_DEBUG=1` | §7 |

---

## 1. Transport handshake and obfuscated2

### Symptom

TCP is ESTABLISHED, but `sock.recv()` returns nothing until the 30s timeout. Changing DC, port, or proxy does not help.

### Cause and fix

1. **Do not overwrite `hdr[56:60] = 0xEFEFEFEF`.** The official client only does `buf[56:64] = keystream[56:64]`. A full search of the 84 MB ELF finds zero stores of `0xEF`. The overwrite makes the server drop the packet and send nothing back.
2. **The decrypt direction reverses the whole 48-byte block, then slices.** `reverse(key) + reverse(iv) != reverse(key + iv)`.
   ```python
   enc_key, enc_iv = hdr[8:40], hdr[40:56]
   rev = bytes(reversed(hdr[8:56]))
   dec_key, dec_iv = rev[:32], rev[32:48]
   ```
3. **Self-check:** after decrypting the server reply, the inner `auth_key_id` of the Abridged frame must equal `SHA1(auth_key)[12:20]`.
4. **`bad_server_salt#EDAB447B` is on the main path.** The first packet, sent with the initial salt (for example `0`), always comes back with a new salt. The handshake must take that salt and resend `ping` (at most 10 retries). Do not treat it as a fatal error.

---

## 2. TL encoding, peer width, drafts, and groups

### Peer encoding and `contacts.found`

- **Look the ctor up in the schema.** `peerChat = 0xBAD0E5BB`, `peerChannel = 0xBDDDE532` (both `> 2^31`). Read them as `uint32`. A signed read turns them into negative numbers, and they are not an `access_hash`.
- **An `inputPeer` id is `int32` (4 bytes), not `int64`.** The symbol `MTPDinputPeerUser(MTPint const&, MTPlong const&)` confirms the layout `ctor(4) + id(4) + access_hash(8)`. If the server says `limit <= 0`, the peer width is wrong. If it says `some one is zero`, the field order is right but the id or hash is 0.
- **The two Vectors in `contacts.found` have different lengths.** Do not pair them by index. Join on `peer_id`.

### `messages.sendMedia` silent timeout

- Assembly for `messages_sendMedia::write` (`0x01CDF52C`) returns immediately when `flags & 4 == 0` and **never writes a trailing `int(0)`**. Four extra bytes break Abridged length alignment and the server drops the frame.

### Missing fields on `messages.getDialogs#A0EE3B73` and `msgs_ack#62D6B459` produce an unencrypted `-404`

- **Symptom:** `dialogs`, `history`, and `daemon` report `RPC response timeout: failed to fill whole buffer`, or decryption fails. The second RPC on the same connection always drops. The desktop client still works.
- **Cause (two missing TL fields stack):**
  1. Disassembly shows `messages_getDialogs::write` is 6 fields (`flags:int`, `[folder_id]`, `offset_date:int`, `offset_id:int`, `offset_peer:InputPeer(0x7F3B18EA)`, `limit:int`, `hash:int`). The old client sent only 4 `int`s, which the strict check rejects.
  2. `msgs_ack#62D6B459` omitted the `Vector<long>` constructor `0x1CB5C415`. After the first `new_session_created`, the malformed `msgs_ack` makes the server reply with an unencrypted 4-byte `-404` (`6cfeffff`) and close the connection.
- **Fix:**
  1. Always use `build_get_dialogs_req(limit)`, which writes the full 28 bytes (locked by a unit test).
  2. `build_msgs_ack(rmid)` writes `0x1CB5C415`, and the reader rejects an unencrypted `-404`, an oversized frame, and ciphertext that is not 16-byte aligned.
  3. `types.rs` accepts `messages.dialogsSlice#F177E11A`, `dialog#2C171F72`, `message#44F9B43D`, `fileLocation#53D69076`, and both `user#2E13F4C3` and `user#BCB626C1`.
  4. TatoTalk (`Tatotalk.exe`) and Potato Desktop (`Potato.exe`) can each hold their own session key. Extract that process's `authkey.bin` with `scripts/extract-authkey.py` and the two sessions do not kick each other.

### Draft and group protocol limits

- `messages.getAllDrafts` and `saveDraft` both return `NOT_IMPLEMENTED` (draft writes go through the clipboard, but the cross-device push `updateDraftMessage#EE2BB969` still carries plaintext).
- `messages.getAllChats` returns only older basic groups. Counting supergroups and channels requires `messages.getDialogs` filtered to `peerChannel` (`0xBDDDE532`).

---

## 3. Message parsing and container splits

- **`message.id` is always 16.** On `message#81FF9C4A`, offset `+0x08` is fixed at 16. The real message number is at `+0x0c` (`real_id`). Dedup on `(real_id/id, date_unix, text[:64], len(text))`.
- **Splitting `dialogs` and pinned containers.** Inside `Dialog#73ABB983` the peer id is 4 bytes, while the outer object also has 8-byte fields. A hand-rolled stride is easily 4 bytes high (the tell is an `unread_count` such as `4294967295`). Split records at constructor bytes. `messages.getPinnedDialogs#D6B94DF2` returns `messages.peerDialogs#3371C354` and uses the same scan.

---

## 4. Decompression, sequence numbers, reconnect, and ACK rules

- **Two `GzipPacked` constructors.** Accept both `0x3072C41E` and `0x3072CFA1`. A length below `254` is 1 byte; otherwise it is 3 little-endian bytes.
- **`msg_id` is strictly increasing.** Back-to-back sends in the same millisecond need `if mid <= self.msg_id: mid = self.msg_id + 4`, still aligned with `& ~3`.
- **A timeout requires a new handshake.** The DC may rotate the salt while the request is outstanding. Resending as-is hits `bad_server_salt` again. Handshake, take the new salt, then send.
- **ACK only server-pushed updates, or the two sides ack forever.** A non-content `msgs_ack` must use `seq_no` `0`. Ack only what the server pushes (for example `updates`). **Skip `rpc_result`, `rpc_error`, `msgs_ack`, and `pong`.**
- **Clock-skew calibration and container unwrap.** `handshake` and `invoke` must unwrap `msg_container#73F1F8DC` first. On `bad_msg_notification#A7EFF811` with `error_code` 16 or 17, set `time_offset` from the server `msg_id >> 32`, reset `msg_id`, `seq_no`, and `session_id`, then retry. That keeps a skewed local clock from failing the handshake.

---

## 5. Terminal, cache, and runtime traps

- **Garbled non-ASCII text in the Windows console.** PowerShell decodes a native exe as GBK by default. Set `[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)` in the script, or redirect to a file and read it as UTF-8.
- **`auth_key` written as 257 bytes.** Write the binary key in binary mode, `fsync`, and replace the file atomically. Tighten permissions with `icacls` (or `chmod 600`).
- **Shell metacharacters.** If message text contains `| & < > ;`, quote it, or pass it with `--text-file` / `--stdin`.

---

## 6. Audit defects and how they were closed

| Category | Defect | Cause | Fix in effect |
| :--- | :--- | :--- | :--- |
| Protocol constant | Wrong `updateNewChannelMessage` constant | The old value does not exist, and `msgs_ack` (`0x62D6B459`) was treated as a new message | Use `0x62BA04D9`, and require a message constructor immediately after it |
| Protocol limit | Server ignores `search --from` | The server does not honor `from_id` on `messages.search` | Fetch `limit*4` (capped at 100), then filter by `from_id` locally |
| Parse boundary | A bare numeric id reports a misleading `peer_0` | It was sent to `contacts.search` as a chat name and came back as an empty peer | `resolve_or_name` matches a bare number against the entity table and requires `id>0` |
| Export paging | `export --since` / `--days` exports one page | `real_id` was compared with a unix timestamp, so paging always stopped | Compare `msgs.last().date_unix` with `since` |
| Export paging | `export --max N` has no effect, or fights `--from` | The whole-page total never tripped, and the `from` filter ran only after paging | Filter by `from_id` inside each page, stop once `max` is passed, and keep the newest `max` rows. `--max 0` is an error |
| Read-back window | `download` / `edit` / `delete` cannot find an older message | They always fetched the latest 50 or 100 | Use `fetch_history_at(offset_id = msg_id+1, limit = 1)` for an exact read-back |
| False read-back | `send` / `send-media` / `forward` report success incorrectly | They only looked at the latest 30 messages for the same text or a `[photo]` / `[file]` placeholder | Take a baseline `before_id` before sending. Require `real_id > before_id` and a matching body or type |
| Flag parsing | A trailing `--json` is ignored, or an unknown flag is dropped | Only the global parser recognized `--json`, and unknown `--` flags were not checked | Subcommands also accept `--json`. An unknown `--` flag is an error, and the error lists the supported flags |
| Flag meaning | `--tz +0800` errors, or `--days 0` means different things in different commands | The sign was not stripped first, so `+0800` was read as 800 hours, and the meanings conflicted | Strip the sign, then parse 4-digit HHMM. `--days 0` always means unlimited |
| Edge behavior | `watch --timeout 0` exits immediately, or a 0-byte upload returns 400 | A zero timeout never ran a pass, and an empty file was sent straight to the server | `timeout<=0` runs at least one pass at 0.5s. A 0-byte file is rejected locally |
| Concurrent proxy | `digest` workers ignore `--proxy` | Workers read only the environment and did not inherit the CLI proxy | Pass the main connection's proxy through to every concurrent worker |
| Media save | Every photo is saved as `.jpg` | The extension was hard-coded, so PNG and WebP were written wrong | After download, `ext_from_magic` corrects the extension from the file's magic bytes |

---

## 7. Several AuthKeys in memory, and how a handshake fails

`Tatotalk.exe` / `Potato.exe` often has more than one 256-byte key on the heap. They are not interchangeable.

| What you see | What it means |
| :--- | :--- |
| TCP connect times out | That host:port is not reachable. Try the next endpoint. A DC that already worked is stored in `endpoint.json` and is tried first. |
| `failed to read frame-length first byte` | TCP connected, then the peer sent nothing. The obfuscated2 header was dropped, or this is the wrong DC. Do **not** stamp `hdr[56]` with `0xEF`; that marker makes the server stay silent (§1). |
| Unencrypted `-404` (raw bytes `6C FE FF FF`) | The server rejected the AuthKey or the session framing. The key is per DC: a valid key on the wrong endpoint still fails. |
| `401 SESSION_REVOKED` | The key checks out cryptographically, but that user authorization was revoked. Another candidate from the same process can still be the live session. |

`scripts/extract-authkey.py` lists every self-consistent candidate (SHA-1 key id sitting next to the 256 bytes, entropy at least 7.2) and never prints the key itself. After an account switch the stale key often remains on the heap as `[1]`; saving it yields `-404` until you pick the live one.

```bash
python scripts/extract-authkey.py
python scripts/extract-authkey.py --save
python scripts/extract-authkey.py --save --index 2
python scripts/extract-authkey.py --save --key-id 0x0123456789ABCDEF
python scripts/extract-authkey.py --save --no-probe
python scripts/extract-authkey.py --save-all
```

With more than one candidate, `--save` probes each with a short MTProto connect through the `tatotalk` CLI (`status` in a temp `$TATOTALK_HOME`) and writes the first key that handshakes. That needs network reachability to a DC and a built `tatotalk` binary. `--index` (1-based) and `--key-id` (`0x...`, bare hex, or decimal) still override without probing. `--no-probe` keeps the offline pick (cached key if still listed, else first) when you cannot reach the DC. `--save-all` writes `authkey-<key_id>.bin` beside the main file and sets the main file from the same probe/override rules unless `--save` also runs.

The file `--save` writes is the one the CLI reads:

| Platform | Default path |
| :--- | :--- |
| Override | `$TATOTALK_HOME/authkey.bin` (or `$POTATO_CLI_HOME`) |
| Windows | `%APPDATA%\tatotalk-cli\authkey.bin` |
| Linux / macOS | `$XDG_DATA_HOME/tatotalk-cli/authkey.bin`, else `~/.local/share/tatotalk-cli/authkey.bin` |
| Windows fallback | `%LOCALAPPDATA%\tatotalk-lab\authkey.bin` (only if the primary file is missing) |

Extraction needs a logged-in Windows desktop client. After that, copy `authkey.bin` to the Linux/macOS path above (`mkdir -p` the folder, then `chmod 600` the file). The Windows machine can be powered off; the CLI only needs the key file and network access to a DC.

Set `TATOTALK_DEBUG=1` to trace the attempt. The lines are `[connect]`, `[auth]`, `[obfuscated2]`, `[handshake]` (each ping, and `PONG` / `NEW_SESSION_CREATED` / `BAD_SERVER_SALT` / `BAD_MSG_NOTIFICATION`), `[send_raw]`, and `[recv_raw]` (first byte, frame length, and a `-404` when the raw prefix is `0x6C`).

```powershell
$env:TATOTALK_DEBUG = "1"
.\target\release\tatotalk.exe --endpoint HOST:PORT status
```

`--endpoint` disables failover. Use it when you already know the DC. Otherwise the client tries `endpoint.json`, then the GUI's current peer from `netstat`, then the built-in list, and stores the endpoint that completes the handshake.

`TATOTALK_EXPECT_KEY_ID` refuses to run when `authkey.bin` is not that id. Media placeholders in new output are English (`[photo]`, `[file]`, `[link preview]`, and the other type labels). Lines already stored in `msglog/` keep the text they were written with.
