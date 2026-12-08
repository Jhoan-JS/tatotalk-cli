# 02 · CLI 参考手册

> 面向开发者与 AI Agent 的完整命令参考。所有核心命令均支持 `--json`，输出可直接解析。

---

## 0. 调用约定

```bash
tatotalk [全局选项] <子命令> [参数...]
```

- **全局选项**：
  - `--json`：输出机器可读的 JSON（放在子命令前或后均可，作为选项值时不误吞）。
  - `--proxy <host:port|none>`：指定 SOCKS5 代理（失败自动回退直连），或 `none` 强制直连。
  - `--dc <host:port>`：指定连接的 DC 端点（跨 DC 拉取文件时使用）。
  - `--tz <±HH:MM>`：显示时区，默认 `+08:00`（如 `--tz +00:00`、`--tz -05:00`）。
- **状态目录**：通过 `TATOTALK_HOME` 环境变量自定义，未设置时 Windows 默认 `%APPDATA%\tatotalk-cli`，Unix 默认 `~/.local/share/tatotalk-cli`。
- **AuthKey 初始化**：首次使用先登录 Tato Talk / Potato Desktop 桌面端，再执行 `python scripts/extract-authkey.py --save` 提取 256 字节密钥。

---

## 1. 连通与身份自检：`status`

检查当前 `authkey.bin` 连通性、端点、`server_salt`、`pts`/`qts` 与当前账号信息。

```bash
tatotalk status
tatotalk --json status
```

JSON 示例：
```json
{
  "status": "online",
  "protocol": "MTProto 2.0 (obfuscated2 TCP)",
  "endpoint": "13.248.205.64:20334",
  "proxy": "direct",
  "self": "Alice (user_100001)",
  "auth_key_id": "0x0123456789ABCDEF",
  "server_salt": "0x1122334455667788",
  "pts": 12045,
  "qts": 0,
  "seq": 1,
  "unread_count": 0,
  "date": "2026-12-01 10:00:00"
}
```

---

## 2. 会话解析与列表：`resolve` / `dialogs` / `groups` / `chatinfo` / `members`

### `resolve <名称>`
按会话显示名或用户名解析为标准 `peer` 标识符（`channel_<id>` / `chat_<id>` / `user_<id>`）及 `access_hash`。

```bash
tatotalk resolve "Demo Group"
tatotalk --json resolve "Demo Group"
```

### `dialogs [--limit N]`
列出会话列表、类型、未读数与 `@` 提醒数（`--limit` 上限 `1000`）。

```bash
tatotalk dialogs --limit 40
tatotalk --json dialogs --limit 40
```

### `groups` / `pinned` / `unread` / `mentions` / `read` / `readall`
- `tatotalk groups`：统计已加入的超级群、频道与普通群（不含私聊）。
- `tatotalk pinned`：列出置顶会话。
- `tatotalk unread`：列出存在未读消息的会话汇总。
- `tatotalk mentions --peer "Demo Group" [--limit 20]`：查看群内 `@我` 的未读消息。
- `tatotalk read --peer "Demo Group" [--max-id N]`：标记指定会话已读（省略 `--max-id` 表示全部已读）。
- `tatotalk readall`：一键标全部未读会话为已读。
- `tatotalk chatinfo --peer "Demo Group"`：查看会话详情（人数/简介/活跃状态）。
- `tatotalk members --peer "Demo Group" [--limit 50]`：列出群成员（上限 `200`）。

---

## 3. 消息读取、聚合与导出：`history` / `get` / `digest` / `export` / `search`

### `history`
```bash
tatotalk history --peer "Demo Group" --limit 20
tatotalk history --peer channel_200001 --offset-id 850 --limit 50
tatotalk history --peer "Demo Group" --from 100001 --days 7 --json
tatotalk history --peer "Demo Group" --since "2026-12-01 00:00" --until "2026-12-02 00:00"
```

- 关键约定：`message.id` 恒为 `16`，方括号中的序号才是唯一真消息 ID（`real_id`）。翻页与定位均传 `real_id`。
- 常用过滤：`--from <user_id>`、`--days N`（`0` 表示不限）、`--since`、`--until`、`--offset-id`。

### `get`
精准读取单条消息（包括发送者名称、回复引用、转发来源与媒体元信息）：
```bash
tatotalk get --peer "Demo Group" --id 838 --json
```

### `digest`
并发跨会话拉取最近发言并按会话分组展示，支持增量水位：
```bash
tatotalk digest --days 2 --per-chat 30 --chats 60
tatotalk digest --from 100001 --since-last --days 7 --json
tatotalk digest --chat "Demo Group" --since-ts 1733000000
```

- `--since-last`：读取并更新 `$TATOTALK_HOME/digest-state.json` 水位。
- `--since-ts N`：无状态时间戳窗口，不读写状态文件，适合外部定时任务调用。

### `export`
自动翻页导出整段历史到文件，支持 `txt`、`md`、`json`、`jsonl`（UTF-8 编码，`--max` 上限 `100000`）：
```bash
tatotalk export --peer "Demo Group" --out history.jsonl --format jsonl --max 5000 --days 30
```

