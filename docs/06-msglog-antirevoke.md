# 06 · 本地消息日志：防撤回 / 编辑对照设计规范

> 本文档说明 `msglog`、被动采集 `daemon` 与防撤回对比子系统的设计边界与存储契约。

---

## 0. 原理边界

- MTProto 服务端：**撤回 = 硬删除**（内容不随删除通知回传）；**编辑只保留终稿**（无历史版本接口）。
- 因此「查看已撤回消息」与「对比编辑前原文」的唯一可行原理是**本地缓存**：CLI 事先采集并落盘过的消息才具备对照依据，未采集过的历史消息无法凭空还原。

---

## 1. 分层架构

```
L1 存储层  src/commands/msglog.rs
           msglog_dir / log_message(_to) / read_peer_log(_from) / LogEntry / 32MB 轮转
L2 对照层  src/commands/revoke.rs
           cmd_revoke / compare_window：服务端现状 vs 本地日志 → 已撤回 / 已编辑清单 + 自愈补齐
L3 实时层  src/commands/daemon.rs
           cmd_watch --log / cmd_daemon：新消息落日志 + 本地单连接 RPC + 周期巡检 events.jsonl
```

- L1 为纯函数（目录可注入，单元测试不触碰真实用户目录）。
- `history` / `digest` / `export` 等只读命令**零副作用**，永远不修改 `msglog`。

---

## 2. 存储格式

- **路径**：`$TATOTALK_HOME/msglog/<ptype>_<id>.jsonl`（默认 `%APPDATA%\tatotalk-cli\msglog\...` 或 `~/.local/share/tatotalk-cli/msglog/...`）。
- **格式**：JSONL（**append-only**），每行一个版本，固定字段顺序：
  ```json
  {"real_id":123,"date":1732000000,"from_id":100001,"fwd_from":0,"reply_to":null,"text":"hello","media":""}
  ```
- **多版本聚合**：同一 `real_id` 出现多行即代表曾被编辑，`versions` 计为行数，最后一行生效。
- **轮转机制**：单文件超过 32 MB 自动移入 `msglog/archive/<peer>.<ms>.jsonl`，最多保留最近 3 个归档；若因外部程序占锁导致重命名失败则跳过，下轮再试，绝不删原文件。
- **健壮性**：读取时跳过损坏行不 panic；文件不存在视为空表。

---

## 3. 命令语义

### `revoke (--peer <会话> | --all) [--limit N] [--json]`

1. 拉取服务端最近 `N` 条（默认 200，上限 1000），得出 `server_ids` 与窗口下界 `window_floor`（窗口内最老的 `real_id`）。
2. 读取本地日志并按 `real_id` 聚合。
3. **自愈补齐**：窗口内服务端有、本地日志缺的条目自动补写入日志（`healed` 计数）。
4. **窗口内对照**（仅判定 `real_id >= window_floor` 的条目，避免把更早消息误判为撤回）：
   - 日志有、服务器缺 → **已撤回**（输出日志最后版本及编辑次数）；
   - 两边都在、文本不同 → **已编辑**（输出 `原文 → 现文`）。
5. `--all` 仅扫描已有本地日志的会话，请求量与活跃日志会话数成正比。

### `daemon` 常驻采集 + `events` 巡检

- `tatotalk daemon [--interval 20] [--sweep 12] [--watch-ids id1,id2]`：
  - 启动时若本地已有 `msglog`，以各会话本地最大 `real_id` 为水位播种，重启后自动回填停机期间漏采的消息。
  - 每轮刷新 `$TATOTALK_HOME/daemon.json`（`pid`、`last_run`、`dialogs`、`logged_total`、`interval`），启动时校验 PID 存活防双实例抢 `authkey.bin` 互踢。
  - 每 `sweep` 轮对有本地日志的会话执行一次 `compare_window`，新发现的撤回或编辑追加写入 `$TATOTALK_HOME/events.jsonl`（同一 `(peer, real_id, event)` 去重），可用 `tatotalk events` 查看。
  - 若传入 `--watch-ids`，匹配的发送者消息会顺带追加到 `$TATOTALK_HOME/feed.jsonl`，供 `tatotalk feed` 本地毫秒级读取。
  - 启用 `daemon_rpc`（`127.0.0.1:0` 随机端口 + 随机 Token 写入 `daemon-rpc.json`），让 `send` / `edit` / `history --json` 复用长连接。

---

## 4. `draft --text` 剪贴板降级说明

服务端实测未实现 `messages.saveDraft`（返回 `RPC 400: NOT_IMPLEMENTED`），因此无法通过协议将草稿写入桌面端输入框。`tatotalk draft --text "..."` 采用将文本无损写入系统剪贴板（Windows `clip`、macOS `pbcopy`、Linux `wl-copy`/`xclip`/`xsel`）的方案，由人工在客户端粘贴确认后发送。

---

## 5. 常用命令速查

```bash
# 启动常驻采集（防双实例）
tatotalk daemon --interval 5 --sweep 6

# 手动对照单个或全部会话的撤回与编辑
tatotalk revoke --peer "Demo Group" --limit 200
tatotalk revoke --all --json

# 查看自动巡检记录的撤回/编辑事件
tatotalk events --last 20

# 将文本写入剪贴板（不自动发送）
tatotalk draft --peer "Demo Group" --text "待发送内容"
```
