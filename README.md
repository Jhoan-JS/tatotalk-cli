# TatoTalk CLI

[简体中文](README.md) | [English](README_EN.md)

**Tato Talk**（原 Potato Chat，官网：[https://tatotalk.cc/](https://tatotalk.cc/)）纯协议 **Rust** 原生单文件 CLI 与 MTProto 2.0 协议库。

> 无需 GUI 自动化或桌面端注入，直连 DC 节点收发消息、断点续传媒体、采集本地消息日志与防撤回对照，同时为命令行用户和 AI Agent（支持 `--json`）提供开箱即用的标准化接口。

---

## 核心特性

- **纯协议零运行时依赖**：内建完整的 MTProto 2.0 加密信封（AES-256-IGE / AES-256-CTR / SHA-256 / SHA-1）、Abridged 分帧与 `obfuscated2` 64 字节传输混淆，支持直连与 SOCKS5 代理。
- **40+ 实用子命令**：覆盖会话管理、历史读取、跨会话聚合（`digest`）、全量导出（`txt`/`md`/`json`/`jsonl`）、关键词搜索、消息发送/编辑/撤回/转发/置顶、大文件分片上传与断点续传下载。
- **被动防撤回与单连接本地 RPC**：`daemon` 持续将所有会话新消息写入本地 append-only `msglog/*.jsonl` 并巡检撤回/编辑事件（`events.jsonl`）；同时暴露带随机 Token 的 `127.0.0.1` 本地 RPC，供 `send` / `edit` / `history --json` 毫秒级复用长连接，避免多进程抢占 `authkey.bin` 触发服务端互踢。
- **1280 个逆向 TL 构造器**：覆盖 38 个命名空间，可通过 `tatotalk schema <关键词>` 与 `tatotalk rpc <METHOD>` 直接调用任意底层接口。
- **Library + Binary 双形态**：既可作为独立二进制 `tatotalk` 使用，也可作为 Rust crate `tatotalk-cli` 被上层自动化工具通过 `CliProfile` 嵌入封装。

---

## 协议与架构分层

```
┌────────────────────────────────────────────────────────┐
│  CLI / Library Layer (src/cli.rs, src/commands/*)      │
│  40+ 子命令 · --json 输出 · daemon_rpc 本地长连接复用   │
├────────────────────────────────────────────────────────┤
│  TL Serialization & Schema (src/tl.rs, src/schema.rs)  │
│  1280 个构造器 · 实体/消息/媒体解析 (src/types.rs)       │
├────────────────────────────────────────────────────────┤
│  MTProto 2.0 Envelope (src/transport.rs, src/crypto.rs)│
│  auth_key_id(8) | msg_key(16) | AES-IGE(inner)         │
├────────────────────────────────────────────────────────┤
│  Abridged Framing + obfuscated2 (64B Header, AES-CTR)  │
├────────────────────────────────────────────────────────┤
│  TCP / Optional SOCKS5 (--proxy / TATOTALK_PROXY)      │
└────────────────────────────────────────────────────────┘
```

---

## 快速开始

### 1. 编译构建

需要 Rust toolchain（1.70+）：

```bash
git clone https://github.com/<your-username>/tatotalk-cli.git
cd tatotalk-cli
cargo build --release
```

生成的可执行文件位于 `target/release/tatotalk`（Windows 为 `target/release/tatotalk.exe`）。

> 若仓库路径含非 ASCII 字符或仅安装 GNU 工具链（Windows），可指定：`CARGO_TARGET_DIR=/tmp/tatotalk-target cargo build --release`。

### 2. 提取 AuthKey（仅需一次）

`tatotalk` 复用桌面端已登录会话的 256 字节 MTProto `AuthKey`（本地缓存于 `authkey.bin`，不储存账号密码，也不会与桌面端互踢）：

1. 在本地打开并登录 **Tato Talk**（`Tatotalk.exe`）或 **Potato Desktop**（`Potato.exe`）。
2. 先以只读模式（默认 `--dry-run`）验证扫描结果：
   ```bash
   python scripts/extract-authkey.py
   ```
3. 确认命中有效密钥后写入本地缓存：
   ```bash
   python scripts/extract-authkey.py --save
   ```
   默认保存至 `%APPDATA%\tatotalk-cli\authkey.bin`（或 `$TATOTALK_HOME/authkey.bin`），Windows 下会自动收紧 ACL 仅当前用户可读写。

### 3. 验证连通性

```bash
tatotalk status
tatotalk --json status
tatotalk dialogs --limit 20
```

---

## 常用命令速查

| 分类 | 命令 | 说明 |
| :--- | :--- | :--- |
| **连通与解析** | `status` / `resolve <名称>` | 自检协议连接状态 / 显示名转 `channel_`/`user_` Peer 与 `access_hash` |
| **会话与群组** | `dialogs` / `groups` / `chatinfo` / `members` / `pinned` / `unread` / `mentions` / `read` / `readall` | 列会话、群详情、成员、@提及与已读标记 |
| **历史与搜索** | `history` / `get` / `digest` / `export` / `search` | 读历史（支持 `--days`/`--since`/`--until`/`--from`）、跨会话聚合、导出 `jsonl`、关键字搜索 |
| **消息操作** | `send` / `edit` / `delete` / `forward` / `pin` / `set-photo` / `draft` | 发文本（支持 `--text-file`/`--stdin`/`--reply-to`）、编辑、批量撤回、转发、置顶、写剪贴板 |
| **媒体传输** | `send-photo` / `send-media` / `download` / `save` | 32KB 分片上传；`download` 流式写入 `.part` 支持断点续传；`save` 按日期批量归档 |
| **采集防撤回** | `daemon` / `watch` / `revoke` / `events` / `feed` / `live` / `typing` / `diff` | 常驻采集进 `msglog/`、本地 RPC 复用、撤回/编辑对比与实时状态 |
| **底层协议** | `schema [关键词]` / `rpc <METHOD>` / `raw-getfile` | 检索 1280 个 TL 构造器并直接发起原始 RPC 调用 |

> 完整参数说明与 JSON 示例请查阅 [`docs/02-cli-reference.md`](docs/02-cli-reference.md)。

---

## 环境变量配置

| 变量名 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `TATOTALK_HOME` | Windows: `%APPDATA%\tatotalk-cli`<br>Unix: `~/.local/share/tatotalk-cli` | 存放 `authkey.bin`、`msglog/`、`events.jsonl`、`daemon-rpc.json` 等本地数据 |
| `TATOTALK_PROXY` | 无（直连） | 默认 SOCKS5 代理地址（如 `127.0.0.1:1080`）；命令行 `--proxy` 优先级更高 |
| `TATOTALK_DOWNLOAD_DIR` | `./downloads` | 省略 `download --out` 或 `save --dir` 时的默认保存目录 |
| `TATOTALK_EXPECT_KEY_ID` | 无 | 可选的 64 位十六进制 `auth_key_id` 校验值（防误用其他账号密钥） |
| `TATOTALK_DEBUG` | `0` | 设为 `1` 时打印详细的 DC 端点探测与握手过程日志 |

---

## 作为 Rust 库集成

`tatotalk-cli` 同时导出 library crate `tatotalk_cli`，可在下游工程中复用全部协议栈与 CLI 能力，并通过 `CliProfile` 定制路径和默认值：

```rust
use std::env;
use tatotalk_cli::cli::run_with_profile;
use tatotalk_cli::config::CliProfile;

fn main() {
    let mut profile = CliProfile::open_source();
    profile.bin_name = "my-tato-tool".to_string();
    profile.data_dir_name = "my-tato-tool".to_string();
    profile.default_download_dir = "./data/downloads".to_string();

    let args: Vec<String> = env::args().collect();
    run_with_profile(&args, profile);
}
```

---

## 协议与逆向文档导航

所有技术文档均位于 [`docs/`](docs/README.md)：

| 文档 | 内容摘要 |
| :--- | :--- |
| [01 · 传输栈架构](docs/01-architecture.md) | MTProto 2.0、Abridged 分帧、`obfuscated2` 64 字节握手与会话生命周期 |
| [02 · CLI 参考手册](docs/02-cli-reference.md) | 全部子命令参数、输出格式、`--json` 字段与高频组合用法 |
| [03 · TL 线格式](docs/03-tl-wire-format.md) | 与上游 Telegram 差异字段的逐字节 TL 布局（`message`、`sendMedia`、`search` 等） |
| [04 · 踩坑记录](docs/04-pitfalls.md) | 握手静默、`msgs_ack` Vector 校验、peer 宽度错位等已验证解法 |
| [05 · 逆向方法论](docs/05-reversing-method.md) | 静态符号定位、Frida 动态 Hook 与自证断言规范 |
| [06 · 本地日志与防撤回](docs/06-msglog-antirevoke.md) | `msglog/*.jsonl` 追加写入、轮转归档与撤回/编辑对照边界 |
| [07 · 媒体下载协议](docs/07-download-protocol.md) | `upload.getFile` 位置映射公式、`messageMediaDocument` 内层构造器与断点续传 |

---

## 安全与免责声明

- **凭据保密**：`authkey.bin` 等价于已登录会话的完整控制权，`msglog/` 与 `events.jsonl` 包含明文聊天记录，**切勿上传至任何仓库或外传**。详情见 [`SECURITY.md`](SECURITY.md)。
- **合规边界**：本项目仅用于协议互操作性研究、个人消息归档备份与合法自动化场景，与 Tato Talk / Potato 官方无任何隶属或合作关系。请遵守当地法律法规及服务条款。
- **开源协议**：基于 [MIT License](LICENSE) 开源。