### `search`
```bash
tatotalk search --peer "Demo Group" --query "deploy" --limit 20
tatotalk search --query "release" --from 100001 --offset-id 1000
```
- 不传 `--peer` 时走 `messages.searchGlobal` 全局搜索。
- 服务端忽略 `messages.search` 的 `from_id`，因此指定 `--from` 时由 CLI 放大拉取并在本地精确过滤。

---

## 4. 消息发送、编辑、撤回与群管理

### `send` / `edit` / `delete` / `forward`
```bash
tatotalk send --peer self --text "hello"
tatotalk send --peer "Demo Group" --text-file report.md --reply-to 838 --json
echo "multi-line text" | tatotalk send --peer self --stdin

tatotalk edit --peer "Demo Group" --id 839 --text "updated text"
tatotalk delete --peer "Demo Group" --id 839,840
tatotalk forward --peer "Group A" --id 62,64 --to "Group B"
```
- `send --json` 返回新消息的 `real_id`；`forward --json` 返回 `new_real_id`，均带真实回读确认。
- 长文本建议使用 `--text-file` 或 `--stdin`，避免受系统命令行长度限制（Windows 约 32 KB）。

### `pin` / `set-photo` / `draft`
```bash
tatotalk pin --peer "Demo Group" --id 838 --silent
tatotalk pin --peer "Demo Group" --unpin
tatotalk set-photo --peer "Demo Group" --file avatar.jpg
tatotalk draft --peer "Demo Group" --text "pending review"
```
- 服务端未实现云端草稿（`messages.saveDraft` 返回 `NOT_IMPLEMENTED`），`draft --text` 会将文本无损写入系统剪贴板供人工粘贴发送。

---

## 5. 媒体上传与断点续传下载

### `send-photo` / `send-media`
```bash
tatotalk send-photo --peer "Demo Group" --file shot.png --caption "screenshot"
tatotalk send-media --peer "Demo Group" --file package.zip --caption "build artifact"
```
- 内部采用 32 KB 分片上传（`upload.saveFilePart`）并附带 `documentAttributeFilename`，完成后回读确认。

### `download` / `save`
```bash
tatotalk download --peer "Demo Group" --id 822 --out ./downloads/file.zip
tatotalk save --peer "Demo Group" --limit 20 --dated --dir ./archive
```
- `download` 流式写入 `<目标>.part`，每 8 MB 输出进度到 stderr，按 `document.size` 校验后重命名；中断后重跑可断点续传（单文件上限受服务端 4 字节 offset 限制）。
- 省略 `--out` 或传目录时落盘到 `$TATOTALK_DOWNLOAD_DIR/<MMDD>/`（默认 `./downloads/<MMDD>/`）。

---

## 6. 常驻采集、本地 RPC 复用与防撤回

### `daemon`
```bash
tatotalk daemon --interval 5 --sweep 6
tatotalk daemon --interval 10 --sweep 12 --watch-ids 100001,100002
```
- **防撤回采集**：轮询全量会话并将新消息追加写入 `$TATOTALK_HOME/msglog/<peer>.jsonl`（超过 32 MB 自动轮转并保留 3 个归档）。
- **单连接本地 RPC 复用**：启动时在 `127.0.0.1:0` 绑定随机端口并生成 32 位随机 Token 写入 `daemon-rpc.json`；后续 `send`、`edit`、`history --json` 会自动复用 `daemon` 的长连接（<150 ms），零互踢。
- **进程自愈与防双实例**：通过 `daemon.json` 校验存活 PID 防双实例；主循环卡死超过 180 秒自退（退出码 2）。
- Windows 下支持 `--autostart` / `--autostart-remove` 注册或移除 `HKCU\...\Run` 自启项。

### `revoke` / `events` / `feed`
```bash
tatotalk revoke --peer "Demo Group" --limit 200
tatotalk revoke --all --json
tatotalk events --last 20
tatotalk feed --last 10 --json
```
- `revoke` 将服务器窗口消息与本地 `msglog` 对照，还原已撤回消息原文和编辑前后文本，并自动补齐漏采记录。
- `events` 查看 `daemon --sweep` 自动巡检落盘到 `events.jsonl` 的撤回/编辑事件。
- `feed` 零网络读取 `daemon` 按 `--watch-ids` 采集的 `feed.jsonl` 实时流。

### `watch` / `live` / `typing` / `diff`
- `watch --peer <会话> --interval 2 --timeout 60 [--log]` 或 `watch --all [--log]`：前台轮询监听新消息。
- `live [--seconds 30] [--direct]`：读取 `typing.json`（或直连）观察对方输入/上传文件状态。
- `typing --peer <会话> [--upload]`：向指定会话发送输入/上传状态广播。
- `diff [--seconds 30] [--pts N]`：调用 `updates.getDifference` 观察增量状态。

---

## 7. 底层协议调试：`schema` / `rpc` / `raw-getfile`

```bash
tatotalk schema getDialogs
tatotalk rpc updates.getState --json
tatotalk rpc messages.getHistory --peer "Demo Group" --arg offset_id=0 --arg offset_date=0 --arg add_offset=0 --arg limit=5 --arg max_id=0 --arg min_id=0 --arg hash=0
```

`rpc` 支持类型前缀：`int:`、`uint:`、`long:`、`ulong:`、`str:`、`vec:1,2,3`、`ctor:0x...`、`raw:<hex>`、`bool:true`，以及内联 peer 占位 `--arg peer="Demo Group"`。
