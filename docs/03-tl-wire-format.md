# 03 · TL 线格式

> Tato Talk（原 Potato）的部分字段顺序与上游 Telegram 不同。本文为逐字节对照客户端序列化/反序列化验证后的结果。

---

## 0. 为什么要重新核对

上游 tdesktop 的 `message#…` 布局是公开的，但客户端修改了部分字段顺序和宽度：

- peer id 在响应结构体里是 **4 字节**，而在请求 `inputPeer` 里也是 `int32(4) + access_hash(8)`
- 多出 `f_0c` / `f_10` / `f_24` / `f_28` 等字段
- `messageFwdHeader` 的 flag 位含义不同

直接套上游 schema 会**静默错位**——解析出异常数据但代码不报错。每个核心结构均按反汇编 `MTP*::read` / `write` 逐个确认。

---

## 1. `message#81FF9C4A`（及标准层 `0x44F9B43D`）

反汇编依据：`MTPmessage::read` @ `0x50CE77`（dispatcher @ `0x50CE4B`）。

| 偏移 | 字段 | 类型 | 条件 |
| :--- | :--- | :--- | :--- |
| `+0x00` | ctor | `0x81FF9C4A` | 总是 |
| `+0x04` | `flags` | int | 总是 |
| `+0x08` | `id` | int（常固定为 16） | 总是 |
| `+0x0c` | `real_id` (`f_0c`) | int（真实消息序号） | 总是 |
| `+0x10` | **`from_id`** | int（发送者 user_id） | 总是 |
| `+0x14` | `f_14` | int | `flags.8` |
| `+0x18` | `peer` | Peer（8 字节） | 总是 |
| `+0x20` | `fwd_header` | messageFwdHeader | `flags.2` |
| `+0x24` | `f_24` | int | `flags.11` |
| `+0x28` | `f_28` | int | `flags.3` |
| `+0x2c` | — | — | **无此字段**，见下 |
| `+0x30` | `text` | string | 总是 |

> **关键发现：`+0x10` 就是发送者 `from_id`**（例如 `user_100001` 发的消息 `from_id=100001`）。早期按上游忽略成无用字段时，`history` 无法区分发言人。
> 此外部分响应路径已切到标准布局 `message#44F9B43D`（无固定占位 `16`，`flags & 0x100` 控制 `from_id`），`types.rs` 已同时兼容两种构造器。

### 关键修正：没有流内 `f_2c`

上游有 `f_2c:int`，此处 **没有**。反汇编 `0x50CFED` 显示它是客户端计算值，不从流里读取。`peer(8 字节)` 之后直接是 `date` 和 `text`（无可选标志位时）。

### 构造器分发

```python
C_MESSAGE         = 0x81FF9C4A   # message (legacy/custom layout)
C_MESSAGE_SERVICE = 0x44F9B43D   # messageService / std message
C_MESSAGE_EMPTY   = 0x83E5DE54   # messageEmpty
C_MESSAGE_TIP     = 0x1BF84D13   # messageTip
```

`messageEmpty` 只有 `id`，读完即结束。

---

## 2. `Peer` 与 `inputPeer` 的宽度

```python
def _read_peer32(r):
    c = r.ctor()                    # 4 字节构造器
    name = PEER_NAMES.get(c)
    return {"type": name, "id": r.int()}    # ← 4 字节 id！
```

| 构造器 | 名称 |
| :--- | :--- |
| `0x9DB1BC6D` | `peerUser` |
| `0xBAD0E5BB` | `peerChat` |
| `0xBDDDE532` | `peerChannel` |

### `inputPeer` 请求宽度

```python
# inputPeer（请求）：id 是 32 位，access_hash 是 64 位
#   符号：_ZN17MTPDinputPeerUserC1E6MTPintRK7MTPlong
w.ctor(C_INPUT_PEER_USER)
w.int(user_id)                       # ← 4 字节，不是 8！
w.buf += struct.pack("<Q", access_hash)   # 8 字节
```

