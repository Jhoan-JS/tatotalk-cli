# TatoTalk CLI

[简体中文](README.md) | [English](README_EN.md)

Pure-protocol **Rust** CLI and MTProto 2.0 library for **Tato Talk** (formerly Potato Chat, [https://tatotalk.cc/](https://tatotalk.cc/)).

> Zero GUI automation or UI-tree scraping. Connects directly to Tato Talk / Potato DC servers for messaging, resumable media transfers, local append-only archiving, and anti-revoke auditing — designed for both human operators and AI agents (`--json`).

---

## Key Features

- **Zero External Crypto Dependencies**: Pure-Rust implementation of MTProto 2.0 envelopes (AES-256-IGE / AES-256-CTR / SHA-256 / SHA-1), Abridged framing, and 64-byte `obfuscated2` transport obfuscation, supporting direct TCP and SOCKS5 proxies.
- **40+ Subcommands**: Dialog inspection, message history, cross-chat `digest`, full history export (`txt`/`md`/`json`/`jsonl`), search, send/edit/delete/forward/pin, 32 KB chunked uploads, and streaming resumable downloads.
- **Passive Anti-Revoke & Local Single-Connection RPC**: `daemon` continuously archives new messages to `msglog/*.jsonl` and sweeps for deletions/edits into `events.jsonl`, while exposing an authenticated `127.0.0.1` local RPC socket so `send`, `edit`, and `history --json` reuse the active connection in <100 ms without triggering multi-connection disconnects.
- **1,280 Reversed TL Constructors**: Covers 38 namespaces; search via `tatotalk schema <keyword>` and invoke any raw method via `tatotalk rpc <METHOD>`.
- **Library + Binary Crate**: Usable as a standalone `tatotalk` binary or imported as the `tatotalk_cli` Rust crate with customizable `CliProfile` defaults.

---

## Architecture

```
┌────────────────────────────────────────────────────────┐
│  CLI / Library Layer (src/cli.rs, src/commands/*)      │
│  40+ commands · --json output · daemon_rpc reuse       │
├────────────────────────────────────────────────────────┤
│  TL Serialization & Schema (src/tl.rs, src/schema.rs)  │
│  1,280 constructors · entity/media parsers (types.rs)  │
├────────────────────────────────────────────────────────┤
│  MTProto 2.0 Envelope (src/transport.rs, src/crypto.rs)│
│  auth_key_id(8) | msg_key(16) | AES-IGE(inner)         │
├────────────────────────────────────────────────────────┤
│  Abridged Framing + obfuscated2 (64B Header, AES-CTR)  │
├────────────────────────────────────────────────────────┤
│  TCP / Optional SOCKS5 (--proxy / TATOTALK_PROXY)      │
└────────────────────────────────────────────────────────┘
```

---

## Quick Start

### 1. Build from Source

Requires Rust 1.70+:

```bash
git clone https://github.com/<your-username>/tatotalk-cli.git
cd tatotalk-cli
cargo build --release
```

The compiled binary is at `target/release/tatotalk` (`target\release\tatotalk.exe` on Windows).

### 2. Extract AuthKey (One-Time Setup)

`tatotalk` reuses the 256-byte MTProto `AuthKey` from an active desktop login session without storing your password or kicking the desktop client:

1. Sign in to **Tato Talk** (`Tatotalk.exe`) or **Potato Desktop** (`Potato.exe`).
2. Run a read-only dry run first:
   ```bash
   python scripts/extract-authkey.py
   ```
3. Save the discovered key to local cache:
   ```bash
   python scripts/extract-authkey.py --save
   ```
   Saved by default to `%APPDATA%\tatotalk-cli\authkey.bin` (or `$TATOTALK_HOME/authkey.bin`) with owner-only ACLs on Windows.

### 3. Verify Connection

```bash
tatotalk status
tatotalk --json status
tatotalk dialogs --limit 20
```

---

## Command Overview

| Category | Commands | Summary |
| :--- | :--- | :--- |
| **Connection & Peers** | `status`, `resolve <name>` | Check protocol state / resolve display name to `channel_`/`user_` peer & `access_hash` |
| **Dialogs & Groups** | `dialogs`, `groups`, `chatinfo`, `members`, `pinned`, `unread`, `mentions`, `read`, `readall` | List chats, inspect info/members, manage unread/mentions |
| **History & Search** | `history`, `get`, `digest`, `export`, `search` | Read history (`--days`/`--since`/`--until`/`--from`), cross-chat digest, export `jsonl`, search |
| **Messaging** | `send`, `edit`, `delete`, `forward`, `pin`, `set-photo`, `draft` | Send text (`--text-file`/`--stdin`/`--reply-to`), edit, batch delete, forward, pin, copy draft |
| **Media Transfer** | `send-photo`, `send-media`, `download`, `save` | 32 KB chunked upload; `.part` resumable downloads; date-organized batch save |
| **Daemon & Audit** | `daemon`, `watch`, `revoke`, `events`, `feed`, `live`, `typing`, `diff` | Background archiver, local RPC server, anti-revoke comparison, typing/upload status |
| **Low-Level TL** | `schema [keyword]`, `rpc <METHOD>`, `raw-getfile` | Inspect 1,280 TL constructors and invoke raw RPC methods |

> See [`docs/02-cli-reference.md`](docs/02-cli-reference.md) for full flags and JSON schemas (technical docs are written in Chinese with clean code/protocol examples).

---

## Environment Variables

| Variable | Default | Description |
| :--- | :--- | :--- |
| `TATOTALK_HOME` | Windows: `%APPDATA%\tatotalk-cli`<br>Unix: `~/.local/share/tatotalk-cli` | Directory for `authkey.bin`, `msglog/`, `events.jsonl`, `daemon-rpc.json` |
| `TATOTALK_PROXY` | None (direct) | Default SOCKS5 proxy (`host:port`); overridden by `--proxy` |
| `TATOTALK_DOWNLOAD_DIR` | `./downloads` | Default base directory for `download` and `save` |
| `TATOTALK_EXPECT_KEY_ID` | None | Optional 64-bit hex `auth_key_id` guard |
| `TATOTALK_DEBUG` | `0` | Set to `1` to print verbose DC endpoint probing and handshake logs |

---

## Using as a Rust Library

```rust
use std::env;
use tatotalk_cli::cli::run_with_profile;
use tatotalk_cli::config::CliProfile;

fn main() {
    let mut profile = CliProfile::open_source();
    profile.bin_name = "my-tato-tool".to_string();
    profile.data_dir_name = "my-tato-tool".to_string();

    let args: Vec<String> = env::args().collect();
    run_with_profile(&args, profile);
}
```

---

## Technical Documentation

All protocol reverse-engineering notes are located in [`docs/`](docs/README.md):

- [`docs/01-architecture.md`](docs/01-architecture.md) — Transport stack, `obfuscated2` 64-byte handshake, MTProto 2.0 envelope
- [`docs/02-cli-reference.md`](docs/02-cli-reference.md) — Complete CLI subcommand reference & `--json` schemas
- [`docs/03-tl-wire-format.md`](docs/03-tl-wire-format.md) — Byte-verified TL wire layouts & upstream Telegram differences
- [`docs/04-pitfalls.md`](docs/04-pitfalls.md) — Protocol pitfalls & verified fixes
- [`docs/05-reversing-method.md`](docs/05-reversing-method.md) — Static symbol lookup, Frida hooking, and self-verifying probes
- [`docs/06-msglog-antirevoke.md`](docs/06-msglog-antirevoke.md) — `msglog` append-only format & anti-revoke boundaries
- [`docs/07-download-protocol.md`](docs/07-download-protocol.md) — `upload.getFile` location formulas & media download pipeline

---

## Security & Disclaimer

- Keep `authkey.bin`, `msglog/`, and `events.jsonl` strictly private; `authkey.bin` grants full session access to your account. See [`SECURITY.md`](SECURITY.md).
- Provided for protocol research, personal backup, and authorized automation only. Not affiliated with Tato Talk / Potato.
- Licensed under the [MIT License](LICENSE).
