# 03 · TL wire format

> Some field order in Tato Talk (formerly Potato) differs from upstream Telegram. Every layout below was checked byte by byte against the client's serialize and deserialize code.

---

## 0. Why the layouts were rechecked

Upstream tdesktop publishes the `message#…` layout, but this client changed some field order and widths:

- A peer id inside a response struct is **4 bytes**. A request `inputPeer` is also `int32(4) + access_hash(8)`.
- Extra fields appear: `f_0c`, `f_10`, `f_24`, `f_28`, and others.
- Flag bits in `messageFwdHeader` mean something else.

Applying the upstream schema **shifts fields with no error**: the parser returns bad data and does not complain. Each core struct was confirmed from the disassembly of `MTP*::read` / `write`.

---

## 1. `message#81FF9C4A` (and the standard-layer `0x44F9B43D`)

Disassembly: `MTPmessage::read` at `0x50CE77` (dispatcher at `0x50CE4B`).

| Offset | Field | Type | Condition |
| :--- | :--- | :--- | :--- |
| `+0x00` | ctor | `0x81FF9C4A` | always |
| `+0x04` | `flags` | int | always |
| `+0x08` | `id` | int (often fixed at 16) | always |
| `+0x0c` | `real_id` (`f_0c`) | int (real message number) | always |
| `+0x10` | **`from_id`** | int (sender user_id) | always |
| `+0x14` | `f_14` | int | `flags.8` |
| `+0x18` | `peer` | Peer (8 bytes) | always |
| `+0x20` | `fwd_header` | messageFwdHeader | `flags.2` |
| `+0x24` | `f_24` | int | `flags.11` |
| `+0x28` | `f_28` | int | `flags.3` |
| `+0x2c` | — | — | **no field here**; see below |
| `+0x30` | `text` | string | always |

> **`+0x10` is the sender `from_id`** (a message from `user_100001` has `from_id=100001`). Treating that slot as an unused upstream field made `history` unable to tell speakers apart.
> Some response paths already use the standard layout `message#44F9B43D` (no fixed placeholder `16`; `flags & 0x100` gates `from_id`). `types.rs` accepts both constructors.

### Correction: there is no in-stream `f_2c`

Upstream has `f_2c:int`. This layout **does not**. Disassembly at `0x50CFED` shows it is computed by the client and is not read from the stream. After `peer` (8 bytes) come `date` and `text`, when no optional flags are set.

### Constructor dispatch

```python
C_MESSAGE         = 0x81FF9C4A   # message (legacy/custom layout)
C_MESSAGE_SERVICE = 0x44F9B43D   # messageService / std message
C_MESSAGE_EMPTY   = 0x83E5DE54   # messageEmpty
C_MESSAGE_TIP     = 0x1BF84D13   # messageTip
```

`messageEmpty` contains only `id`. Reading stops there.

---

## 2. Width of `Peer` and `inputPeer`

```python
def _read_peer32(r):
    c = r.ctor()                    # 4-byte constructor
    name = PEER_NAMES.get(c)
    return {"type": name, "id": r.int()}    # ← 4-byte id
```

| Constructor | Name |
| :--- | :--- |
| `0x9DB1BC6D` | `peerUser` |
| `0xBAD0E5BB` | `peerChat` |
| `0xBDDDE532` | `peerChannel` |

### `inputPeer` request width

```python
# inputPeer (request): id is 32-bit, access_hash is 64-bit
#   symbol: _ZN17MTPDinputPeerUserC1E6MTPintRK7MTPlong
w.ctor(C_INPUT_PEER_USER)
w.int(user_id)                       # ← 4 bytes, not 8
w.buf += struct.pack("<Q", access_hash)   # 8 bytes
```

`inputPeerChannel#20ADAEF8` has the same shape (`id(int32) + access_hash(int64)`).

> **Trap:** writing the id as 8 bytes shifts every later field by 4 bytes, and the server returns `checkGetUserMsgHistoryParam limit <= 0`. The wrong peer type (a `channel` sent as a `user`) returns 0 messages and no error.

---

## 3. `messageFwdHeader#559EBE6D`

Disassembly: `0x531760`.

```python
flags = r.int()
out["from_id"]      = r.int() if _flag(flags, 0) else None
date                = r.int()          # always
out["channel_post"] = r.int() if _flag(flags, 1) else None
out["f_18"]         = r.int() if _flag(flags, 2) else None
out["f_1c"]         = r.int() if _flag(flags, 3) else None
if _flag(flags, 4):
    out["f_20"] = r.int()
    out["f_28"] = r.int()              # bit 4 reads two fields
```

**Difference from upstream:** `from_id` is an `int32`, not a `Peer`, and `bit 4` pulls two fields at once.

---

## 4. `messageMediaPhoto#B5223B0F`

```python
ctor  = r.ctor()          # B5223B0F
flags = r.int()           # bit0 = photo present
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

Detect the `sizes` vector with `peek_uint() == 0x1CB5C415`. That is more reliable than guessing a flag.

---

## 5. `messageMediaWebPage#A32DD600`

- `webPagePending#C586DA1C`: `id:long` + `date:int` (12 bytes).
- `webPage#5F07B4BC`, in order: `flags:int`, `id:long`, `url:string (bit0)`, `display_url:string (bit1)`, `type:string (bit2)`, `site_name:string (bit3)`, `title:string (bit4)`, `description:string (bit5)`.

