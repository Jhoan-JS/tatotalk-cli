# Contributing to TatoTalk CLI

Thank you for contributing!

## Development Setup

```bash
cargo test
cargo build --release
python3 -m py_compile scripts/extract-authkey.py
```

## Module Layout

- `src/config.rs` — Runtime profile (`CliProfile`) and environment overrides
- `src/crypto.rs` — Pure-Rust AES-128/256-ECB/CTR/IGE, SHA-1, SHA-256, MD5
- `src/tl.rs` — `TLWriter` / `TLReader` primitives
- `src/schema.rs` — Reversed TL constructor table
- `src/transport.rs` — TCP / SOCKS5 / `obfuscated2` / MTProto 2.0 session & RPC
- `src/types/` — Modular TL container, entity, message, media, dialog, and update parsers
- `src/daemon_rpc.rs` — Localhost single-connection RPC multiplexor
- `src/commands/` — Modular subcommand handlers (`peers`, `messages`, `history`, `upload`, `download`, `save`, `dialogs`, `revoke`, `activity`, `daemon`, `rpc`, `msglog`, `common`, `tests`)
- `src/cli/` — Argument parsing, help output, daemon RPC fastpath, and profile-aware dispatch

## Privacy & Pull Request Rules

1. **Never commit real session data**: Do not include real `user_id`, `channel_id`, `access_hash`, `auth_key_id`, `server_salt`, group titles, usernames, or packet captures from live accounts in code comments, tests, or documentation.
2. **Use synthetic fixtures in tests**: All unit tests must construct synthetic packets/entities with placeholder IDs (`10000001`, `20000001`, `"Alice"`, `"Demo Group"`).
3. **Keep `cargo test` green** across both Windows and Linux targets.
