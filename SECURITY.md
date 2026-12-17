# Security Policy

## Sensitive Local Artifacts

The data directory (`$TATOTALK_HOME`, defaulting to `%APPDATA%\tatotalk-cli` on Windows or `~/.local/share/tatotalk-cli` on Unix) contains sensitive files that **must never be shared, committed to Git, or uploaded to issue trackers**:

1. **`authkey.bin` (256 bytes)**: Your MTProto session master key. Anyone holding this file can authenticate as your account and read/send messages without a password.
2. **`msglog/*.jsonl` & `events.jsonl`**: Plaintext local archives of your chat history, edited versions, and deleted messages.
3. **`daemon-rpc.json`**: Contains the localhost port and 32-character bearer token used by local CLI processes to reuse the daemon's connection.

## Safe Usage Practices

- Always run `python scripts/extract-authkey.py` without `--save` first (`--dry-run` is the default); never redirect raw key bytes to logs. `--save` may open short MTProto connections to probe candidates; `--save-all` writes one file per candidate named `authkey-<key_id>.bin`; treat those files like `authkey.bin`.
- Keep strict owner-only filesystem permissions on `$TATOTALK_HOME` (`extract-authkey.py --save` applies owner-only ACLs via `icacls` on Windows; on Linux/macOS run `chmod 700` on `$TATOTALK_HOME` and `chmod 600` on `authkey.bin`).
- Treat a copied `authkey.bin` the same as on the machine that extracted it: anyone with the file can use the session. Prefer a private transfer (USB, `scp`) over chat or cloud sync.
- Optionally set `TATOTALK_EXPECT_KEY_ID` to ensure the CLI refuses to run with an unintended `authkey.bin`.

## Reporting Vulnerabilities

If you discover a security issue in `tatotalk-cli` (such as unsafe credential handling or path traversal in file downloads), please open a private security advisory on GitHub rather than posting exploit details or real session artifacts in a public issue.
