# 01 · Transport stack

> Why a connection succeeds. The CLI commands only make sense once this layer is clear.

---

## 1. Layer overview

A message passes through these layers, from the bottom up:

```
┌─────────────────────────────────────────────────┐
│  MTProto 2.0 message body                       │  message#81FF9C4A { ... }
├─────────────────────────────────────────────────┤
│  MTProto 2.0 encrypted envelope                 │  auth_key_id(8) | msg_key(16) | AES-IGE(inner)
│    inner = salt(8) | session_id(8) | msg_id(8)  │
│          | seq_no(4) | len(4) | payload | pad    │
├─────────────────────────────────────────────────┤
│  Abridged framing                               │  1 byte (n<0x7F) or 7F + 3 bytes
├─────────────────────────────────────────────────┤
│  obfuscated2                                    │  64-byte random header → AES-CTR both ways
├─────────────────────────────────────────────────┤
│  TCP                                            │  DC:port (assigned dynamically)
│  └─ optional SOCKS5                             │  explicit --proxy / TATOTALK_PROXY
└─────────────────────────────────────────────────┘
```

**There is no TLS.** The static symbol `pt::TLS` is the client's own OpenSSL wrapper, used for internal or local traffic. **The client-to-DC path does not use it.** Port 20334 answers a standard TLS handshake with `WRONG_VERSION_NUMBER`. Plain `obfuscated2` talks to the DC correctly.

**DC addresses are dynamic.** The client reads them from the local `pdata/dc.endpoints` file, and the server also returns them from `help.getConfig`. The node IP changes by region and by time. Do not assume a single fixed node.

---

## 2. obfuscated2 handshake (64-byte header)

```python
hdr = os.urandom(64)
# The first 4 bytes must not be an HTTP method name, and must not be 0xEF
while hdr[0] == 0xEF or hdr[:4] in (b"GET ", b"POST", b"PVrG"):
    hdr = os.urandom(64)

# Encrypt direction: use the header bytes as they are
enc_key = hdr[8:40]      # 32 bytes
enc_iv  = hdr[40:56]     # 16 bytes

# Decrypt direction: reverse the whole 48-byte block, then split
_rev    = bytes(reversed(bytes(hdr[8:56])))
dec_key = _rev[:32]
dec_iv  = _rev[32:48]

enc = AES-CTR(enc_key, enc_iv)
dec = AES-CTR(dec_key, dec_iv)

# Replace only the last 8 bytes: encrypt the entire 64-byte header, keep [56:64]
hdr[56:64] = enc.encrypt(bytes(hdr))[56:64]
sock.sendall(bytes(hdr))
```

### Three details that break the handshake

1. **Do not write `hdr[56:60] = EF EF EF EF`.**
   The official client does not. A search of the 84 MB Linux ELF for `mov byte [reg+0x38], 0xEF` **hits zero times**. Adding that store makes the server drop the packet and send nothing back.

2. **`reverse(key) + reverse(iv) ≠ reverse(key + iv)`.**
   The decrypt direction reverses the whole 48-byte block, then takes the first 32 bytes and the last 16. Reversing the two halves separately decrypts to garbage.

3. **The check has to prove itself.** The decrypted inner `auth_key_id` must equal `SHA1(auth_key)[12:20]`. Receiving bytes is not success.

Details are in [04-pitfalls.md](04-pitfalls.md).

---

## 3. MTProto 2.0 encrypted envelope

Build the encrypted packet on send:

```python
inner = (
    struct.pack("<QQQI", server_salt, session_id, msg_id, seq_no * 2 + 1)
    + struct.pack("<I", len(payload))
    + payload
)

# Padding: total length must be a multiple of 16, and pad must be at least 12 bytes
pad = 16 - (len(inner) % 16)
if pad < 12:
    pad += 16
inner += os.urandom(pad)

# msg_key = SHA256(auth_key[88:120] || inner)[:16]
msg_key = hashlib.sha256(auth_key[88:120] + inner).digest()[:16]

# AES key and iv are derived from msg_key and auth_key
ak, aiv = _prepare_aes(auth_key, msg_key, incoming=False)
enc = struct.pack("<Q", key_id) + msg_key + _ige_encrypt(inner, ak, aiv)
```

`_prepare_aes` is the standard MTProto 2.0 derivation:

```python
def _prepare_aes(key, msg_key, incoming):
    x = 8 if incoming else 0
    sha_a = sha256(msg_key + key[x    : x+36 ]).digest()
    sha_b = sha256(key[x+40 : x+76] + msg_key).digest()
    return (sha_a[:8] + sha_b[8:24] + sha_a[24:32],   # AES key
            sha_b[:8] + sha_a[8:24] + sha_b[24:32])   # AES IV
```

