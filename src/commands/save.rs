use std::fs;

use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 7y. save —— 把会话里的媒体按消息日期保存到 <base>/<MMDD>/
// ---------------------------------------------------------------------------
/// 默认落盘目录可通过 `TATOTALK_DOWNLOAD_DIR` 覆盖（未设时默认 `./downloads/<MMDD>/`）。
/// 用法：
///   save --peer <名> --id 822                单条
///   save --peer <名> --limit 20              最近 20 条里的所有媒体
///   save --peer <名> --limit 50 --since 2026-11-18

/// 在 media 字节里扫描 `documentAttributeFilename#15590068`，读出随后的 TL string。
/// （document 的 thumb 结构不固定，无法顺序解析到 attributes，所以用扫描。）
pub(super) fn find_document_filename(media: &[u8]) -> Option<String> {
    let pat = [0x68u8, 0x00, 0x59, 0x15]; // 0x15590068 little-endian
    let mut i = 0usize;
    while i + 5 <= media.len() {
        if media[i..i + 4] == pat {
            let lp = media[i + 4] as usize;
            let (hdr, len) = if lp == 0xFE && i + 8 <= media.len() {
                (8usize, media[i + 5] as usize | ((media[i + 6] as usize) << 8) | ((media[i + 7] as usize) << 16))
            } else if lp != 0xFE {
                (5usize, lp)
            } else {
                i += 1;
                continue;
            };
            if len > 0 && i + hdr + len <= media.len() {
                if let Ok(t) = std::str::from_utf8(&media[i + hdr..i + hdr + len]) {
                    let t = t.trim();
                    if !t.is_empty() && !t.chars().any(|c| c.is_control()) {
                        return Some(t.to_string());
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Windows 文件名净化（非法字符替换成 `-`）。
fn sanitize_filename(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// 同名文件已存在时追加 `-2` / `-3`…（批量 save 用，避免互相覆盖）。
/// 2026-11-19 修：以前 dir 为空时拼出 `/name-2.ext`（根目录），裸文件名会跑丢。
pub(super) fn unique_path(path: &str) -> String {
    if !std::path::Path::new(path).exists() {
        return path.to_string();
    }
    let p = std::path::Path::new(path);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dir = p.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
    for n in 2..1000 {
        let cand = if dir.is_empty() {
            // 裸文件名（无目录前缀）
            if ext.is_empty() {
                format!("{}-{}", stem, n)
            } else {
                format!("{}-{}.{}", stem, n, ext)
            }
        } else if ext.is_empty() {
            format!("{}/{}-{}", dir, stem, n)
        } else {
            format!("{}/{}-{}.{}", dir, stem, n, ext)
        };
        if !std::path::Path::new(&cand).exists() {
            return cand;
        }
    }
    path.to_string()
}

/// 按字节魔数判断图片/文件扩展名（photo 用；photoSize.type 不含格式信息）。
pub(super) fn ext_from_magic(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if b.starts_with(b"GIF8") {
        Some("gif")
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else if b.starts_with(b"BM") {
        Some("bmp")
    } else if b.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        Some("ico")
    } else if b.starts_with(&[0x49, 0x49, 0x2A, 0x00]) || b.starts_with(&[0x4D, 0x4D, 0x00, 0x2A]) {
        Some("tif")
    } else {
        None
    }
}

/// 把 `--out` 解析成最终落点：
///   · 空 / 以分隔符结尾 / 已存在的目录 → `<default_download_dir>/<MMDD>/<原名或 peer_id.ext>`
///   · 显式文件路径 → 原样（无扩展名自动补）
/// `MMDD` 按保存当天生成。
pub(super) fn resolve_out_path(out_path: &str, spec: &str, msg_id: i32, loc: &MediaLoc) -> String {
    let trimmed = out_path.trim();
    let dir_like = trimmed.is_empty()
        || trimmed.ends_with('/')
        || trimmed.ends_with('\\')
        || std::path::Path::new(trimmed).is_dir();
    if dir_like {
        let base = if trimmed.is_empty() {
            crate::config::default_download_dir()
        } else {
            trimmed.trim_end_matches(['/', '\\']).to_string()
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        let dir = std::path::PathBuf::from(&base).join(mdy_folder(now));
        let name = loc
            .filename
            .as_ref()
            .map(|n| sanitize_filename(n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("{}_{}.{}", sanitize_filename(spec), msg_id, loc.ext));
        dir.join(name).to_string_lossy().to_string()
    } else if !trimmed.contains('.') {
        format!("{}.{}", trimmed, loc.ext)
    } else {
        trimmed.to_string()
    }
}


/// 把 unix 时间戳按本地时区格式化成 MMDD（用于落盘目录）。
fn mdy_folder(date_unix: u32) -> String {
    let secs = date_unix as i64 + TZ_OFFSET_SECS.load(std::sync::atomic::Ordering::Relaxed) as i64;
    let s = secs.max(0) as u64;
    let mut d = s / 86400;
    let mut year = 1970u64;
    loop {
        let leap = if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) { 1 } else { 0 };
        let diy = 365 + leap;
        if d >= diy { d -= diy; year += 1; } else { break; }
    }
    let leap = if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) { 1 } else { 0 };
    let month_days = [31, 28 + leap, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1;
    for mdays in month_days.iter() {
        if d >= *mdays { d -= *mdays; month += 1; } else { break; }
    }
    format!("{:02}{:02}", month, d + 1)
}

pub fn cmd_save(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    ids: &[i32],
    base_dir: &str,
    limit: i32,
    since_unix: Option<i64>,
    by_msg_date: bool,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    // --id 模式要往前翻够远才能命中老消息，窗口至少 100
    let fetch_n = if ids.is_empty() { limit.max(1) } else { limit.max(100) };
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, &spec, access_hash)?;
    w.int(0); w.int(0); w.int(0); w.int(fetch_n);
    w.int(0); w.int(0); w.int(0);
    let raw = conn.invoke(&w.build())?;
    let msgs = types::parse_messages_container(&raw).map_err(|e| e.to_string())?;

    // 2026-11-19 改：todo 改为持有所有权（clone），--id 不在最近窗口里时
    // 按 id 精确定位（offset_id = id+1、limit = 1），不再「最近 N 条没有就跳过」。
    let mut todo: Vec<types::MessageItem> = Vec::new();
    if ids.is_empty() {
        for m in &msgs {
            if m.media.is_empty() {
                continue;
            }
            if let Some(su) = since_unix {
                if (m.date_unix as i64) < su {
                    continue;
                }
            }
            todo.push(m.clone());
        }
    } else {
        for id in ids {
            if let Some(m) = msgs.iter().find(|m| m.real_id == *id as u32) {
                todo.push(m.clone());
                continue;
            }
            match fetch_history_at(conn, &spec, access_hash, *id)
                .and_then(|r| types::parse_messages_container(&r))
            {
                Ok(pm) => match pm.into_iter().find(|m| m.real_id == *id as u32) {
                    Some(m) => todo.push(m),
                    None => eprintln!("跳过 #{}：会话里不存在这条消息", id),
                },
                Err(e) => eprintln!("跳过 #{}：定位失败（{}）", id, e),
            }
        }
    }
    if todo.is_empty() {
        return Err("没有可保存的媒体消息".to_string());
    }

    let mut saved = 0usize;
    let mut failed = 0usize;
    let mut results: Vec<(u32, String, usize)> = Vec::new();

    for m in todo.iter() {
        let media_bytes = match types::find_message_media(&raw, m.real_id) {
            Ok(Some(b)) => b,
            _ => {
                eprintln!("跳过 #{}：取不到 media 字节", m.real_id);
                failed += 1;
                continue;
            }
        };
        let loc = match extract_media_location(&media_bytes) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("跳过 #{}：{}", m.real_id, e);
                failed += 1;
                continue;
            }
        };
        let day_src = if by_msg_date {
            m.date_unix
        } else {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as u32)
                .unwrap_or(m.date_unix)
        };
        let dir = format!("{}/{}", base_dir.trim_end_matches(['/', '\\']), mdy_folder(day_src));
        fs::create_dir_all(&dir).map_err(|e| format!("创建目录 {} 失败: {}", dir, e))?;
        let fname = loc
            .filename
            .as_ref()
            .map(|n| sanitize_filename(n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                format!("{}_{}.{}", loc.desc.split('(').next().unwrap_or("file"), m.real_id, loc.ext)
            });
        let path = unique_path(&format!("{}/{}", dir, fname));
        let (written, path) = match download_to_file(conn, &loc, &path, &format!("#{}", m.real_id)) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("失败 #{}：{}", m.real_id, e);
                failed += 1;
                continue;
            }
        };
        println!("✓ #{} {} → {} ({} 字节)", m.real_id, loc.desc, path, written);
        results.push((m.real_id, path, written as usize));
        saved += 1;
    }

    if as_json {
        println!("{{\"saved\":{},\"failed\":{},\"files\":[", saved, failed);
        for (i, (rid, path, sz)) in results.iter().enumerate() {
            let comma = if i + 1 < results.len() { "," } else { "" };
            println!("  {{\"real_id\":{},\"path\":\"{}\",\"bytes\":{}}}{}", rid, json_escape(path), sz, comma);
        }
        println!("]}}");
    } else {
        println!("\n完成：保存 {} 个，失败 {} 个（目录 {}/<MMDD>/）", saved, failed, base_dir);
    }
    if saved == 0 {
        return Err("一个都没保存下来".to_string());
    }
    Ok(())
}