`inputPeerChannel#20ADAEF8` 同理（`id(int32) + access_hash(int64)`）。

> **坑**：id 写成 8 字节会导致后续字段错位 4 字节，服务端报 `checkGetUserMsgHistoryParam limit <= 0`；用错 peer 类型（如把 `channel` 当 `user`）则不报错、静默返回 0 条。

---

## 3. `messageFwdHeader#559EBE6D`

反汇编：`0x531760`。

```python
flags = r.int()
out["from_id"]      = r.int() if _flag(flags, 0) else None
date                = r.int()          # 总是
out["channel_post"] = r.int() if _flag(flags, 1) else None
out["f_18"]         = r.int() if _flag(flags, 2) else None
out["f_1c"]         = r.int() if _flag(flags, 3) else None
if _flag(flags, 4):
    out["f_20"] = r.int()
    out["f_28"] = r.int()              # 注意：bit 4 一次读两个
```

**与上游差异**：`from_id` 是 `int32` 而非 `Peer`，且 `bit 4` 一次带出两个字段。

---

## 4. `messageMediaPhoto#B5223B0F`

```python
ctor  = r.ctor()          # B5223B0F
flags = r.int()           # bit0 = photo 存在
if flags & 1:
    inner = r.ctor()      # 9288DD29 = photo
    pf = r.int()          # photo flags
    photo_id     = r.long()
    access_hash  = r.long()
    file_ref     = r.bytes_()
    date         = r.int()

    # sizes: vector<photoSize#77BFB61B>
    if r.peek_uint() == C_VECTOR:
        r.ctor(); n = r.uint()
        for _ in range(n):
            _skip_photo_size(r)

    if _flag(pf, 0):
        dc_id = r.int()
```

`sizes` 向量的存在建议通过 `peek_uint() == 0x1CB5C415` 探测，比猜 flag 更稳妥。

---

## 5. `messageMediaWebPage#A32DD600`

- `webPagePending#C586DA1C`：`id:long` + `date:int`（12 字节）。
- `webPage#5F07B4BC`：依次为 `flags:int`、`id:long`、`url:string (bit0)`、`display_url:string (bit1)`、`type:string (bit2)`、`site_name:string (bit3)`、`title:string (bit4)`、`description:string (bit5)`。

后续附加的 photo 与未知向量采用「截断跳过、由外层扫描下一记录构造器边界」的容错策略，避免错位污染后续记录。

---

## 6. `updates.state#A56C2A3E` 与容器类型

`updates.state` 顺序：`pts:int | qts:int | date:int | seq:int | unread_count:int`。

常用容器：

| 构造器 | 名称 | 载荷 |
| :--- | :--- | :--- |
| `0x1CB5C415` | `vector` | `count:uint` + 元素 |
| `0x8C718E87` | `messages.messages` | `messages:vector<Message>` + `chats` + `users` |
| `0x0B446AE3` | `messages.messagesSlice` | 同上 + `count` + `flags` |
| `0xB1636607` | `messages.dialogs` | `dialogs` + `messages` + `chats` + `users` |
| `0xF177E11A` | `messages.dialogsSlice` | 切片版 dialogs 容器 |

解析不定长容器时按已知构造器出现边界切分，即使单条未知消息也绝不污染后续消息。

---

## 7. `RichText` / 实体

`messageEntityUrl` 等共享 `ctor(4) + offset(4) + length(4)` 的 12 字节基础形状；若 `flags.0` 置位，后接 `url:string`。

---

## 8. 消息编辑与删除（反汇编还原）

### `messages.editMessage#05D1B8DD`

反汇编来源：`_ZNK23MTPmessages_editMessage5writeER7QVectorIiE` (`0x01CDD650`)：

