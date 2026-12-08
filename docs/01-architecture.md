# 01 · 传输栈架构

> 这一份讲**为什么能连上**。看懂这个，后面的 CLI 用法才有意义。

---

## 1. 分层总览

从下往上，一条消息要穿过这些层：

```
┌─────────────────────────────────────────────────┐
│  MTProto 2.0 消息体                              │  message#81FF9C4A { ... }
├─────────────────────────────────────────────────┤
│  MTProto 2.0 加密信封                            │  auth_key_id(8) | msg_key(16) | AES-IGE(inner)
│    inner = salt(8) | session_id(8) | msg_id(8)  │
│          | seq_no(4) | len(4) | payload | pad    │
├─────────────────────────────────────────────────┤
│  Abridged 分帧                                   │  1 byte (n<0x7F) 或 7F + 3 bytes
├─────────────────────────────────────────────────┤
│  obfuscated2 混淆                                │  64 字节随机头 → AES-CTR 双向流
├─────────────────────────────────────────────────┤
│  TCP                                             │  DC:port（动态下发）
│  └─ 可选 SOCKS5                                   │  显式 --proxy / TATOTALK_PROXY
└─────────────────────────────────────────────────┘
```

**没有 TLS。** 静态符号里的 `pt::TLS` 是客户端自己的 OpenSSL 封装，用于内部/本地通信，**客户端到 DC 这条链路不走它**。实测 20334 端口对标准 TLS 握手返回 `WRONG_VERSION_NUMBER`，直接走 `obfuscated2` 即可正常通信。

**DC 地址是动态的**：客户端从本地 `pdata/dc.endpoints` 读取，服务端也通过 `help.getConfig` 下发。不同区域与时段分配到的节点 IP 会发生变化，代码中不得假设单一固定节点。

---

## 2. obfuscated2 握手（64 字节头）

```python
hdr = os.urandom(64)
# 前 4 字节不能是 HTTP 方法名，也不能是 0xEF
while hdr[0] == 0xEF or hdr[:4] in (b"GET ", b"POST", b"PVrG"):
    hdr = os.urandom(64)

# ✅ 加密方向：直接用
enc_key = hdr[8:40]      # 32 字节
enc_iv  = hdr[40:56]     # 16 字节

# ✅ 解密方向：对 48 字节块「整体」反转后再切
_rev    = bytes(reversed(bytes(hdr[8:56])))
dec_key = _rev[:32]
dec_iv  = _rev[32:48]

enc = AES-CTR(enc_key, enc_iv)
dec = AES-CTR(dec_key, dec_iv)

# ✅ 只换最后 8 字节，用 enc 对「整个 64 字节头」加密后取 [56:64]
hdr[56:64] = enc.encrypt(bytes(hdr))[56:64]
sock.sendall(bytes(hdr))
```

### ⚠️ 三个致命细节

1. **不要写 `hdr[56:60] = EF EF EF EF`**。
   官方客户端实现里没有这行。在 84 MB Linux ELF 中搜索 `mov byte [reg+0x38], 0xEF` **出现 0 次**。加上这行会导致服务端静默丢包。

2. **`reverse(key) + reverse(iv) ≠ reverse(key + iv)`**。
   解密方向必须整体反转 48 字节再切前 32 / 后 16。分别反转解出来是乱码。

3. **判据要能自证**：解出来的内层 `auth_key_id` 必须等于 `SHA1(auth_key)[12:20]`。仅「收到字节了」不算成功。

细节见 [04-pitfalls.md](04-pitfalls.md)。

---

## 3. MTProto 2.0 加密信封

发送时构造加密包：

```python
inner = (
    struct.pack("<QQQI", server_salt, session_id, msg_id, seq_no * 2 + 1)
    + struct.pack("<I", len(payload))
    + payload
)

# 填充：总长必须是 16 的倍数，且 pad 至少 12 字节
pad = 16 - (len(inner) % 16)
if pad < 12:
    pad += 16
inner += os.urandom(pad)

# msg_key = SHA256(auth_key[88:120] || inner)[:16]
msg_key = hashlib.sha256(auth_key[88:120] + inner).digest()[:16]

# AES key/iv 由 msg_key 和 auth_key 派生
ak, aiv = _prepare_aes(auth_key, msg_key, incoming=False)
enc = struct.pack("<Q", key_id) + msg_key + _ige_encrypt(inner, ak, aiv)
```

`_prepare_aes` 是 MTProto 2.0 的标准派生：

```python
def _prepare_aes(key, msg_key, incoming):
    x = 8 if incoming else 0
    sha_a = sha256(msg_key + key[x    : x+36 ]).digest()
    sha_b = sha256(key[x+40 : x+76] + msg_key).digest()
    return (sha_a[:8] + sha_b[8:24] + sha_a[24:32],   # AES key
            sha_b[:8] + sha_a[8:24] + sha_b[24:32])   # AES IV
```

**注意**：`x=8` 只对 incoming 生效。收发方向切勿写反。

