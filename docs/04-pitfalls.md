# 04 · 踩坑记录（按故障域收敛）

> 每条均为协议实现与排障过程中真实踩过的坑与已验证解法。

## 结论速查

| 症状 / 触发条件 | 一行根因与解法 | 详见 |
| :--- | :--- | :--- |
| TCP 通但 `recv()` 完全静默 30s 超时 | `obfuscated2` 禁写 `EF EF EF EF`，解密 key/iv 须整块反转 `hdr[8:56]` 后再切 | §1 |
| `history --peer` 返 0 条或 `limit <= 0` | `inputPeer` 的 id 是 `int32`（4B 非 8B），ctor 必须从 schema 取（`peerChannel=0xBDDDE532`） | §2 |
| `messages.sendMedia` 静默超时 30s | `flags & 4 == 0` 时不写末尾 `int(0)`，多写 4B 破帧对齐 | §2 |
| `getDialogs` / `history` 断连或用户全变 `unknown` | 服务端严审 `getDialogs#A0EE3B73` 6 字段、`msgs_ack` 须带 `Vector` ctor，且 `user` 切为标准 `0x2E13F4C3` | §2 |
| `message.id` 全是 16 / `dialogs` 越界 4B | 真实序号在 `+0x0c`（`real_id`）；`dialogs` 按构造器切分而非硬推偏移 | §3 |
| 响应乱码 / 过期盐 / ack 风暴 | 认全双 `GzipPacked` ctor；超时重握手取新盐；仅对主动 `updates` 回 `seq_no=0` 的 ack | §4 |
| 本机时钟偏移导致握手超时 | 服务端回 `bad_msg_notification#A7EFF811`（16/17）常包在 `msg_container#73F1F8DC`，须自动校准 `time_offset` | §4 |
| 历史导出截断 / 回读假成功 / 参数静默失效 | 统一按 `real_id > 基线` 精确回读、未知参数报错、按魔数定扩展名 | §6 |

---

## 1. 传输握手与 obfuscated2 加密

### 【现象】
TCP 连通（ESTABLISHED），但 `sock.recv()` 零字节直到 30s 超时；换 DC/端口/代理均无效。

### 【根因与解法】
1. **禁止覆写 `hdr[56:60] = 0xEFEFEFEF`**：官方实现仅执行 `buf[56:64] = keystream[56:64]`，84 MB ELF 全量搜索 `0xEF` 写入为 0 次。加上覆写会导致服务端静默丢包。
2. **解密方向必须整块反转 48 字节再切片**：`reverse(key) + reverse(iv) != reverse(key + iv)`。
   ```python
   enc_key, enc_iv = hdr[8:40], hdr[40:56]
   rev = bytes(reversed(hdr[8:56]))
   dec_key, dec_iv = rev[:32], rev[32:48]
   ```
3. **自证判据**：服务端回包解密后，Abridged 帧内层 `auth_key_id` 必须等于自身 `SHA1(auth_key)[12:20]`。
4. **`bad_server_salt#EDAB447B` 是必经流程**：首包用初始盐（如 `0`）必回新盐，握手必须取新盐重发 `ping`（最多重试 10 次），不可当异常抛出。

---

## 2. TL 编码、Peer 宽度与草稿/群组真相

### 【Peer 编码与 `contacts.found`】
- **ctor 必须查 schema**：`peerChat = 0xBAD0E5BB`、`peerChannel = 0xBDDDE532`（`> 2^31`，必须用 `uint32` 读，不能读成有符号负数，且不可误当 `access_hash`）。
- **`inputPeer` 的 id 宽度为 `int32`（4 字节）而非 `int64`**：二进制符号 `MTPDinputPeerUser(MTPint const&, MTPlong const&)` 证实布局为 `ctor(4) + id(4) + access_hash(8)`。判据：服务端报 `limit <= 0` 说明 peer 宽度错位，报 `some one is zero` 说明顺序对但 id/hash 为 0。
- **`contacts.found` 的两个 Vector 长度不等**：不能按下标配对，必须按 `peer_id` 关联。

