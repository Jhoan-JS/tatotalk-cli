# 05 · Reversing method

> How the protocol was analyzed and checked. The same steps apply to a later client build, or to a similar IM client.

---

## 1. Target choice: why the Linux build comes first

| Build | Size | Symbols | Use |
| :--- | :--- | :--- | :--- |
| Windows `Potato.exe` | ~61 MB | **none** (packed) | Runtime memory scans and Frida hook checks |
| Linux Desktop ELF | ~84–96 MB | **full symbols kept** | First choice for static disassembly |
| Android APK | smaller | partial | Extract `api_id` and basic config |

**Decision:** start with the Linux build that still has symbols. Function names such as `pt::TLS::init`, `MTP::Instance`, `MTP*::read/write`, and `Local::readKeyData` can be found directly. The Windows client is for runtime captures and memory checks.

---

## 2. Toolchain

| Tool | Use |
| :--- | :--- |
| `objdump -d` | Disassemble the Linux ELF (C++ mangled symbols included) |
| `pefile` / `capstone` | Parse a Windows PE and disassemble it statically |
| `frida` | Runtime hooks that capture struct values before they are serialized |
| `ReadProcessMemory` | Read-only process memory (locate the 256-byte `auth_key`, or compare session state) |
| `rizin` / `ghidra` | Interactive cross-references and type recovery |

---

## 3. Finding a function

1. **Cross-reference from a string.** Search for MTProto keywords such as `req_pq_multi` to land on the core session class.
2. **Search for a rare constructor.** Pick an uncommon ctor from the known schema (for example `help.getConfig#C4F9186B`) and search `.text` for the little-endian bytes `6B 18 F9 C4`. That lands on the matching `read` / `write`.
3. **Follow the vtable.** C++ TL object methods sit in the first few vtable slots.

---

## 4. Reading key values at runtime

### 4.1 `auth_key` (read-only heuristic scan)

Use read-only `ReadProcessMemory`. Do not patch any byte or instruction in the target process.

A fixed global address moves when the client is updated, so `scripts/extract-authkey.py` does a **read-only scan of heap pages**.
Inside `MEM_PRIVATE` + `PAGE_READWRITE` pages it looks for a 256-byte key block that satisfies both checks:

1. The 8 bytes immediately before or after that block equal `SHA1(cand)[12:20]` (the `auth_key_id`).
2. Shannon entropy of the 256 bytes is at least 7.2 (this drops zero pages and low-entropy padding).

Write the chosen 256 bytes to `$TATOTALK_HOME/authkey.bin` (Windows default `%APPDATA%\tatotalk-cli\authkey.bin`; Linux/macOS default `~/.local/share/tatotalk-cli/authkey.bin`). The process often holds several candidates; `--save` probes until one handshakes, or use `--index` / `--key-id` / `--no-probe` / `--save-all`. Copy the same file to another OS if needed — the desktop client can be closed afterward. Everything after that is a plain socket. The GUI does not need a restart or an injection.

### 4.2 `server_salt` and the transport

- **Do not read `server_salt` from memory.** After the first `ping`, the server always delivers a valid salt in `bad_server_salt#EDAB447B` or `new_session_created#9EC20908`.
- **How to treat a TLS symbol.** Probe the port with a minimal socket client before disassembling the transport. Do not assume TLS from the static symbol `pt::TLS` alone.

---

## 5. Byte-by-byte checks

1. Send or trigger a message with **known content**, then capture the plaintext after decryption.
2. Walk the disassembled `read` function and compute each field offset.
3. Check each field against a known string length (for example 42-byte ASCII text, `0x2A`) and a known timestamp.
4. If a variable-length tail has an unknown gating condition, **truncate rather than shift**. Skip using the outer container's constructor boundary so later records stay intact.

---

## 6. Dead ends

| Dead end | Why it fails | What to do instead |
| :--- | :--- | :--- |
| Unpacking the packed Windows binary | Very expensive | Read the TL layout from the symbolized Linux build |
| Reading `server_salt` straight out of memory | The salt expires on its own | Catch `bad_server_salt` during the handshake and update it |
| Implementing `pt::TLS` | It is not on the client-to-DC path | Use standard `obfuscated2` |
| Fully parsing every media subtype | Too many variants | Parse the core fields, then skip to the outer boundary |

---

## 7. Pass criteria: proving the protocol actually works

**A successful TCP connect, or receiving some bytes, does not mean the protocol is correct.** A useful check has to **prove itself**:

```python
# After decrypting the server reply, the inner auth_key_id must equal
# the key_id computed from the local auth_key
plain = dec.decrypt(cipher)
akid  = struct.unpack_from("<Q", plain[1:9])[0]
assert akid == EXPECTED_KEY_ID  # struct.unpack("<Q", sha1(auth_key)[12:20])[0]
```

Guessing a constant during static analysis (for example assuming `hdr[56:60] = 0xEFEFEFEF`) is a common miss. **Every constant has to be confirmed by a full byte or instruction search of the binary.**
