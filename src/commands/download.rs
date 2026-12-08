use std::fs;
use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::crypto;
use crate::schema;
use crate::tl::{TLReader, TLWriter};
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 7b. download — 从历史消息里取出媒体并保存到本地
// ---------------------------------------------------------------------------
/// 从消息的 media 字节里抽出可下载定位符。
/// 返回 (location_bytes, 建议扩展名, 描述)
pub(super) struct MediaLoc {
    /// 直接塞进 upload.getFile 的 location 字段（整段 messageMedia 或其内层对象）
    pub(super) location: Vec<u8>,
    pub(super) ext: &'static str,
    pub(super) desc: String,
    /// document 声明的字节数（photo 为 0 = 未知），用于进度显示与完整性校验
    pub(super) size: i64,
    /// document 的原始文件名（documentAttributeFilename#15590068），photo 为 None
    pub(super) filename: Option<String>,
}

pub(super) fn extract_media_location(media: &[u8]) -> Result<MediaLoc, String> {
    if media.len() < 8 {
        return Err("媒体数据过短".to_string());
    }
    let ctor = u32::from_le_bytes([media[0], media[1], media[2], media[3]]);

    match ctor {
        // messageMediaPhoto#B5223B0F { flags:int, [flags.0: photo#9288DD29] }
        types::C_MEDIA_PHOTO => {
            let mut r = TLReader::new(&media[4..]);
            let mflags = r.int().map_err(|e| e.to_string())?;
            if (mflags & 1) == 0 {
                return Err("这条图片消息没有实际图片（可能已被清理）".to_string());
            }
            // photo#9288DD29：ctor | flags | id:long | access_hash:long | date:int | sizes:Vector
            let photo = &media[8..];
            let mut pr = TLReader::new(photo);
            pr.ctor().ok();
            pr.int().ok();
            let photo_id = pr.ulong().unwrap_or(0);
            let _photo_ah = pr.ulong().unwrap_or(0);
            pr.uint().ok();
            if pr.ctor().ok() != Some(types::C_VECTOR) {
                return Err("photo.sizes 向量缺失".to_string());
            }
            let n_sizes = pr.int().map_err(|e| e.to_string())?;
            // (volume_id, local_id, secret, px, size_bytes, type)
            let mut best: Option<(i64, i32, i64, u32, u32, String)> = None;
            for _ in 0..n_sizes {
                let sctor = match pr.ctor() { Ok(c) => c, Err(_) => break };
                if sctor == types::C_PHOTO_SIZE_EMPTY {
                    pr.string().ok();
                    continue;
                }
                if sctor == types::C_PHOTO_CACHED_SIZE {
                    pr.string().ok();
                    let lctor = match pr.ctor() { Ok(c) => c, Err(_) => break };
                    if lctor == types::C_FILE_LOCATION {
                        pr.int().ok(); pr.ulong().ok(); pr.int().ok(); pr.ulong().ok();
                    } else if lctor == types::C_PHOTO_SIZE_LOCATION {
                        pr.int().ok(); pr.int().ok(); pr.uint().ok(); pr.ulong().ok(); pr.ulong().ok();
                    } else {
                        break;
                    }
                    pr.uint().ok(); pr.uint().ok(); pr.bytes().ok();
                    continue;
                }
                if sctor != types::C_PHOTO_SIZE {
                    break;
                }
                let size_type = pr.string().unwrap_or_default();
                let lctor = match pr.ctor() { Ok(c) => c, Err(_) => break };
                let (vol_id, local_id, secret) = if lctor == types::C_FILE_LOCATION {
                    // 标准 fileLocation#53D69076：{ dc_id:int, volume_id:long, local_id:int, secret:long }
                    let _dc_id = pr.int().unwrap_or(0);
                    let vol = pr.ulong().unwrap_or(0) as i64;
                    let loc = pr.int().unwrap_or(0);
                    let sec = pr.ulong().unwrap_or(0) as i64;
                    (vol, loc, sec)
                } else if lctor == types::C_PHOTO_SIZE_LOCATION {
                    // 旧版 Potato 自定义 0x44071204：ctor | f1:int | f2:int | date:int | v1:long | v2:long
                    let _f1 = pr.int().ok();
                    let _f2 = pr.int().ok();
                    pr.uint().ok();
                    let v1 = pr.ulong().unwrap_or(0);
                    let v2 = pr.ulong().unwrap_or(0) as i64;
                    (photo_id as i64, (v1 >> 32) as i32, v2)
                } else {
                    break;
                };
                let w = pr.uint().unwrap_or(0);
                let h = pr.uint().unwrap_or(0);
                let size_bytes = pr.uint().unwrap_or(0);
                let px = w.saturating_mul(h);
                let better = match &best {
                    Some((_, _, _, bpx, _, _)) => px >= *bpx,
                    None => true,
                };
                if better {
                    best = Some((vol_id, local_id, secret, px, size_bytes, size_type));
                }
            }
            let (vol_id, local_id, secret, _px, size_bytes, _size_type) =
                best.ok_or_else(|| "photo.size 里没有可下载的 location".to_string())?;
            let mut w = TLWriter::new();
            w.ctor(0x14637196); // inputFileLocation#14637196
            w.long(vol_id);
            w.int(local_id);
            w.long(secret);
            // 2026-11-18：扩展名以前硬编码 "jpg" → PNG/WebP/GIF 全被存成 .jpg。
            // photoSize.type（x/y/z/w/m）不带格式信息，真正的格式要看**实际字节魔数**，
            // 所以这里先占位 jpg，download_to_file 拿到首块字节后再纠正扩展名。
            Ok(MediaLoc {
                location: w.build(),
                ext: "jpg",
                desc: "photo".to_string(),
                size: size_bytes as i64,
                filename: None,
            })
        }
        // messageMediaDocument#7C4414D3 { flags:int, [flags.0: document] }
        types::C_MEDIA_DOCUMENT => {
            let mut r = TLReader::new(&media[4..]);
            let mflags = r.int().map_err(|e| e.to_string())?;
            if (mflags & 1) == 0 {
                return Err("这条文件消息没有实际文件".to_string());
            }
            // document 布局（2026-11-18 修正：media 里还有**内层 ctor** 0x87232BC7）：
            //   [7C4414D3][flags][87232BC7][id:long][ah:long][date:int][mime][size][thumb]...
            // 以前把内层 ctor 当 id 高 32 位读 → id/ah 整体错位 4 字节 → download 404。
            let inner = &media[8..];
            let mut dr = TLReader::new(inner);
            dr.ctor().ok();                       // 内层 document ctor = 0x87232BC7（以前漏读）
            let doc_id = dr.ulong().unwrap_or(0) as i64;
            let doc_ah = dr.ulong().unwrap_or(0) as i64;
            dr.uint().ok();
            let mime = dr.string().unwrap_or_default();
            // mime 之后紧跟 size:int（document 声明的大小；download 用它显示进度与校验）
            let doc_size = dr.int().unwrap_or(0) as i64;
            // 文件名在 attributes 向量里（documentAttributeFilename#15590068）；
            // thumb 结构不固定，这里直接字节扫描该 ctor 再读 TL string。
            let filename = find_document_filename(&media);
            // 2026-11-18 Frida 实测：inputDocumentFileLocation#430F0724
            //   { id:long, access_hash:long, version:int } —— version 恒 0
            let mut w = TLWriter::new();
            w.ctor(0x430F0724);
            w.long(doc_id);
            w.long(doc_ah);
            w.int(0);
            let ext = match mime.as_str() {
                "application/zip" => "zip",
                "application/pdf" => "pdf",
                "text/plain" => "txt",
                "image/jpeg" => "jpg",
                "image/png" => "png",
                "image/gif" => "gif",
                "image/webp" => "webp",
                "video/mp4" => "mp4",
                "audio/mpeg" => "mp3",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
                "application/msword" => "doc",
                "application/vnd.ms-excel" => "xls",
                "application/x-rar-compressed" => "rar",
                "application/x-7z-compressed" => "7z",
                "application/json" => "json",
                _ => "bin",
            };
            Ok(MediaLoc {
                location: w.build(),
                ext,
                desc: format!("document({})", mime),
                size: doc_size,
                filename,
            })
        }
        types::C_MEDIA_EMPTY => Err("这条消息没有媒体".to_string()),
        types::C_MEDIA_WEBPAGE => Err("这是链接预览，没有可下载的文件".to_string()),
        types::C_MEDIA_GEO | types::C_MEDIA_GEO_LIVE => Err("这是位置消息，没有文件".to_string()),
        types::C_MEDIA_CONTACT => Err("这是联系人消息，没有文件".to_string()),
        types::C_MEDIA_VENUE => Err("这是地点消息，没有文件".to_string()),
        types::C_MEDIA_DICE => Err("这是动画表情，没有文件".to_string()),
        types::C_MEDIA_GAME => Err("这是小游戏，没有文件".to_string()),
        types::C_MEDIA_INVOICE => Err("这是账单，没有文件".to_string()),
        other => Err(format!("暂不支持下载该媒体类型 0x{:08X}", other)),
    }
}