A trailing photo and any unknown vector are truncated and skipped. The outer scan uses the next record's constructor as the boundary, so a bad field does not corrupt later records.

---

## 6. `updates.state#A56C2A3E` and container types

`updates.state` order: `pts:int | qts:int | date:int | seq:int | unread_count:int`.

Common containers:

| Constructor | Name | Payload |
| :--- | :--- | :--- |
| `0x1CB5C415` | `vector` | `count:uint` + elements |
| `0x8C718E87` | `messages.messages` | `messages:vector<Message>` + `chats` + `users` |
| `0x0B446AE3` | `messages.messagesSlice` | same as above, plus `count` and `flags` |
| `0xB1636607` | `messages.dialogs` | `dialogs` + `messages` + `chats` + `users` |
| `0xF177E11A` | `messages.dialogsSlice` | sliced dialogs container |

Split a variable-length container on known constructor boundaries. One unknown message must not corrupt the messages after it.

---

## 7. `RichText` / entities

`messageEntityUrl` and similar entities share a 12-byte base: `ctor(4) + offset(4) + length(4)`. If `flags.0` is set, `url:string` follows.

---

## 8. Edit and delete (from disassembly)

### `messages.editMessage#05D1B8DD`

Disassembly: `_ZNK23MTPmessages_editMessage5writeER7QVectorIiE` (`0x01CDD650`):

```
0x00  05D1B8DD   ctor
0x04  flags:int
0x08  peer:InputPeer
0x..  id:int                 <- must be the real message number real_id (f_0c), not the fixed constant 16
[bit 11 set, 0x800]  message:string
[bit 2  set, 0x004]  reply_markup:ReplyMarkup
[bit 3  set, 0x008]  entities:Vector<MessageEntity>
```

### `messages.deleteMessages#E58E95D2` (private chats and basic groups)

```
0x00  E58E95D2   ctor
0x04  flags:int  (bit 0 = 1 also revokes the message for the other party)
0x08  1CB5C415   vector
0x0C  count:int
0x10  id_1:int, id_2:int...  <- real message numbers (real_id)
```

### `channels.deleteMessages#84C1FD4E` (channels and supergroups)

```
0x00  84C1FD4E   ctor
0x04  channel:InputChannel  (ctor=0xAFEB712E | id:int(4) | access_hash:long(8))
0x..  1CB5C415   vector
0x..  count:int
0x..  id_1:int...
```

> **InputChannel id width is fixed:** `id:int(4) + access_hash:long(8)`. Do not write the id as `long(8)`.

### Caption and reply_to on `message#81FF9C4A`

- **caption:** on a media message, `message.text` is empty. The caption is the TL string at the end of the media object, immediately before the fixed placeholder `0x4F2B9479`.
- **`reply_to_msg_id`:** when `flags bit3 (0x8)` is set, the first `int` after `peer` is `reply_to_msg_id`. Upstream uses bit 11 for this.

---

## 9. Chunked upload and sendMedia (from disassembly)

### `upload.saveFilePart#B304A621`

```
0x00  B304A621   ctor
0x04  file_id:long     (random 64-bit integer)
0x0C  file_part:int    (part index, starting at 0)
0x10  bytes:bytes      (raw part bytes; the client uses 32KB per part)
```

Response: `boolTrue#997275B5`. **Do not also write `file_total_parts`.** One extra `int` makes the server return `400 INTERNAL`.

### `inputFile#F52FF27F` / `inputMediaUploadedDocument#E39621FD` / `inputMediaUploadedPhoto#2F37E231`

- `inputFile#F52FF27F`: `id:long` | `parts:int` | `name:string` | `md5_checksum:string`
- `inputMediaUploadedDocument#E39621FD`: `flags:int(0)` | `file:InputFile` | `mime_type:string` | `attributes:Vector<DocumentAttribute>` (must include `documentAttributeFilename#15590068`) | `caption:string`
- `inputMediaUploadedPhoto#2F37E231`: `flags:int(0)` | `file:InputFile` | `caption:string`

### `messages.sendMedia#C8F16791`

```
0x00  C8F16791   ctor
0x04  flags:int
0x08  peer:InputPeer
[bit 0 set] reply_to_msg_id:int
0x..  media:InputMedia
0x..  random_id:long
[bit 2 set] reply_markup:ReplyMarkup
```

> **Fatal trap:** when `flags & 4 == 0`, the object **ends there**. Do not write an extra `int(0)`. Those 4 bytes break frame alignment and the server times out with no reply.

---

## 10. Search, drafts, and group behavior

- **`messages.searchGlobal#9E3CACB0`:** `q:string | offset_date:int | offset_peer:InputPeer | offset_id:int | limit:int`.
- **`messages.search#039E9EA0`:** the empty filter constructor is `inputMessagesFilterEmpty#57E2F66C` (not the older Telegram value `0x80C99721`).
- **`messages.getAllDrafts#6A3F8D65` / `saveDraft`:** the server returns `NOT_IMPLEMENTED` (no cloud drafts).
- **`messages.getAllChats#EBA80FF0`:** returns only basic chats. Supergroups and channels are absent. A full group count must use `messages.getDialogs` and keep `peerChannel` (`0xBDDDE532`).
