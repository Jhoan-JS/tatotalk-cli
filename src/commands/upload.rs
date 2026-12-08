use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::crypto;
use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 7. send_media (图片/文件发送)
// ---------------------------------------------------------------------------
/// 发送本地图片/文件。
///
/// `photo_only = true`（`send-photo` 子命令）：
///   强制走 `inputMediaUploadedPhoto#2F37E231` —— 图片专用路径，
///   报文形状 `flags:int | file:InputFile | caption:string`。
///
/// `photo_only = false`（`send-media` 子命令）：
///   按扩展名自动判定。图片走 photo 路径；其它走
///   `inputMediaUploadedDocument#E39621FD`（带 mime_type + attributes）。
/// media 是否属于期望类别。占位可能是裸 `[文件]`，也可能带元信息 `[文件] name 22 B`
/// —— 只做相等比较会把带文件名的媒体判成「不匹配」（2026-11-19 实测踩到）。
pub(super) fn media_matches(media: &str, want: &str) -> bool {
    media == want
        || media.starts_with(&format!("{} ", want))
        || media.starts_with("[图片]")
        || media.starts_with("[文件]")
        || media.starts_with("[视频]")
        || media.starts_with("[音频]")
}

/// 回读最近 30 条，找 id > before 且 media 匹配的新消息（带退避重试）。
/// 发送类命令统一用它拿 real_id：即使 updates 里已带新消息，回执里也要给出 real_id，
/// 否则用户没法紧接着 edit/delete（send-media 曾长期输出 "real_id":null）。
fn find_new_media_id(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    before_id: u32,
    want_media: &str,
    attempts: u32,
) -> Option<u32> {
    for attempt in 0..attempts {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(350 * attempt as u64));
        }
        let mut wv = TLWriter::new();
        wv.ctor(schema::find_ctor("messages.getHistory").unwrap());
        if write_input_peer(&mut wv, spec, access_hash).is_err() {
            continue;
        }
        wv.int(0);
        wv.int(0);
        wv.int(0);
        wv.int(30);
        wv.int(0);
        wv.int(0);
        wv.int(0);
        if let Ok(payload) = wv.try_build() {
            if let Ok(hist) = conn.invoke(&payload) {
                if let Ok(msgs) = types::parse_messages_container(&hist) {
                    if let Some(m) = msgs.iter().find(|m| {
                        m.real_id > before_id && media_matches(m.media.as_str(), want_media)
                    }) {
                        return Some(m.real_id);
                    }
                }
            }
        }
    }
    None
}