### 【`messages.sendMedia` 静默超时】
- 汇编 `messages_sendMedia::write`（`0x01CDF52C`）在 `flags & 4 == 0` 时直接返回，**绝不写末尾 `int(0)`**；多写 4 字节会破坏 Abridged 帧长对齐导致服务端静默丢包。

### 【`messages.getDialogs#A0EE3B73` 与 `msgs_ack#62D6B459` 缺字段触发未加密 `-404`】
- **现象**：`dialogs` / `history` / `daemon` 报 `RPC 响应超时：failed to fill whole buffer` 或解密失败，同连接第 2 个 RPC 必断连，但桌面端正常。
- **根因（两处 TL 缺字段叠加）**：
  1. 反汇编证实 `messages_getDialogs::write` 实为 6 字段（`flags:int`、`[folder_id]`、`offset_date:int`、`offset_id:int`、`offset_peer:InputPeer(0x7F3B18EA)`、`limit:int`、`hash:int`）；旧版仅发 4 个 `int` 会触发严审拒收。
  2. `msgs_ack#62D6B459` 漏写 `Vector<long>` 构造器 `0x1CB5C415`；收到首个 `new_session_created` 回复畸形 `msgs_ack` 后，服务端立刻回未加密 4 字节 `-404`（`6cfeffff`）并关连接。
- **解法**：
  1. 统一使用 `build_get_dialogs_req(limit)` 写满 28 字节（单测锁死）。
  2. `build_msgs_ack(rmid)` 补齐 `0x1CB5C415`，并拦截未加密 `-404`、超大帧与非 16B 对齐密文。
  3. `types.rs` 同时兼容 `messages.dialogsSlice#F177E11A`、`dialog#2C171F72`、`message#44F9B43D`、`fileLocation#53D69076` 以及新旧 `user#2E13F4C3` / `user#BCB626C1`。
  4. TatoTalk（`Tatotalk.exe`）与 Potato Desktop（`Potato.exe`）可各自持有独立会话密钥共存，用 `scripts/extract-authkey.py` 提取对应进程的 `authkey.bin` 即可零互踢运行。

### 【草稿与群组协议边界】
- `messages.getAllDrafts` / `saveDraft` 均返回 `NOT_IMPLEMENTED`（写入草稿改走剪贴板，但跨设备实时推送 `updateDraftMessage#EE2BB969` 可读明文）。
- `messages.getAllChats` 只返早期普通小群；统计超级群/频道必须走 `messages.getDialogs` 筛选 `peerChannel`（`0xBDDDE532`）。

---

## 3. 消息解析与容器切分

- **`message.id` 恒为 16**：`message#81FF9C4A` 偏移 `+0x08` 固定为 16，真实消息序号在 `+0x0c`（`real_id`）。去重键需结合 `(real_id/id, date_unix, text[:64], len(text))`。
- **`dialogs` 与 `pinned` 容器切分**：`Dialog#73ABB983` 内 peer 为 4B id、外层含 8B 字段，手推易偏移 +4（判据：`unread_count` 出现 `4294967295` 类天文数）。解法：按构造器字节位置切分记录。`messages.getPinnedDialogs#D6B94DF2` 返回 `messages.peerDialogs#3371C354`，同样走扫描解析。

---

## 4. 解压缩、序列号、重连与 ACK 纪律