pub fn cmd_download(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    msg_id: i32,
    out_path: &str,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    // ① 定位这条消息，取出它的 media 原始字节
    // 2026-11-18 修：以前固定拉「最近 100 条」再找 → 老消息（>100 条之前）一律报
    // 「没找到消息 #N」，而消息明明存在（get 命令能取到）。
    // getHistory 的语义是 offset_id=N 时只返回 id<N 的消息，所以 offset_id=msg_id+1、
    // limit=1 就能精确命中这一条（fetch_single_message 就是这么做的）。
    let raw = fetch_history_at(conn, &spec, access_hash, msg_id)?;
    let media_bytes = types::find_message_media(&raw, msg_id as u32)?
        .ok_or_else(|| format!(
            "在会话 {} 里定位不到消息 #{}（可能已删除，或不是媒体消息）",
            spec, msg_id
        ))?;

    let loc = extract_media_location(&media_bytes)?;

    // ② 落点：--out 空或目录 → <default_download_dir>/<MMDD>/<原名>
    let final_path = resolve_out_path(out_path, &spec, msg_id, &loc);
    if !as_json {
        if loc.size > 0 {
            eprintln!(
                "开始下载 {} (#{}，{:.1} MB) → {}",
                loc.desc,
                msg_id,
                loc.size as f64 / 1048576.0,
                final_path
            );
        } else {
            eprintln!("开始下载 {} (#{}) → {}", loc.desc, msg_id, final_path);
        }
    }

    // ③ 大小预判：4GB 是 4 字节 offset 的理论上限，超了直接说清楚，不白跑流量
    if loc.size > 4_290_000_000 {
        return Err(format!(
            "文件 {:.0} MB 超过协议可寻址上限 4091MB（upload.getFile 的 offset 只有 4 字节）",
            loc.size as f64 / 1048576.0
        ));
    }

    // ④ 流式下载（返回最终落点：photo 可能按魔数改了扩展名）
    let (written, final_path) = download_to_file(conn, &loc, &final_path, &format!("#{}", msg_id))?;

    if as_json {
        println!(
            "{{\"status\":\"downloaded\",\"kind\":\"{}\",\"target\":\"{}\",\"msg_id\":{},\"file\":\"{}\",\"bytes\":{}}}",
            loc.desc, spec, msg_id, json_escape(&final_path), written
        );
    } else {
        println!("已下载 {} (#{}) → {} ({} 字节)", loc.desc, msg_id, final_path, written);
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 7d. takeout 下载 —— Potato 走的是 invokeWithTakeout 包装
// ---------------------------------------------------------------------------
/// Potato 的客户端把 upload.getFile 包在 `invokeWithTakeout#ACA9FD2E` 里发
/// （二进制里 `MTPinvokeWithTakeout` 出现 102 次，`upload_getFile` 的
///  C++ 修饰名就是 `MTPinvokeWithTakeout<MTPupload_getFile>`）。
///
/// 流程必须是：
///   ① account.initTakeoutSession#F05B4804 { flags: bit3=files, file_max_size }
///      → 返回 account.takeout#4DBA4501 { id:long }
///   ② invokeWithTakeout#ACA9FD2E { takeout_id:long, query:upload.getFile }
///   ③ account.finishTakeoutSession#1D2652EE { flags, takeout_id }
fn init_takeout(conn: &mut PotatoConnection) -> Result<i64, String> {
    // Potato 的 scheme 里 account.initTakeoutSession 的字段（按二进制名字表）：
    //   flags | [bit0] message_users | [bit1] message_chats | [bit2] message_megagroups
    //         | [bit3] message_channels | [bit4] files | [bit5] file_max_size
    // 注意：上游 Telegram 里 files 是 bit3，但 Potato 多了 message_channels 这一项，
    // 位序可能整体后移。这里按「只开 files、不给 file_max_size」的最保守形式试。
    let attempts: Vec<(i32, Option<i64>, &str)> = vec![
        (1 << 4, None, "files=bit4"),                       // Potato 位序（含 megagroups+channels）
        (1 << 3, None, "files=bit3（上游位序）"),
        (1 << 4, Some(20 * 1024 * 1024), "files=bit4 + max_size"),
        (1 << 3, Some(20 * 1024 * 1024), "files=bit3 + max_size"),
    ];

    let mut last_err = String::new();
    for (flags, max_size, label) in attempts {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("account.initTakeoutSession").unwrap());
        w.int(flags);
        if let Some(ms) = max_size {
            w.long(ms);
        }
        match conn.invoke(&w.build()) {
            Ok(raw) => {
                let ctor = if raw.len() >= 4 {
                    u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
                } else { 0 };
                if ctor == 0x4DBA4501 && raw.len() >= 12 {
                    let id = i64::from_le_bytes([
                        raw[4], raw[5], raw[6], raw[7], raw[8], raw[9], raw[10], raw[11],
                    ]);
                    return Ok(id);
                }
                last_err = format!("{}: 响应 0x{:08X}", label, ctor);
            }
            Err(e) => last_err = format!("{}: {}", label, e.lines().next().unwrap_or("失败")),
        }
    }
    Err(format!("initTakeoutSession 全部尝试失败，最后一次：{}", last_err))
}

fn finish_takeout(conn: &mut PotatoConnection, takeout_id: i64) -> Result<(), String> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("account.finishTakeoutSession").unwrap());
    w.int(0);          // flags
    w.long(takeout_id);
    let raw = conn.invoke(&w.build())?;
    let ctor = if raw.len() >= 4 {
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
    } else { 0 };
    if ctor == types::C_BOOL_TRUE { Ok(()) }
    else { Err(format!("finishTakeoutSession 返回 0x{:08X}", ctor)) }
}