pub fn cmd_send_media(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    file_path: &str,
    caption: &str,
    photo_only: bool,
    as_json: bool,
) -> Result<(), String> {
    let caption = trim_msg_trailing(caption);
    let file_bytes = fs::read(file_path).map_err(|e| format!("读取文件 '{}' 失败: {}", file_path, e))?;
    // 2026-11-18：空文件上传服务端回 400 INTERNAL（报错不可读）→ 本地就拦掉。
    if file_bytes.is_empty() {
        return Err(format!("文件 '{}' 是空文件（0 字节），服务端不接受空上传。", file_path));
    }
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let file_id = (now as i64) & 0x7FFFFFFFFFFFFFFF;
    let md5 = crypto::md5(&file_bytes);
    let md5_str = md5.iter().map(|b| format!("{:02x}", b)).collect::<String>();
    let filename = std::path::Path::new(file_path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());

    let ext = std::path::Path::new(file_path)
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp");
    let use_photo = photo_only || is_image;

    // 1. 分片上传
    //
    // 以前整个文件塞进一个 saveFilePart（parts=1）。两个问题：
    //   a) TL bytes 长度字段只有 24 位，> 16MB 会静默写坏包；
    //   b) Telegram 惯例单分片 ≤ 512KB，大文件服务端不接受。
    // 现在按 PART_SIZE 分片，用 saveFilePart（小文件）或 saveBigFilePart（大文件）。
    // 2026-11-18 hook 客户端实测：真实上传一个 ~256KB 图片分了 8 片 → 分片 = 32KB
    // （Telegram 老版惯例），不是 512KB。512KB 片服务端 boolTrue 假收但不落盘。
    const PART_SIZE: usize = 32 * 1024;
    let total_parts = (file_bytes.len() + PART_SIZE - 1) / PART_SIZE;
    let total_parts = total_parts.max(1);

    if file_bytes.len() > 2000 * 1024 * 1024 {
        return Err("文件超过 2GB，Potato 单文件上限不支持".to_string());
    }

    // > 10MB 用 saveBigFilePart（TG 惯例），否则用 saveFilePart
    let use_big = file_bytes.len() > 10 * 1024 * 1024;

    for part in 0..total_parts {
        let start = part * PART_SIZE;
        let end = ((part + 1) * PART_SIZE).min(file_bytes.len());
        let chunk = &file_bytes[start..end];

        let mut w_up = TLWriter::new();
        w_up.ctor(
            schema::find_ctor(if use_big {
                "upload.saveBigFilePart"
            } else {
                "upload.saveFilePart"
            })
            .unwrap(),
        );
        w_up.long(file_id);
        w_up.int(part as i32);
        // 2026-11-18 反汇编客户端 0xbcde49：saveFilePart#B304A621 序列化为
        //   ctor | file_id:long | file_part:int | bytes   （3 字段，无 total_parts）
        // （加 total_parts 会回 400 INTERNAL，实测。）
        w_up.bytes(chunk);
        let payload = w_up.try_build()?;
        let up_raw = conn.invoke(&payload)?;

        // ⚠️ 关键：以前这里只读 ctor 拿去打印，从不校验。
        // 上传失败（boolFalse）会继续发 sendMedia，用一个不存在的 file_id 发出去，
        // 而 CLI 还报「已发送」。现在每片都必须确认是 boolTrue。
        let up_ctor = if up_raw.len() >= 4 {
            u32::from_le_bytes([up_raw[0], up_raw[1], up_raw[2], up_raw[3]])
        } else { 0 };
        if up_ctor != types::C_BOOL_TRUE {
            return Err(format!(
                "上传第 {}/{} 片失败：服务端返回 0x{:08X}（期望 boolTrue 0x{:08X}）",
                part + 1,
                total_parts,
                up_ctor,
                types::C_BOOL_TRUE
            ));
        }
    }
    let up_ctor = types::C_BOOL_TRUE; // 全部完成

    // 2. messages.sendMedia
    //    （sendMultiMedia#2095512F 虽是客户端所用，但服务端对 CLI 的包装回
    //    400 "rpc more photo send already send"，任何会话都拒 —— 回退 sendMedia。）
    let random_id = ((now.wrapping_add(1)) as i64) & 0x7FFFFFFFFFFFFFFF;
    let mut w_m = TLWriter::new();
    w_m.ctor(schema::find_ctor("messages.sendMedia").unwrap());
    w_m.int(0);             // flags = 0（无 reply_to，无 reply_markup）
    write_input_peer(&mut w_m, &spec, access_hash)?;

    if use_photo {
        // inputMediaUploadedPhoto#2F37E231
        w_m.ctor(0x2F37E231);
        w_m.int(0);         // flags = 0（无 stickers、无 ttl）
        // inputFile#F52FF27F
        w_m.ctor(0xF52FF27F);
        w_m.long(file_id);
        w_m.int(total_parts as i32);   // parts = 实际分片数（以前写死 1）
        w_m.string(&filename);
        w_m.string(&md5_str);
        w_m.string(caption);
    } else {
        // inputMediaUploadedDocument#E39621FD
        w_m.ctor(0xE39621FD);
        w_m.int(0);         // flags
        // file
        w_m.ctor(0xF52FF27F);
        w_m.long(file_id);
        w_m.int(total_parts as i32);   // parts = 实际分片数（以前写死 1）
        w_m.string(&filename);
        w_m.string(&md5_str);
        // mime_type
        let mime = match ext.as_str() {
            "pdf" => "application/pdf",
            "zip" => "application/zip",
            "txt" | "md" | "log" => "text/plain",
            "json" => "application/json",
            "mp4" => "video/mp4",
            "mp3" => "audio/mpeg",
            "doc" => "application/msword",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xls" => "application/vnd.ms-excel",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "rar" => "application/x-rar-compressed",
            "7z" => "application/x-7z-compressed",
            "gz" | "tgz" => "application/gzip",
            "tar" => "application/x-tar",
            "csv" => "text/csv",
            "html" | "htm" => "text/html",
            _ => "application/octet-stream",
        };
        w_m.string(mime);
        // attributes: Vector<DocumentAttribute>
        // 2026-11-18 服务端对象对比实锤：客户端发的文档带 1 个
        // documentAttributeFilename（真实文件名），CLI 以前发空向量 ——
        // 服务端不落盘（下载 404，官方客户端也下不了）。必须带文件名。
        w_m.ctor(types::C_VECTOR).int(1);
        w_m.ctor(0x15590068);       // documentAttributeFilename
        w_m.string(&filename);
        // caption
        w_m.string(caption);
    }

    w_m.long(random_id);
    // 关键：flags & 4 == 0 时末尾绝不写 reply_markup 零指针（会整包错位导致静默超时）
    // caption 由 inputMedia 里的 string(caption) 携带，sendMedia 外层不再重复

    // 2026-11-18：先记基线 id（发送前）。旧判据「最近 30 条里有 [图片]/[文件]」
    // 在任何有媒体的群里都会命中旧消息 → 必然假成功。
    let before_id = fetch_latest_real_id(conn, &spec, access_hash).unwrap_or(0);

    let raw = conn.invoke(&w_m.build())?;
    // 临时诊断：打印 sendMedia 响应原始字节（updates 里的 document 才是真 id/ah）
    if std::env::var("POTATO_DUMP_UPDATES").is_ok() {
        eprintln!("--- sendMedia raw ({} bytes) ---", raw.len());
        for cs in (0..raw.len().min(1200)).step_by(16) {
            let end = (cs + 16).min(raw.len());
            let hx: String = raw[cs..end].iter().map(|b| format!("{:02x} ", b)).collect();
            eprintln!("  {:04x}  {}", cs, hx);
        }
    }
    let mut verdict = types::judge_response(&raw, "发送媒体")?;

    // 同 send：updates 里没有新消息 update 不代表失败。
    // 实测群聊发图时 updates 可能不含 updateNewChannelMessage，
    // 但消息确实落库（回读可见 [图片]）。所以这里回读确认。
    let want_media = if use_photo { "[图片]" } else { "[文件]" };
    if verdict.contains("需回读确认") {
        let new_real_id = find_new_media_id(conn, &spec, access_hash, before_id, want_media, 6);
        if new_real_id.is_some() {
            verdict = "updates(已回读确认落库)".to_string();
        } else {
            return Err(format!(
                "发送媒体未确认：updates 无新消息 update；回读 6 次仍未发现 id>{} 的新媒体消息（期望 {}）",
                before_id, want_media
            ));
        }
        let real_id_json = new_real_id.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string());
        let kind = if use_photo { "photo" } else { "document" };
        if as_json {
            println!(
                "{{\"status\":\"sent\",\"kind\":\"{}\",\"target\":\"{}\",\"real_id\":{},\"file\":\"{}\",\"bytes\":{},\"md5\":\"{}\",\"upload_ctor\":\"0x{:08X}\",\"response\":\"{}\"}}",
                kind, spec, real_id_json, filename, file_bytes.len(), md5_str, up_ctor, verdict
            );
        } else {
            let rid = new_real_id.map(|v| format!("，real_id {}", v)).unwrap_or_default();
            println!("上传完成: {} ({} 字节) md5={}  upload_ctor=0x{:08X}", filename, file_bytes.len(), md5_str, up_ctor);
            println!("已作为 {} 发送至 {}（{}{}）", kind, spec, verdict, rid);
        }
        return Ok(());
    }

    let kind = if use_photo { "photo" } else { "document" };
    // updates 已含新消息也要补回读：把 real_id 带给调用方，方便立刻 edit/delete
    let new_real_id = find_new_media_id(conn, &spec, access_hash, before_id, want_media, 3);
    if as_json {
        println!(
            "{{\"status\":\"sent\",\"kind\":\"{}\",\"target\":\"{}\",\"real_id\":{},\"file\":\"{}\",\"bytes\":{},\"md5\":\"{}\",\"upload_ctor\":\"0x{:08X}\",\"response\":\"{}\"}}",
            kind, spec, new_real_id.map(|v| v.to_string()).unwrap_or_else(|| "null".into()), filename, file_bytes.len(), md5_str, up_ctor, verdict
        );
    } else {
        println!("上传完成: {} ({} 字节) md5={}  upload_ctor=0x{:08X}", filename, file_bytes.len(), md5_str, up_ctor);
        println!("已作为 {} 发送至 {}（{}）", kind, spec, verdict);
    }
    Ok(())
}

