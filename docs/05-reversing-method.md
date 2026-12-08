# 05 · 逆向方法论

> 记录**如何分析与验证协议**，可用于后续版本迭代或同类 IM 客户端的协议研究。

---

## 1. 目标选择：为什么先看 Linux 版

| 版本 | 大小 | 符号 | 适用性 |
| :--- | :--- | :--- | :--- |
| Windows `Potato.exe` | ~61 MB | **无**（加壳保护） | 运行时内存扫描与 Frida Hook 验证 |
| Linux Desktop ELF | ~84–96 MB | **保留完整符号** | 静态反汇编首选 |
| Android APK | 较小 | 部分 | 提取 `api_id` 与基础配置 |

**关键决策**：优先分析带完整符号的 Linux 版本，可以直接定位 `pt::TLS::init`、`MTP::Instance`、`MTP*::read/write` 与 `Local::readKeyData` 等函数名；Windows 客户端主要用于运行时动态抓包与内存验证。

---

## 2. 常用工具链

| 工具 | 用途 |
| :--- | :--- |
| `objdump -d` | 反汇编 Linux ELF（直接带 C++ mangled 符号） |
| `pefile` / `capstone` | Windows PE 解析与静态反汇编 |
| `frida` | 运行时 Hook，抓取序列化前的结构体真值 |
| `ReadProcessMemory` | 只读进程内存（定位 256B `auth_key` 或对照会话状态） |
| `rizin` / `ghidra` | 交互式交叉引用与类型恢复 |

---

## 3. 定位函数的套路

1. **从字符串找交叉引用**：搜索 `req_pq_multi` 等 MTProto 关键字，定位核心会话类。
2. **从稀疏构造器常量定位**：从已知 schema 中挑稀有构造器（如 `help.getConfig#C4F9186B`），在 `.text` 段搜索小端字节序 `6B 18 F9 C4`，即可落到对应的 `read` / `write` 方法。
3. **从 vtable 找多态方法**：C++ TL 对象方法集中在 vtable 前几个槽位。

---

## 4. 运行时获取关键要素

### 4.1 `auth_key`（只读启发式扫描）

做法：只读 `ReadProcessMemory`，不修改目标进程任何字节或指令。

由于固定全局变量地址随客户端版本升级会变化，`scripts/extract-authkey.py` 采用**只读堆页启发式扫描**：
在 `MEM_PRIVATE` + `PAGE_READWRITE` 内存页中，寻找满足以下自洽条件的 256 字节密钥块：
1. 紧邻该 256 字节前后 8 字节存在 `SHA1(cand)[12:20]`（即 `auth_key_id`）；
2. 256 字节香农熵 ≥ 7.2（过滤零页与低熵填充）。

提取后仅保留该 256 字节至 `$TATOTALK_HOME/authkey.bin`，后续全部走纯 socket 通信，无需重启或注入 GUI。

### 4.2 `server_salt` 与传输层

- **`server_salt` 无需从内存读取**：首包发送 `ping` 后，服务端必然通过 `bad_server_salt#EDAB447B` 或 `new_session_created#9EC20908` 下发有效盐。
- **TLS 符号排查原则**：先用最小 socket 客户端实测端口行为，再决定是否反汇编传输层；不要仅凭静态符号 `pt::TLS` 假定走 TLS。

---

## 5. 逐字节验证法

1. 发送或触发一条**已知内容**的消息，抓取密文解密后的原始字节流；
2. 对照反汇编出的 `read` 函数逐字段推算偏移；
3. 用已知字符串长度（如 42 字节 ASCII 文本 `0x2A`）和已知时间戳反向验证每一个字段；
4. 若某个变长尾部存在未解出的 gating 条件，遵循「**宁可截断也不要错位**」，利用外层容器的构造器边界跳过，避免污染后续记录。

---

## 6. 常见死路对照

| 死路 | 原因 | 正确做法 |
| :--- | :--- | :--- |
| 死磕加壳版 Windows 二进制脱壳 | 成本极高 | 改用带符号的 Linux 版本分析 TL 布局 |
| 试图从内存硬读 `server_salt` | 盐会动态过期 | 握手时接住 `bad_server_salt` 自动更新 |
| 试图实现 `pt::TLS` | 不参与客户端-DC 传输 | 直接使用标准 `obfuscated2` |
| 全盘解析所有媒体子类型 | 变体过多 | 解析核心字段后按外层边界容错跳过 |

---

## 7. 验证判据：怎么证明「协议真的通了」

**「TCP 建连成功」或「收到字节」不代表协议正确**。有效的判据必须具备**自证性**：

```python
# 服务端回包解密后，内层的 auth_key_id 必须等于本地 auth_key 计算出的 key_id
plain = dec.decrypt(cipher)
akid  = struct.unpack_from("<Q", plain[1:9])[0]
assert akid == EXPECTED_KEY_ID  # struct.unpack("<Q", sha1(auth_key)[12:20])[0]
```

此外，在静态分析阶段「凭印象」假设常量（例如假设 `hdr[56:60] = 0xEFEFEFEF`）极易踩坑，**任何常量结论必须回二进制做全量字节/指令搜索验证**。