/// 用 takeout 包装发 upload.getFile
fn takeout_get_file(
    conn: &mut PotatoConnection,
    takeout_id: i64,
    location: &[u8],
    offset: i32,
    limit: i32,
) -> Result<Vec<u8>, String> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("invokeWithTakeout").unwrap());
    w.long(takeout_id);
    // query 是 !X（方法本身），直接内联 upload.getFile
    w.ctor(schema::find_ctor("upload.getFile").unwrap());
    w.buf.extend_from_slice(location);
    w.int(offset);
    w.int(limit);
    conn.invoke(&w.build())
}

pub fn cmd_download_takeout(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    msg_id: i32,
    out_path: &str,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    // 2026-11-19 修：以前固定拉「最近 100 条」再找 → 老消息一律报
    // 「最近的 100 条里没找到」。现在与 download 一样按 id 精确取
    //（getHistory 的 offset_id=N 只返回 id<N 的消息，offset_id=id+1、limit=1 恰好命中）。
    let raw = fetch_history_at(conn, &spec, access_hash, msg_id)?;
    let media_bytes = types::find_message_media(&raw, msg_id as u32)?
        .ok_or_else(|| format!(
            "在会话 {} 里定位不到消息 #{}（可能已删除，或不是媒体消息）",
            spec, msg_id
        ))?;
    let loc = extract_media_location(&media_bytes)?;

    // ① 开 takeout
    let takeout_id = init_takeout(conn)?;
    if !as_json {
        println!("① initTakeoutSession -> id={}", takeout_id);
    }

    // ② 在 takeout 内读
    let result = (|| -> Result<Vec<u8>, String> {
        let resp = takeout_get_file(conn, takeout_id, &loc.location, 0, 4096)?;
        if resp.len() < 4 {
            return Err("upload.getFile 响应过短".to_string());
        }
        let c = u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]]);
        if c != 0x096A18D5 {
            return Err(format!("upload.getFile 未预期响应 0x{:08X}", c));
        }
        let mut rr = TLReader::new(&resp[4..]);
        rr.ctor().ok();
        rr.int().ok();
        rr.bytes().map_err(|e| e.to_string())
    })();

    // ③ 关 takeout（无论成败都要关）
    let _ = finish_takeout(conn, takeout_id);

    let data = result?;
    if data.is_empty() {
        return Err("takeout 内读到 0 字节（服务端仍返回空）".to_string());
    }

    let final_path = if out_path.is_empty() {
        format!("potato_{}_{}.{}", spec.replace('_', "-"), msg_id, loc.ext)
    } else if !out_path.contains('.') {
        format!("{}.{}", out_path, loc.ext)
    } else {
        out_path.to_string()
    };
    fs::write(&final_path, &data).map_err(|e| format!("写入 '{}' 失败: {}", final_path, e))?;

    if as_json {
        println!(
            "{{\"status\":\"downloaded\",\"kind\":\"{}\",\"msg_id\":{},\"file\":\"{}\",\"bytes\":{},\"via\":\"invokeWithTakeout\"}}",
            loc.desc, msg_id, json_escape(&final_path), data.len()
        );
    } else {
        println!("已下载 {} (#{}) → {} ({} 字节，经 takeout)", loc.desc, msg_id, final_path, data.len());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 7c. download-self — 同一个连接内 上传→发送→读取，验证「同会话」假设
// ---------------------------------------------------------------------------
/// 有些实现要求 upload.getFile 与 upload.saveFilePart 在**同一会话**内完成。
/// 之前所有 download 尝试都是「别的进程上传的文件 + 新连接去读」，
/// 从没验证过同会话路径。这个函数就是补上那个实验。
pub fn cmd_download_self(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    // 一段可校验的字节（PNG 头 + 自定义尾）
    let payload: Vec<u8> = {
        let mut v = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A,
            0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
        ];
        v.extend_from_slice(b"POTATO-SELFTEST-0123456789");
        v
    };
    let md5 = crypto::md5(&payload);
    let md5_str = md5.iter().map(|b| format!("{:02x}", b)).collect::<String>();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let file_id = (now as i64) & 0x7FFFFFFFFFFFFFFF;
    let filename = "selftest.png";

    // ① 同连接内上传
    let mut w_up = TLWriter::new();
    w_up.ctor(schema::find_ctor("upload.saveFilePart").unwrap());
    w_up.long(file_id);
    w_up.int(0);
    w_up.bytes(&payload);
    let up_raw = conn.invoke(&w_up.build())?;
    let up_verdict = types::judge_response(&up_raw, "上传分片")?;
    if !as_json {
        println!("① 上传 {}B -> {}", payload.len(), up_verdict);
    }

    // ② 同连接内发出
    let mut w_m = TLWriter::new();
    w_m.ctor(schema::find_ctor("messages.sendMedia").unwrap());
    w_m.int(0);
    write_input_peer(&mut w_m, &spec, access_hash)?;
    w_m.ctor(0x2F37E231);        // inputMediaUploadedPhoto
    w_m.int(0);
    w_m.ctor(0xF52FF27F);        // inputFile
    w_m.long(file_id);
    w_m.int(1);
    w_m.string(filename);
    w_m.string(&md5_str);
    w_m.string("selftest");
    w_m.long(((now.wrapping_add(1)) as i64) & 0x7FFFFFFFFFFFFFFF);
    let send_raw = conn.invoke(&w_m.build())?;
    let send_verdict = types::judge_response(&send_raw, "发送自测媒体")?;
    if !as_json {
        println!("② 发送 -> {}", send_verdict);
    }

    // ③ 同连接内回读，拿到刚落库那条的 photoSize.location
    let mut wv = TLWriter::new();
    wv.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut wv, &spec, access_hash)?;
    wv.int(0); wv.int(0); wv.int(0); wv.int(3);
    wv.int(0); wv.int(0); wv.int(0);
    let hist = conn.invoke(&wv.build())?;
    let locs = types::extract_all_photo_locations(&hist)?;
    if locs.is_empty() {
        return Err("自测失败：回读里没找到任何 photo location".to_string());
    }
    if !as_json {
        println!("③ 回读到 {} 个 location", locs.len());
    }

    // ④ 同连接内逐个读，报告每个的真实结果
    let mut results = Vec::new();
    for (i, loc) in locs.iter().enumerate() {
        let mut wf = TLWriter::new();
        wf.ctor(schema::find_ctor("upload.getFile").unwrap());
        wf.buf.extend_from_slice(loc);
        wf.int(0);
        wf.int(4096);
        match conn.invoke(&wf.build()) {
            Ok(resp) => {
                if resp.len() >= 4 {
                    let c = u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]]);
                    if c == 0x096A18D5 {
                        let mut rr = TLReader::new(&resp[4..]);
                        rr.ctor().ok();
                        rr.int().ok();
                        let bytes = rr.bytes().unwrap_or_default();
                        let match_head = bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]);
                        results.push(format!(
                            "loc[{}]: upload.file, {} 字节, 头匹配={}",
                            i,
                            bytes.len(),
                            match_head
                        ));
                        if bytes.len() >= payload.len() && bytes == payload {
                            results.push(format!("loc[{}]: ✅ 与上传内容完全一致", i));
                        }
                    } else {
                        results.push(format!("loc[{}]: 响应 0x{:08X}", i, c));
                    }
                }
            }
            Err(e) => results.push(format!("loc[{}]: {}", i, e.lines().next().unwrap_or("失败"))),
        }
    }

    if as_json {
        println!(
            "{{\"upload\":\"{}\",\"send\":\"{}\",\"locations\":{},\"results\":[{}]}}",
            json_escape(&up_verdict),
            json_escape(&send_verdict),
            locs.len(),
            results.iter().map(|r| format!("\"{}\"", json_escape(r))).collect::<Vec<_>>().join(",")
        );
    } else {
        println!("④ 读取结果：");
        for r in &results {
            println!("   {}", r);
        }
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 7z. raw-getfile —— 直接用给定的 location 十六进制调 upload.getFile
// ---------------------------------------------------------------------------
/// 诊断命令：`--loc-hex` 是完整的 location TL 字节（含 ctor），用于验证
/// 「协议层是否打通」，与群/消息无关（upload.getFile 只认 location）。
pub fn cmd_raw_getfile(
    conn: &mut PotatoConnection,
    loc_hex: &str,
    out_path: &str,
    limit: i32,
    max_bytes: usize,
    start_offset: i32,
    once: bool,
) -> Result<(), String> {
    let hex: String = loc_hex.chars().filter(|c| !c.is_whitespace()).collect();
    if hex.len() % 2 != 0 {
        return Err("--loc-hex 必须是偶数长度的十六进制".to_string());
    }
    let mut loc = Vec::with_capacity(hex.len() / 2);
    let hb = hex.as_bytes();
    let mut i = 0;
    while i + 1 < hb.len() {
        let hi = (hb[i] as char).to_digit(16).ok_or("loc-hex 含非法字符")?;
        let lo = (hb[i + 1] as char).to_digit(16).ok_or("loc-hex 含非法字符")?;
        loc.push((hi * 16 + lo) as u8);
        i += 2;
    }
    println!("location {} 字节: {}", loc.len(), hex.to_lowercase());

    let mut data: Vec<u8> = Vec::new();
    let mut offset = start_offset;
    loop {
        let mut wf = TLWriter::new();
        wf.ctor(schema::find_ctor("upload.getFile").unwrap());
        wf.buf.extend_from_slice(&loc);
        wf.int(offset);
        wf.int(limit);
        let raw = conn.invoke(&wf.build())?;
        if raw.len() < 4 {
            return Err("upload.getFile 响应过短".to_string());
        }
        let c = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        if c != 0x096A18D5 {
            return Err(format!("未预期响应 0x{:08X}", c));
        }
        let mut rr = TLReader::new(&raw[4..]);
        let _ftype = rr.ctor().map_err(|e| e.to_string())?;
        let _mtime = rr.int().unwrap_or(0);
        let bytes = rr.bytes().map_err(|e| e.to_string())?;
        let got = bytes.len() as i32;
        data.extend_from_slice(&bytes);
        if once || got < limit {
            break;
        }
        offset += got;
        if data.len() > max_bytes {
            return Err(format!("超过 {} 字节上限，中止", max_bytes));
        }
    }
    if data.is_empty() {
        return Err("下载到 0 字节".to_string());
    }
    if !out_path.is_empty() {
        fs::write(out_path, &data).map_err(|e| format!("写 {} 失败: {}", out_path, e))?;
        println!("已写入 {} ({} 字节)", out_path, data.len());
    }
    // 打印前 32 字节十六进制，便于判断文件类型
    let head = &data[..data.len().min(32)];
    println!(
        "前 {} 字节: {}",
        head.len(),
        head.iter().map(|b| format!("{:02x}", b)).collect::<String>()
    );
    Ok(())
}




/// 流式下载到文件：先写 `<path>.part`，取完再 rename。
/// 每 8MB 往 stderr 打一行进度 —— 大文件（几百 MB）下载时能看出进程还活着。
/// 上限 1900MB（upload.getFile 的 offset 是 int32，超 2GB 会溢出）。
pub(super) fn download_to_file(
    conn: &mut PotatoConnection,
    loc: &MediaLoc,
    path: &str,
    tag: &str,
) -> Result<(u64, String), String> {
    const CHUNK: i32 = 512 * 1024;
    const REPORT_EVERY: u64 = 8 * 1024 * 1024;
    // upload.getFile 的 offset 在线上是 4 字节。按无符号解释时上限 4GB
    // （Telegram Premium 的 4GB 文件即靠无符号 offset 实现）；
    // 服务端若当有符号处理，>2GB 处会直接 404 —— 下面的错误分支会明说。
    const MAX_BYTES: u64 = 4_290_000_000;

    let part = format!("{}.part", path);
    if let Some(parent) = std::path::Path::new(path).parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {}", parent.display(), e))?;
    }
    // 2026-11-19 增强：断点续传 —— .part 已存在且小于声明大小时从断点继续，
    // 大文件（几百 MB）网络抖动不用从头重下。photo 的 size 也带，同样适用。
    let mut resume_from: u64 = 0;
    if let Ok(meta) = fs::metadata(&part) {
        let part_len = meta.len();
        let total_declared = loc.size.max(0) as u64;
        if total_declared > 0 && part_len > 0 && part_len < total_declared {
            resume_from = part_len;
            eprintln!(
                "  {} 发现断点 {}（{:.1} MB），从断点续传",
                tag,
                part,
                part_len as f64 / 1048576.0
            );
        } else if part_len >= total_declared && total_declared > 0 {
            // .part 已到（或超过）声明大小：视为已下完，直接进入 rename 流程
            resume_from = part_len;
        } else if total_declared == 0 && part_len > 0 {
            // 大小未知（异常响应），续传可能拼错文件 —— 从头下
            let _ = fs::remove_file(&part);
        }
    }
    let mut f = if resume_from > 0 {
        fs::OpenOptions::new()
            .append(true)
            .open(&part)
            .map_err(|e| format!("打开断点 {} 失败: {}", part, e))?
    } else {
        fs::File::create(&part).map_err(|e| format!("创建 {} 失败: {}", part, e))?
    };
    let total = loc.size.max(0) as u64;
    let mut written: u64 = resume_from;
    // 无符号递增：>2GB 文件需要 offset 落在 0x8000_0000..0xFFFF_FFFF 区段
    let mut offset: u32 = resume_from as u32;
    let mut next_report: u64 = resume_from + REPORT_EVERY;

    let run = (|| -> Result<(), String> {
        // 断点已达到声明大小：跳过下载循环，直接走 rename
        if total > 0 && written >= total {
            return Ok(());
        }
        loop {
            let mut wf = TLWriter::new();
            wf.ctor(schema::find_ctor("upload.getFile").unwrap());
            wf.buf.extend_from_slice(&loc.location);
            // offset 字段是 4 字节；u32 直接按位截断写入（>2GB 时 byte 序与无符号一致）
            wf.int(offset as i32);
            wf.int(CHUNK);
            let chunk_raw = match conn.invoke(&wf.build()) {
                Ok(v) => v,
                Err(e) if e.contains("超时") => {
                    return Err(format!(
                        "下载超时（25s 无回包）：location 不被服务端认可或网络已断。原始错误：{}",
                        e
                    ));
                }
                Err(e) if e.contains("404") && offset >= 0x8000_0000 => {
                    return Err(format!(
                        "已下 {} 字节后服务端返回 404：该服务端把 offset 当**有符号 32 位**处理，                         2GB 之后的区段不可寻址 —— 这个文件（{:.1} MB）超过它支持的单文件下载上限。",
                        written,
                        loc.size as f64 / 1048576.0
                    ));
                }
                Err(e) => return Err(e),
            };
            if chunk_raw.len() < 4 {
                return Err("upload.getFile 返回空响应".to_string());
            }
            let c = u32::from_le_bytes([chunk_raw[0], chunk_raw[1], chunk_raw[2], chunk_raw[3]]);
            if c == types::C_MEDIA_EMPTY {
                break;
            }
            if c != 0x096A18D5 {
                return Err(format!("upload.getFile 未预期响应 0x{:08X}", c));
            }
            let mut rr = TLReader::new(&chunk_raw[4..]);
            rr.ctor().map_err(|e| e.to_string())?;
            rr.int().ok();
            let bytes = rr.bytes().map_err(|e| e.to_string())?;
            if bytes.is_empty() {
                break;
            }
            f.write_all(&bytes).map_err(|e| format!("写 {} 失败: {}", part, e))?;
            let got = bytes.len();
            written += got as u64;
            offset = offset.wrapping_add(got as u32);
            if written >= next_report {
                next_report += REPORT_EVERY;
                if total > 0 {
                    eprintln!(
                        "  {} 下载中 {:.1}/{:.1} MB ({:.1}%)",
                        tag,
                        written as f64 / 1048576.0,
                        total as f64 / 1048576.0,
                        written as f64 * 100.0 / total as f64
                    );
                } else {
                    eprintln!("  {} 下载中 {:.1} MB", tag, written as f64 / 1048576.0);
                }
            }
            if written > MAX_BYTES {
                return Err(format!("文件超过 {} MB（int32 offset 上限），已中止", MAX_BYTES / 1048576));
            }
            if (got as i32) < CHUNK {
                break;
            }
        }
        Ok(())
    })();

    if let Err(e) = run {
        let _ = f.flush();
        drop(f);
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    f.flush().map_err(|e| format!("flush {} 失败: {}", part, e))?;
    drop(f);
    if written == 0 {
        let _ = fs::remove_file(&part);
        return Err("下载到的内容为空".to_string());
    }
    if total > 0 && written != total {
        eprintln!("  ⚠️ 大小不符：声明 {} 字节，实收 {} 字节（文件已保留，请人工核对）", total, written);
    }

    // 2026-11-18：photo 的扩展名按**实际字节魔数**纠正
    // （photoSize.type 不含格式信息，原来一律存 .jpg，PNG/WebP/GIF 全被改名错）。
    // 2026-11-19 修：以前 `path.trim_end_matches(loc.ext)` 会把重复后缀剥过头
    // （如 "a.jpg.jpg" → "a."），现在按 file_stem 正规改名。
    let mut final_path = path.to_string();
    if loc.filename.is_none() && loc.desc == "photo" {
        if let Ok(mut f) = fs::File::open(&part) {
            let mut head = [0u8; 16];
            let n = f.read(&mut head).unwrap_or(0);
            if let Some(ext) = ext_from_magic(&head[..n]) {
                if ext != loc.ext {
                    let pp = std::path::Path::new(path);
                    let stem = pp.file_stem().map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.to_string());
                    let dir = pp.parent().map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let cand = if dir.is_empty() {
                        format!("{}.{}", stem, ext)
                    } else {
                        format!("{}/{}.{}", dir, stem, ext)
                    };
                    if cand != path {
                        final_path = cand;
                    }
                }
            }
        }
    }

    fs::rename(&part, &final_path)
        .map_err(|e| format!("rename {} → {} 失败: {}", part, final_path, e))?;
    Ok((written, final_path))
}

