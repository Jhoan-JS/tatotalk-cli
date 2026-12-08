# 技术文档导览 (Technical Documentation)

[返回简体中文 README](../README.md) | [English README](../README_EN.md)

本目录收录 **Tato Talk**（原 Potato Chat，[https://tatotalk.cc/](https://tatotalk.cc/)）MTProto 2.0 协议逆向工程与 `tatotalk-cli` 的完整技术资料。

| 文档 | 内容摘要 | 适用场景 |
| :--- | :--- | :--- |
| [01 · 传输栈架构](01-architecture.md) | MTProto 2.0 加密信封、Abridged 分帧、`obfuscated2` 64 字节头与会话生命周期 | 理解底层握手与加密原理 |
| [02 · CLI 参考手册](02-cli-reference.md) | 全部子命令参数、输出格式、`--json` 字段与日常组合用法 | 使用 CLI 或对接脚本/Agent |
| [03 · TL 线格式](03-tl-wire-format.md) | `message`、`editMessage`、`deleteMessages`、`sendMedia`、`search` 等逐字节偏移布局 | 扩展或修改 TL 编解码 |
| [04 · 踩坑记录](04-pitfalls.md) | 握手静默、`msgs_ack` Vector 校验、peer 宽度错位、`sendMedia` 对齐等已验证解法 | 排查连接或协议异常 |
| [05 · 逆向方法论](05-reversing-method.md) | 符号查找、静态交叉引用、Frida 动态 Hook 与自证断言规范 | 进一步逆向新接口 |
| [06 · 本地日志与防撤回](06-msglog-antirevoke.md) | `msglog/*.jsonl` 追加写入、轮转归档、守护巡检与防撤回能力边界 | 定制采集与防撤回审计 |
| [07 · 媒体下载协议](07-download-protocol.md) | `upload.getFile` 位置映射公式、`messageMediaDocument` 内层构造器与断点续传 | 排查图片与大文件上传下载 |