```
0x00  05D1B8DD   ctor
0x04  flags:int
0x08  peer:InputPeer
0x..  id:int                 <- 必须传消息真实序号 real_id (f_0c)，不能传固定常量 16
[bit 11 置位 0x800]  message:string
[bit 2  置位 0x004]  reply_markup:ReplyMarkup
[bit 3  置位 0x008]  entities:Vector<MessageEntity>
```

### `messages.deleteMessages#E58E95D2`（普通私聊/群组）

```
0x00  E58E95D2   ctor
0x04  flags:int  (bit 0 = 1 表示为对方也撤回/revoke)
0x08  1CB5C415   vector
0x0C  count:int
0x10  id_1:int, id_2:int...  <- 消息真实序号 real_id
```

### `channels.deleteMessages#84C1FD4E`（频道/超级群）

```
0x00  84C1FD4E   ctor
0x04  channel:InputChannel  (ctor=0xAFEB712E | id:int(4) | access_hash:long(8))
0x..  1CB5C415   vector
0x..  count:int
0x..  id_1:int...
```

> **InputChannel 的 id 宽度铁律**：`id:int(4) + access_hash:long(8)`，切勿写成 `long(8)`。

### `message#81FF9C4A` 的 caption 与 reply_to

- **caption**：媒体消息 `message.text` 为空；说明文字位于 media 对象尾部、紧贴固定占位 `0x4F2B9479` 之前的 TL string。
- **`reply_to_msg_id`**：`flags bit3 (0x8)` 置位时，紧跟 `peer` 之后的第一个 `int` 即为 `reply_to_msg_id`（非上游的 bit 11）。

---

## 9. 文件分片上传与媒体发送（反汇编还原）

### `upload.saveFilePart#B304A621`

```
0x00  B304A621   ctor
0x04  file_id:long     (随机 64 位整数)
0x0C  file_part:int    (从 0 开始的分块序号)
0x10  bytes:bytes      (分块原始二进制数据，客户端实测 32KB/片)
```

响应：`boolTrue#997275B5`。**切勿额外写入 `file_total_parts`**，多写一个 `int` 服务端直接回 `400 INTERNAL`。

### `inputFile#F52FF27F` / `inputMediaUploadedDocument#E39621FD` / `inputMediaUploadedPhoto#2F37E231`

- `inputFile#F52FF27F`：`id:long` | `parts:int` | `name:string` | `md5_checksum:string`
- `inputMediaUploadedDocument#E39621FD`：`flags:int(0)` | `file:InputFile` | `mime_type:string` | `attributes:Vector<DocumentAttribute>`（必带 `documentAttributeFilename#15590068`）| `caption:string`
- `inputMediaUploadedPhoto#2F37E231`：`flags:int(0)` | `file:InputFile` | `caption:string`

### `messages.sendMedia#C8F16791`

```
0x00  C8F16791   ctor
0x04  flags:int
0x08  peer:InputPeer
[bit 0 置位] reply_to_msg_id:int
0x..  media:InputMedia
0x..  random_id:long
[bit 2 置位] reply_markup:ReplyMarkup
```

> ⚠️ **致命坑点**：当 `flags & 4 == 0` 时，末尾**直接结束**！绝不要多写 `int(0)`，否则破坏帧对齐导致服务端静默超时。

---

## 10. 搜索、草稿与群组特性

- **`messages.searchGlobal#9E3CACB0`**：`q:string | offset_date:int | offset_peer:InputPeer | offset_id:int | limit:int`。
- **`messages.search#039E9EA0`**：空过滤器构造器为 `inputMessagesFilterEmpty#57E2F66C`（非旧版 Telegram 的 `0x80C99721`）。
- **`messages.getAllDrafts#6A3F8D65` / `saveDraft`**：服务端返回 `NOT_IMPLEMENTED`（无云端草稿）。
- **`messages.getAllChats#EBA80FF0`**：仅返回普通小群（basic chat），不包含超级群/频道；统计全量群组必须走 `messages.getDialogs` 筛选 `peerChannel`（`0xBDDDE532`）。
