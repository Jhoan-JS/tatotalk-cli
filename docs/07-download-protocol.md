# 07 · 媒体下载与上传协议规范

> **状态：✅ 已全链路打通**。支持图片与任意类型大文件分片上传、流式下载与断点续传。

---

## 1. 一句话结论

`upload.getFile#E3A6CFB5 { location, offset:int, limit:int }` 的位置参数必须是以下两个 **老版 TL** 结构之一：

```
photo    →  inputFileLocation#14637196 { volume_id:long, local_id:int, secret:long }
              volume_id = photo.id            ← photo 对象的 id 字段（64 位）
              local_id  = v1 >> 32            ← photoSize.location.v1 的高 32 位（每个 size 不同）
              secret    = v2                  ← photoSize.location.v2（大尺寸 y/z 上等于 access_hash）

document →  inputDocumentFileLocation#430F0724 { id:long, access_hash:long, version:int }
              id / access_hash 取 document 对象自身；version 恒 0
```

其中 `photoSize.location#44071204`（28 字节载荷 `f1,f2,date,v1,v2`）只是尺寸描述中的位置元数据，**不能**直接当作 `upload.getFile` 的 `location` 发送（会导致服务端 25 秒静默挂起，而不是报错）；结构对但字段错时返回 `RPC 404: NOT_FOUND`。

---

## 2. 突破方法（动态 Hook 定位字段映射）

静态反汇编只能看到结构定义，字段取值来源通过动态 Hook 确认：

1. 定位客户端 `InputFileLocation::write`（32 位 Windows 构建 `imagebase = 0x100000`，RVA `0x102910`，序言字节 `51 53 8b d9`）；
2. 用 Frida `Interceptor.attach` 读取 `this.context.ecx` → `[[ecx]+8]` 起 24 字节，拿到真实的 `volume_id / local_id / secret`；
3. 在客户端触发图片与文件下载，与消息原始 TL 字节中的 `photoSize` 字段逐项对照，即可直接锁定上述映射公式。

---

## 3. `document` 404 根因修正（内层 ctor `0x87232BC7`）

排查早期曾出现「图片全通、所有文档均 404」的现象，字节级对照证实根因为解析错位而非服务端不落盘：

```
messageMediaDocument#7C4414D3:
  ctor | flags:int | 87232BC7(内层ctor) | id:long | access_hash:long | date:int | mime:string | size:int | thumbs...
```

`photo` 没有内层构造器，而 `document` 多了一层 4 字节内层 ctor `0x87232BC7`；跳过这 4 字节后 `id` 与 `access_hash` 完全对齐，文档/压缩包下载即全通（实测 219.4 MB 大体积 ZIP 压缩包下载完整通过且 CRC 全校验一致）。

---

## 4. 断点续传与大文件处理

1. **4 字节 offset 寻址边界**：`upload.getFile` 的 `offset` 字段为 `int32`，无符号上限约 4091 MB（若服务端按有符号解析则上限为 2 GB）；超出文件总长时服务端返回 `404 NOT_FOUND`。
2. **流式写 `.part` 与续传**：`download` 流式写入 `<目标>.part`，每 8 MB 向 `stderr` 输出进度，完成后校验 `document.size` 再原子重命名；中断后重跑同一命令会自动续传。
3. **默认落盘与扩展名修正**：省略 `--out` 或传目录时按 `<default_download_dir>/<MMDD>/` 落盘，文档优先取 `documentAttributeFilename`，图片按文件头魔数 `ext_from_magic` 修正 `.jpg`/`.png`/`.webp`/`.gif`。

---

## 5. 上传侧协议要点

- `upload.saveFilePart#B304A621` 仅含 3 个字段：`file_id:long | file_part:int | bytes:bytes`（不可加 `file_total_parts`）。
- 分片大小实测客户端使用 **32 KB**（约 256 KB 图片分 8 片），CLI 已与客户端保持一致。
- 发送文档时 `attributes` 必须包含 `documentAttributeFilename#15590068 { file_name:string }`，否则服务端对象缺少文件名元数据。

---

## 6. 已验证的协议结构速查与常见错误排查

```
photo#9288DD29        ctor(4) | flags(4) | id:long(8) | access_hash:long(8) | date:int(4) | sizes:Vector<PhotoSize>
photoSize#77BFB61B    ctor(4) | type:string | location(32) | h:int(4) | w:int(4) | size:int(4)
photoSize.location#44071204
                      ctor(4) | f1:int(4) | f2:int(4) | date:int(4) | v1:long(8) | v2:long(8)
document#7C4414D3     ctor(4) | flags(4) | 87232BC7(4) | id:long(8) | access_hash:long(8) | date:int(4) | mime:string | size:int(4) | ...
upload.getFile#E3A6CFB5   location | offset:int | limit:int
upload.file#096A18D5      type:Storage.FileType | mtime:int | bytes
```

### 注意事项
- `messageMediaDocument` 中附带的 2 个 `photoSize.location#44071204` 仅用于缩略图预览，下载文件本体必须用 `inputDocumentFileLocation#430F0724`。
- 判别消息是否含媒体不能仅看 `flags.1`（`message` 尾部存在固定占位 `0x4F2B9479`），应结合真实媒体构造器检测。
- 对外测试建议在自建独立测试群组验证，避免影响日常工作会话。