- **双 `GzipPacked` 构造器**：同时识别 `0x3072C41E` 与 `0x3072CFA1`；长度字段 `< 254` 为 1 字节，否则 3 字节小端。
- **`msg_id` 严格单调递增**：同一毫秒内连续发包须保证 `if mid <= self.msg_id: mid = self.msg_id + 4`（保持 `& ~3` 4 字节对齐）。
- **超时必须重握手**：DC 超时期间可能换盐，直接重发会连续撞 `bad_server_salt`，须重握手取新盐后再发。
- **ACK 仅确认服务端主动推送（防 ACK 风暴）**：非内容消息 `msgs_ack` 的 `seq_no` 必须为 `0`；且仅对服务端主动推送（如 `updates`）回 ack，**跳过 `rpc_result` / `rpc_error` / `msgs_ack` / `pong`**，防止双向互 ack 死循环。
- **时钟偏移自校准与容器解包**：`handshake` 与 `invoke` 须先拆解 `msg_container#73F1F8DC`，遇 `bad_msg_notification#A7EFF811`（`error_code` 16/17）按服务端 `msg_id >> 32` 自动校准 `time_offset` 并重置 `msg_id`/`seq_no`/`session_id` 重试，避免本地时钟偏差导致握手失败。

---

## 5. 终端、缓存与运行环境陷阱

- **Windows 控制台中文乱码**：PowerShell 调原生 exe 默认按 GBK 解码；脚本内须设 `[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)` 或落盘重定向按 UTF-8 读取。
- **`auth_key` 写坏为 257 字节**：二进制密钥必须二进制模式写盘 + `fsync` + 原子替换，并用 `icacls`（或 `chmod 600`）收紧权限。
- **Shell 元字符**：消息文本含 `| & < > ;` 在终端中应用单引号包裹或改走 `--text-file` / `--stdin`。

---

## 6. 审计缺陷与防复发速查

| 类别 | 问题项 | 根因 | 已生效修法 |
| :--- | :--- | :--- | :--- |
| 协议常量 | `updateNewChannelMessage` 常量错 | 原值不存在，且误把 `msgs_ack(0x62D6B459)` 当新消息 | 改 `0x62BA04D9`，且要求紧跟消息构造器 |
| 协议边界 | `search --from` 服务端忽略 | 服务端不认 `messages.search` 的 `from_id` | 取 `limit*4`（≤100）后本地按 `from_id` 过滤 |
| 解析边界 | 裸数字 id 报 `peer_0` 误导 | 当会话名送 `contacts.search` 返回空 peer | `resolve_or_name` 支持裸数字实体表匹配 + 严格校验 `id>0` |
| 导出分页 | `export --since/--days` 只导 1 页 | 把消息 `real_id` 与 unix 时间戳混比恒停 | 比较 `msgs.last().date_unix` 与 `since` |
| 导出分页 | `export --max N` 无效 / 与 `--from` 打架 | 整页累积判断失效；分页后才按 from 过滤 | 分页内先按 `from_id` 过滤，超 `max` 停并取最新 `max` 条；`--max 0` 报错 |
| 回读窗口 | `download`/`edit`/`delete` 找不到老消息 | 固定拉最近 50/100 条 | 改 `fetch_history_at(offset_id = msg_id+1, limit = 1)` 精确回读 |
| 回读假阳性 | `send`/`send-media`/`forward` 假成功 | 只查最近 30 条含同文本/`[图片]` | 发送前先取基线 `before_id`，要求 `real_id > before_id` 且内容/类型匹配 |
| 参数解析 | `--json` 后置失效 / 未知参数静默忽略 | 仅全局解析识别；未校验未知 `--` 参数 | 子命令同认 `--json`；未知 `--` 参数直接报错并列支持项 |
| 参数语义 | `--tz +0800` 报错 / `--days 0` 语义不一 | 未先剥符号把 `+0800` 当 800h；语义冲突 | 先剥符号再按 4 位 HHMM 解析；统一 `--days 0 = 不限` |
| 边界体验 | `watch --timeout 0` 秒退 / 0 字节上传报 400 | 0 超时未跑一轮；空文件直发服务端 | `timeout<=0` 按 0.5s 至少跑一轮；本地拦截 0 字节文件 |
| 并发代理 | `digest` 并发 worker 忽略 `--proxy` | worker 只读 env 未继承 CLI 代理参数 | 将主连接代理透传给所有并发 worker |
| 媒体保存 | photo 一律存 `.jpg` | 硬编码后缀，PNG/WebP 全写错 | 下载后按字节魔数 `ext_from_magic` 纠正扩展名 |