---

## 4. 握手时序

**实测的必经流程**（不是异常分支，是主路径）：

```
client                                     server
  │                                          │
  ├── ping#7ABE77EC  (初始 salt=0) ─────────►│
  │                                          │
  │◄── bad_server_salt#EDAB447B ─────────────┤   ← 首包必现！
  │      带 bad_msg_id/seq/errcode/新盐       │
  │                                          │
  ├── ping#7ABE77EC  (用新盐重发) ──────────►│
  │                                          │
  │◄── new_session_created#9EC20908 ─────────┤   ← first_msg_id + salt
  ├── msgs_ack#62D6B459 ────────────────────►│
  │                                          │
  │◄──────── pong#347773C5 ──────────────────┤   ← 握手完成
```

`bad_server_salt#EDAB447B` 解密后负载结构：

```
+0x00  7b 44 ab ed              = 0xEDAB447B  bad_server_salt
+0x04  <8 bytes>                = bad_msg_id
+0x0c  <4 bytes>                = bad_msg_seq
+0x10  30 00 00 00              = error_code
+0x14  <8 bytes>                = 新 server_salt
```

```python
if ctor == CTOR_BAD_SERVER_SALT:
    _, _, _, salt = struct.unpack_from("<QIIQ", body, 4)
    self.server_salt = salt
    continue          # 用新盐重新 ping
```

**关键**：`server_salt` **绝不能硬编码**（例如由 `0x1122334455667788` 变为 `0xAABBCCDDEEFF0011`），换机器、跨时段或服务端重启都会变。把它当异常直接抛出将永远无法建连。

---

## 5. 响应处理

响应外面包了一层 `rpc_result#F35C6D01`：

```python
if ctor == CTOR_RPC_RESULT:
    if struct.unpack_from("<Q", body, 4)[0] != sent_mid:
        continue                    # 不是这次的响应，跳过
    inner = body[12:]
    ic = struct.unpack_from("<I", inner, 0)[0]

    # 两种 gzip 构造器都要认
    if ic in (CTOR_GZIP_PACKED, CTOR_GZIP_PACKED_ALT):   # 0x3072C41E / 0x3072CFA1
        glen = inner[4]
        if glen < 254:
            return gzip.decompress(inner[5 : 5 + glen])
        glen = int.from_bytes(inner[5:8], "little")
        return gzip.decompress(inner[8 : 8 + glen])

    return inner
```

**坑**：`GzipPacked` 有**两个**构造器（`0x3072C41E` 和 `0x3072CFA1`），只认一个会在大消息上静默失败。

---

## 6. 会话生命周期

| 项 | 说明 |
| :--- | :--- |
| `session_id` | 每次连接随机 8 字节，**不跨连接复用** |
| `msg_id` | `time.time() * 2**32`，必须严格单调递增，且 4 字节对齐 |
| `seq_no` | 每个内容消息 +1，实际用 `seq_no * 2 + 1`；非内容确认消息（`msgs_ack`）填 `0` |
| 重连 | 连接断了就整个重建，`session_id` 换新的 |

`msg_id` 的坑：

```python
mid = int(time.time() * (1 << 32)) & ~3
if mid <= self.msg_id:
    mid = self.msg_id + 4       # 同一毫秒内连续发，必须手动推进
```

不推进的话，同一毫秒内发两条消息，服务端会认为是重放。

---

## 7. 重试与连接策略

DC 接受 TCP 很稳，但偶发在请求中途静默（不回包也不断开），超时后**必须重握手**再重发（直接重发会撞上过期盐）。

### DC 发现与 SOCKS5 代理

- 客户端本地缓存路径：`%APPDATA%\TatoTalk\pdata\dc.endpoints`（或旧版 `%APPDATA%\Potato Desktop\pdata\dc.endpoints`）。
- 服务端动态下发：`help.getConfig#C4F9186B`。
- 代理端口**必须显式指定**（`--proxy HOST:PORT` 或环境变量 `TATOTALK_PROXY`）：不隐式猜测本地端口；显式代理握手失败时会自动回退直连，`--proxy none` 强制直连。

```bash
tatotalk --proxy none status
tatotalk --proxy 127.0.0.1:1080 status
```

---

## 8. 常见认知纠偏

| 常见误区 | 实际情况 |
| :--- | :--- |
| 「是完全私有协议」 | 标准 MTProto 2.0 + `obfuscated2` 混淆 |
| 「必须 hook GUI 进程才能收发」 | 纯 socket 直连 DC，无需 GUI 常驻 |
| 「`pt::TLS` 是通信层」 | 只是客户端本机 OpenSSL 封装，不用于 DC 链路 |
| 「需要逆向私有 KDF 才能用」 | 只需从已登录客户端只读提取一次 256B `authkey.bin` 缓存到 `$TATOTALK_HOME/authkey.bin` |
| 「`server_salt` 固定」 | 每次连接由服务端动态下发，绝不能硬编码 |