**Direction matters.** `x=8` applies only when `incoming` is true. Swapping send and receive derives the wrong key.

---

## 4. Handshake sequence

**Measured main path** (this is the normal sequence, not an error branch):

```
client                                     server
  │                                          │
  ├── ping#7ABE77EC  (initial salt=0) ──────►│
  │                                          │
  │◄── bad_server_salt#EDAB447B ─────────────┤   ← always on the first packet
  │      carries bad_msg_id/seq/errcode/salt │
  │                                          │
  ├── ping#7ABE77EC  (resent with new salt) ►│
  │                                          │
  │◄── new_session_created#9EC20908 ─────────┤   ← first_msg_id + salt
  ├── msgs_ack#62D6B459 ────────────────────►│
  │                                          │
  │◄──────── pong#347773C5 ──────────────────┤   ← handshake complete
```

Decrypted payload of `bad_server_salt#EDAB447B`:

```
+0x00  7b 44 ab ed              = 0xEDAB447B  bad_server_salt
+0x04  <8 bytes>                = bad_msg_id
+0x0c  <4 bytes>                = bad_msg_seq
+0x10  30 00 00 00              = error_code
+0x14  <8 bytes>                = new server_salt
```

```python
if ctor == CTOR_BAD_SERVER_SALT:
    _, _, _, salt = struct.unpack_from("<QIIQ", body, 4)
    self.server_salt = salt
    continue          # ping again with the new salt
```

**`server_salt` must not be hard-coded** (it can change from `0x1122334455667788` to `0xAABBCCDDEEFF0011`). It changes across machines, across time, and after a server restart. Treating that message as a fatal error means the client never connects.

---

## 5. Response handling

Responses are wrapped in `rpc_result#F35C6D01`:

```python
if ctor == CTOR_RPC_RESULT:
    if struct.unpack_from("<Q", body, 4)[0] != sent_mid:
        continue                    # not the response for this request
    inner = body[12:]
    ic = struct.unpack_from("<I", inner, 0)[0]

    # Both gzip constructors must be accepted
    if ic in (CTOR_GZIP_PACKED, CTOR_GZIP_PACKED_ALT):   # 0x3072C41E / 0x3072CFA1
        glen = inner[4]
        if glen < 254:
            return gzip.decompress(inner[5 : 5 + glen])
        glen = int.from_bytes(inner[5:8], "little")
        return gzip.decompress(inner[8 : 8 + glen])

    return inner
```

**Trap:** `GzipPacked` has **two** constructors (`0x3072C41E` and `0x3072CFA1`). Recognizing only one fails silently on large messages.

---

## 6. Session lifetime

| Item | Behavior |
| :--- | :--- |
| `session_id` | 8 random bytes per connection. **Never reused across connections.** |
| `msg_id` | `time.time() * 2**32`. Strictly increasing, and 4-byte aligned. |
| `seq_no` | Increment by 1 per content message and send `seq_no * 2 + 1`. Non-content acks (`msgs_ack`) use `0`. |
| Reconnect | Rebuild the whole session. `session_id` is new. |

`msg_id` trap:

```python
mid = int(time.time() * (1 << 32)) & ~3
if mid <= self.msg_id:
    mid = self.msg_id + 4       # two sends in the same millisecond must advance by hand
```

Without that bump, two messages in the same millisecond look like a replay to the server.

---

## 7. Retry and connection strategy

The DC accepts TCP reliably, but a request sometimes goes silent in the middle (no reply, and the socket stays open). After a timeout, **handshake again before resending**. A bare resend hits an expired salt.

### DC discovery and SOCKS5 proxy

- Local cache: `%APPDATA%\TatoTalk\pdata\dc.endpoints` (older installs: `%APPDATA%\Potato Desktop\pdata\dc.endpoints`).
- Server assignment: `help.getConfig#C4F9186B`.
- The proxy port **must be explicit** (`--proxy HOST:PORT` or `TATOTALK_PROXY`). The client does not guess a local port. If an explicit proxy handshake fails, it falls back to a direct connection. `--proxy none` forces direct.

```bash
tatotalk --proxy none status
tatotalk --proxy 127.0.0.1:1080 status
```

---

## 8. Common misconceptions

| Misconception | What is actually true |
| :--- | :--- |
| "It is a fully private protocol" | Standard MTProto 2.0 plus `obfuscated2` |
| "Sending requires hooking the GUI process" | A plain socket to the DC. The GUI does not need to stay running. |
| "`pt::TLS` is the transport" | The client's local OpenSSL wrapper. It is not used on the DC path. |
| "A private KDF has to be reversed first" | Read 256 bytes once from a logged-in client and cache them at `$TATOTALK_HOME/authkey.bin` |
| "`server_salt` is a fixed value" | The server assigns a new salt on every connection. Never hard-code it. |
