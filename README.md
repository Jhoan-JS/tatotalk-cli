# TatoTalk CLI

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

> If the repo path contains non-ASCII characters, or you only have the GNU toolchain on Windows, you can set `CARGO_TARGET_DIR` to an ASCII path such as `CARGO_TARGET_DIR=/tmp/tatotalk-target cargo build --release`.

### 2. Extract AuthKey (One-Time Setup)

`tatotalk` reuses the 256-byte MTProto `AuthKey` from an active desktop login session without storing your password or kicking the desktop client. Extraction reads process memory on **Windows** (`Tatotalk.exe` / `Potato.exe`); afterward you can copy the same `authkey.bin` to Linux or macOS. The Windows machine does **not** need to stay on or online — the CLI talks to the DC with the key file alone.

#### Where the CLI looks for `authkey.bin`

| Priority | Path |
| :--- | :--- |
| 1 | `$TATOTALK_HOME/authkey.bin` (or `$POTATO_CLI_HOME/authkey.bin`) |
| 2 (Windows) | `%APPDATA%\tatotalk-cli\authkey.bin` |
| 2 (Linux/macOS) | `$XDG_DATA_HOME/tatotalk-cli/authkey.bin`, else `~/.local/share/tatotalk-cli/authkey.bin` |
| 3 (Windows only) | `%LOCALAPPDATA%\tatotalk-lab\authkey.bin` (legacy debug fallback) |

#### Extract on Windows

1. Sign in to **Tato Talk** (`Tatotalk.exe`) or **Potato Desktop** (`Potato.exe`).
2. Run a read-only dry run first (lists candidates by `key_id`, never prints the key):
   ```bash
   python scripts/extract-authkey.py
   ```
3. Save a candidate. With several heap keys (common after an account switch), `--save` probes each via a short `tatotalk` MTProto handshake and writes the first that connects:
   ```bash
   python scripts/extract-authkey.py --save
   python scripts/extract-authkey.py --save --index 2
   python scripts/extract-authkey.py --save --key-id 0x0123456789ABCDEF
   python scripts/extract-authkey.py --save --no-probe
   python scripts/extract-authkey.py --save-all
   ```
Probe needs network and a `tatotalk` binary (`PATH`, `TATOTALK_BIN`, `--tatotalk`, or `target/release`). `--index` / `--key-id` override without probing. `--no-probe` keeps the offline pick (cached key if still listed, else first). Default write path on Windows: `%APPDATA%\tatotalk-cli\authkey.bin` (owner-only ACLs via `icacls`). See [docs/04-pitfalls.md](docs/04-pitfalls.md) §7 for how each failure mode maps to the wrong key or DC.

#### Use the same key on Linux / macOS

Copy the 256-byte file from Windows into the Unix data directory (create the folder if needed):

```bash
mkdir -p ~/.local/share/tatotalk-cli
# Example: copy from a USB stick, scp, or shared folder
cp /path/to/authkey.bin ~/.local/share/tatotalk-cli/authkey.bin
chmod 700 ~/.local/share/tatotalk-cli
chmod 600 ~/.local/share/tatotalk-cli/authkey.bin
```

Or point anywhere you prefer:

```bash
export TATOTALK_HOME=/path/to/your/tatotalk-data
# place authkey.bin inside that directory
```

If `$XDG_DATA_HOME` is set, use `$XDG_DATA_HOME/tatotalk-cli/authkey.bin` instead of `~/.local/share/...`.


### 3. Verify Connection

```bash
tatotalk status
tatotalk --json status
tatotalk dialogs --limit 20
```

Verbose handshake tracing:

```powershell
$env:TATOTALK_DEBUG = "1"
.\target\release\tatotalk.exe --endpoint HOST:PORT status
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

> See [`docs/02-cli-reference.md`](docs/02-cli-reference.md) for full flags and JSON schemas.

---

## Environment Variables

| Variable | Default | Description |
| :--- | :--- | :--- |
| `TATOTALK_HOME` | Windows: `%APPDATA%\tatotalk-cli`<br>Unix: `$XDG_DATA_HOME/tatotalk-cli` or `~/.local/share/tatotalk-cli` | Directory for `authkey.bin`, `msglog/`, `events.jsonl`, `daemon-rpc.json` |
| `TATOTALK_PROXY` | None (direct) | Default SOCKS5 proxy (`host:port`); overridden by `--proxy` |
| `TATOTALK_DOWNLOAD_DIR` | `./downloads` | Default base directory for `download` and `save` |
| `TATOTALK_EXPECT_KEY_ID` | None | Optional 64-bit hex `auth_key_id` guard |
| `TATOTALK_DEBUG` | `0` | Set to `1` to print TCP connect, obfuscated2, handshake, and frame I/O |

---

## Using as a Rust Library

`tatotalk-cli` also exports the library crate `tatotalk_cli`. Downstream tools can reuse the full protocol stack and customize paths through `CliProfile`:

```rust
use std::env;
use tatotalk_cli::cli::run_with_profile;
use tatotalk_cli::config::CliProfile;

fn main() {
    let mut profile = CliProfile::open_source();
    profile.bin_name = "my-tato-tool".to_string();
    profile.data_dir_name = "my-tato-tool".to_string();
    profile.default_download_dir = "./data/downloads".to_string();

    let args: Vec<String> = env::args().collect();
    run_with_profile(&args, profile);
}
```

---

## Technical Documentation

All protocol reverse-engineering notes are in English under [`docs/`](docs/README.md):

| Document | Summary |
| :--- | :--- |
| [01 · Transport stack](docs/01-architecture.md) | MTProto 2.0, Abridged framing, `obfuscated2` 64-byte handshake, session lifetime |
| [02 · CLI reference](docs/02-cli-reference.md) | Every subcommand, output format, `--json` fields, common combinations |
| [03 · TL wire format](docs/03-tl-wire-format.md) | Byte-offset TL layouts that differ from upstream Telegram |
| [04 · Pitfalls](docs/04-pitfalls.md) | Verified fixes for silent handshake, peer width, multiple AuthKeys, and more |
| [05 · Reversing method](docs/05-reversing-method.md) | Static symbols, Frida hooks, self-checking probes |
| [06 · Local log and anti-revoke](docs/06-msglog-antirevoke.md) | `msglog/*.jsonl`, rotation, revoke/edit audit boundaries |
| [07 · Media download protocol](docs/07-download-protocol.md) | `upload.getFile` location mapping, resume, media constructors |

---

## Security & Disclaimer

- Keep `authkey.bin`, `msglog/`, and `events.jsonl` strictly private; `authkey.bin` grants full session access to your account. See [`SECURITY.md`](SECURITY.md).
- Provided for protocol research, personal backup, and authorized automation only. Not affiliated with Tato Talk / Potato.
- Licensed under the [MIT License](LICENSE).
