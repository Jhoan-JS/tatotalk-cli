# Technical Documentation

[Project README](../README.md)

Technical reference for reverse-engineering the **Tato Talk** (formerly Potato Chat, [https://tatotalk.cc/](https://tatotalk.cc/)) MTProto 2.0 protocol, and for the `tatotalk-cli` implementation.

| Document | Summary | When to read |
| :--- | :--- | :--- |
| [01 · Transport stack](01-architecture.md) | MTProto 2.0 encrypted envelope, Abridged framing, the 64-byte `obfuscated2` header, and session lifetime | Understanding the handshake and encryption |
| [02 · CLI reference](02-cli-reference.md) | Every subcommand, output format, `--json` fields, and common command combinations | Using the CLI, or calling it from a script or agent |
| [03 · TL wire format](03-tl-wire-format.md) | Byte-offset layouts for `message`, `editMessage`, `deleteMessages`, `sendMedia`, `search`, and related types | Extending or changing TL encode and decode |
| [04 · Pitfalls](04-pitfalls.md) | Verified fixes for a silent handshake, `msgs_ack` Vector checks, a mis-sized peer, `sendMedia` alignment, and multiple in-memory AuthKeys | Diagnosing a connection or protocol failure |
| [05 · Reversing method](05-reversing-method.md) | Symbol lookup, static cross-references, Frida hooks, and self-checking assertions | Reversing a new API |
| [06 · Local log and anti-revoke](06-msglog-antirevoke.md) | Append-only `msglog/*.jsonl`, rotation, daemon sweeps, and what anti-revoke can and cannot recover | Custom collection and revoke audits |
| [07 · Media download protocol](07-download-protocol.md) | The `upload.getFile` location mapping, the inner constructor of `messageMediaDocument`, and resume | Debugging photo and large-file upload and download |
