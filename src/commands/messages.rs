use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 4. send
// ---------------------------------------------------------------------------
/// 去掉消息末尾的换行/空白。
/// 坑：`--text-file` / `--stdin` 读入的文本常带文件末尾 `\n`（编辑器、echo、heredoc 都留），
/// 原样发送会在客户端多出一条空行。中间换行保留，只修剪尾部。
pub fn trim_msg_trailing(s: &str) -> &str {
    s.trim_end()
}

pub fn send_message_inner(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    text: &str,
    reply_to: Option<i32>,
) -> Result<(String, Option<u32>, String), String> {
    let text = trim_msg_trailing(text);
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let random_id = (now as i64) & 0x7FFFFFFFFFFFFFFF;

    let mut flags = 0i32;
    if reply_to.is_some() {
        flags |= 1 << 0;
    }

    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.sendMessage").unwrap());
    w.int(flags);
    write_input_peer(&mut w, &spec, access_hash)?;
    if let Some(rid) = reply_to {
        w.int(rid);
    }
    w.string(text);
    w.long(random_id);

    let before_id = fetch_latest_real_id(conn, &spec, access_hash).unwrap_or(0);
    let raw = conn.invoke(&w.build())?;
    let mut verdict = types::judge_response(&raw, "发送消息")?;

    let needs_confirm = verdict.contains("需回读确认");
    let text_trim = text.trim().to_string();
    let tries = if needs_confirm { 6 } else { 2 };
    let mut new_real_id: Option<u32> = None;
    for attempt in 0..tries {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(350 * (attempt + 1) as u64));
        }
        if let Some((new_id, new_text)) = fetch_latest_message(conn, &spec, access_hash) {
            if new_id > before_id && new_text.trim() == text_trim {
                new_real_id = Some(new_id);
                if needs_confirm {
                    verdict = "updates(已回读确认落库)".to_string();
                }
                break;
            }
        }
    }
    if needs_confirm && new_real_id.is_none() {
        return Err(format!(
            "发送未确认：服务端返回 updates 但无新消息 update；回读 {} 次仍未发现 id>{} 且内容为 {:?} 的新消息",
            tries,
            before_id,
            text_trim.chars().take(30).collect::<String>()
        ));
    }
    Ok((spec, new_real_id, verdict))
}

pub fn cmd_send(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    text: &str,
    reply_to: Option<i32>,
    as_json: bool,
) -> Result<(), String> {
    let (spec, new_real_id, verdict) = send_message_inner(conn, peer_arg, text, reply_to)?;
    let real_id_json = new_real_id.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string());
    if as_json {
        println!(
            "{{\"status\":\"sent\",\"target\":\"{}\",\"real_id\":{},\"reply_to\":{},\"response\":\"{}\"}}",
            spec,
            real_id_json,
            reply_to.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string()),
            verdict
        );
    } else {
        let rt = reply_to.map(|v| format!("（回复 #{}）", v)).unwrap_or_default();
        let rid = new_real_id.map(|v| format!("，real_id {}", v)).unwrap_or_default();
        println!("消息已发送至 {}{}（{}{}）", spec, rt, verdict, rid);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 5. edit
// ---------------------------------------------------------------------------
pub fn edit_message_inner(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    msg_id: i32,
    new_text: &str,
) -> Result<(String, String), String> {
    let new_text = trim_msg_trailing(new_text);
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    // 2026-11-18：回读窗口原来固定 50 条 → 编辑/删除「50 条之前」的老消息必然读不到，
    // 于是报「编辑未确认 / 未能回读确认」。现在按消息 id 精确定位回读（offset_id=id+1）。

    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.editMessage").unwrap());
    w.int(0x800); // flags: bit 11 包含 message 文本
    write_input_peer(&mut w, &spec, access_hash)?;
    w.int(msg_id);
    w.string(new_text);

    let raw = conn.invoke(&w.build())?;
    let mut verdict = types::judge_response(&raw, "编辑消息")?;

    // edit 以前只看响应就报成功，和 delete 的假成功是同一类问题。
    // 现在补上回读确认：真去读，看这条消息的文本是不是已经变成新内容。
    // 回读也要重试（刚写完立刻读可能读到旧值）
    let mut edit_confirmed = false;
    let mut last_actual: Option<String> = None;
    let mut saw_msg = false;
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(400 * attempt as u64));
        }
        match fetch_message_text(conn, &spec, access_hash, msg_id) {
            Some(Some(actual)) => {
                saw_msg = true;
                if actual.trim() == new_text.trim() {
                    edit_confirmed = true;
                    break;
                }
                last_actual = Some(actual);
            }
            Some(None) => continue,
            None => break,
        }
    }

    if edit_confirmed {
        verdict = format!("{}（已回读确认）", verdict);
    } else if saw_msg {
        return Err(format!(
            "编辑未生效：服务端返回 {}，但回读到的文本仍是 {:?}（期望 {:?}）",
            verdict,
            last_actual.unwrap_or_default().chars().take(60).collect::<String>(),
            new_text.chars().take(60).collect::<String>()
        ));
    } else {
        return Err(format!(
            "编辑未确认：服务端返回 {}，但回读里找不到消息 #{}",
            verdict, msg_id
        ));
    }
    Ok((spec, verdict))
}

pub fn cmd_edit(conn: &mut PotatoConnection, peer_arg: &str, msg_id: i32, new_text: &str, as_json: bool) -> Result<(), String> {
    let (spec, verdict) = edit_message_inner(conn, peer_arg, msg_id, new_text)?;
    if as_json {
        println!(
            "{{\"status\":\"edited\",\"target\":\"{}\",\"msg_id\":{},\"response\":\"{}\"}}",
            spec, msg_id, verdict
        );
    } else {
        println!("消息 {} 已修改（{}）。", msg_id, verdict);
    }
    Ok(())
}

/// 回读指定消息的正文。读不到消息返回 `Some(None)`；整次请求失败返回 `None`。
fn fetch_message_text(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    msg_id: i32,
) -> Option<Option<String>> {
    // 精确回读：offset_id = msg_id+1、limit = 1 → 正好命中这一条（不限窗口大小）
    let raw = fetch_history_at(conn, spec, access_hash, msg_id).ok()?;
    let msgs = types::parse_messages_container(&raw).ok()?;
    Some(msgs.iter().find(|m| m.real_id == msg_id as u32).map(|m| m.text.clone()))
}

// ---------------------------------------------------------------------------
// 6. delete
// ---------------------------------------------------------------------------
/// 删除单条消息（含回读确认）。返回 (verified, verdict 描述)。
/// verified=false 表示读不到回读结果（以响应构造器判定为准）。
fn delete_one(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    msg_id: i32,
) -> Result<(bool, String), String> {
    let mut w = TLWriter::new();
    if spec.starts_with("channel_") {
        let ch_id: u32 = spec[8..].parse().map_err(|e| format!("非法 channel id: {}", e))?;
        w.ctor(schema::find_ctor("channels.deleteMessages").unwrap());
        // channels.deleteMessages#84C1FD4E 的第一个参数是 **InputChannel#AFEB712E**
        // （id:int + access_hash:long），不是 InputPeerChannel#20ADAEF8。
        w.ctor(0xAFEB712E);
        w.int(ch_id as i32);
        w.ulong(access_hash);
        w.ctor(types::C_VECTOR).int(1).int(msg_id);
    } else {
        w.ctor(schema::find_ctor("messages.deleteMessages").unwrap());
        w.int(1); // flags: bit 0 = 1 (revoke 为对方删除)
        w.ctor(types::C_VECTOR).int(1).int(msg_id);
    }

    let raw = conn.invoke(&w.build())?;
    let verdict = types::judge_response(&raw, "撤回消息")?;

    match fetch_msg_exists(conn, spec, access_hash, msg_id) {
        Some(false) => Ok((true, format!("{}（已回读确认）", verdict))),
        Some(true) => Err(format!(
            "撤回失败：服务端返回 {}，但消息 {} 仍在会话 {} 中。",
            verdict, msg_id, spec
        )),
        None => Ok((false, format!("{}（未能回读确认）", verdict))),
    }
}

/// 设置频道/群组头像（支持 `channel_*` 与普通群 `chat_*`）。
pub fn cmd_set_photo(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    file_path: &str,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;
    let (is_chat, gid): (bool, i32) = if let Some(rest) = spec.strip_prefix("channel_") {
        (false, rest.parse().map_err(|_| format!("无效的 channel id: {}", spec))?)
    } else if let Some(rest) = spec.strip_prefix("chat_") {
        (true, rest.parse().map_err(|_| format!("无效的 chat id: {}", spec))?)
    } else {
        return Err(format!("set-photo 仅支持群组/频道（channel_* / chat_*），当前目标：{}", spec));
    };

    let file_bytes = std::fs::read(file_path)
        .map_err(|e| format!("读取头像文件 {} 失败: {}", file_path, e))?;
    if file_bytes.is_empty() {
        return Err("头像文件为空".to_string());
    }
    let filename = std::path::Path::new(file_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("avatar.jpg")
        .to_string();

    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let file_id = (now_ns as i64) & 0x7FFF_FFFF_FFFF_FFFF;
    let md5_hex: String = crate::crypto::md5(&file_bytes)
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect();

    const PART_SIZE: usize = 32 * 1024;
    let total_parts = ((file_bytes.len() + PART_SIZE - 1) / PART_SIZE).max(1);
    for part in 0..total_parts {
        let start = part * PART_SIZE;
        let end = ((part + 1) * PART_SIZE).min(file_bytes.len());
        let mut w_up = TLWriter::new();
        w_up.ctor(schema::find_ctor("upload.saveFilePart").unwrap());
        w_up.long(file_id);
        w_up.int(part as i32);
        w_up.bytes(&file_bytes[start..end]);
        let up_raw = conn.invoke(&w_up.try_build()?)?;
        let up_ctor = if up_raw.len() >= 4 {
            u32::from_le_bytes([up_raw[0], up_raw[1], up_raw[2], up_raw[3]])
        } else {
            0
        };
        if up_ctor != types::C_BOOL_TRUE {
            return Err(format!(
                "上传头像第 {}/{} 片失败: 0x{:08X}",
                part + 1,
                total_parts,
                up_ctor
            ));
        }
    }

    let mut w = TLWriter::new();
    if is_chat {
        w.ctor(schema::find_ctor("messages.editChatPhoto").unwrap());
        w.int(gid);
    } else {
        w.ctor(0xF12E57C9); // channels.editPhoto
        w.ctor(0xAFEB712E).int(gid).ulong(access_hash); // InputChannel
    }
    w.ctor(0x927C55B4); // inputChatUploadedPhoto { file: InputFile }
    w.ctor(0xF52FF27F); // inputFile
    w.long(file_id);
    w.int(total_parts as i32);
    w.string(&filename);
    w.string(&md5_hex);

    let resp = conn.invoke(&w.build())?;
    let rctor = if resp.len() >= 4 {
        u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]])
    } else {
        0
    };
    if rctor == 0x2144CA19 {
        let emsg = crate::types::rpc_error_message(&resp);
        return Err(format!("设置头像失败: {}", emsg));
    }
    if as_json {
        println!(
            "{{\"status\":\"updated\",\"target\":\"{}\",\"file\":\"{}\",\"bytes\":{},\"response_ctor\":\"0x{:08X}\"}}",
            spec,
            json_escape(&filename),
            file_bytes.len(),
            rctor
        );
    } else {
        println!(
            "已更新 {} 头像：{}（{} 字节，响应 0x{:08X}）",
            spec,
            filename,
            file_bytes.len(),
            rctor
        );
    }
    Ok(())
}

/// 置顶或取消置顶频道/群组消息（channels.updatePinnedMessage#A72DED52）。
pub fn cmd_pin(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    msg_id: i32,
    unpin: bool,
    silent: bool,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;
    let cid: i32 = spec
        .strip_prefix("channel_")
        .ok_or_else(|| format!("置顶仅支持群组/频道（channel_*），当前目标：{}", spec))?
        .parse()
        .map_err(|_| format!("无效的 channel id: {}", spec))?;
    let ah = access_hash;
    let flags: u32 = if silent { 1 } else { 0 };
    let target_id: i32 = if unpin { 0 } else { msg_id };

    let mut w = TLWriter::new();
    w.ctor(0xA72DED52); // channels.updatePinnedMessage
    w.uint(flags);
    w.ctor(0xAFEB712E).int(cid).ulong(ah); // InputChannel
    w.int(target_id);

    let resp = conn.invoke(&w.build())?;
    let rctor = if resp.len() >= 4 {
        u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]])
    } else {
        0
    };
    if rctor == 0x2144CA19 {
        let emsg = crate::types::rpc_error_message(&resp);
        return Err(format!("置顶失败: {}", emsg));
    }
    let action = if unpin { "unpinned" } else { "pinned" };
    if as_json {
        println!(
            "{{\"status\":\"{}\",\"target\":\"{}\",\"msg_id\":{},\"silent\":{},\"response_ctor\":\"0x{:08X}\"}}",
            action, spec, target_id, silent, rctor
        );
    } else if unpin {
        println!("已取消置顶：{}（响应 0x{:08X}）", spec, rctor);
    } else {
        println!("已置顶消息 #{} → {}（响应 0x{:08X}）", msg_id, spec, rctor);
    }
    Ok(())
}

pub fn cmd_delete(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    msg_ids: &[i32],
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    let mut ok: Vec<(i32, bool, String)> = Vec::new();
    let mut fails: Vec<String> = Vec::new();
    for &id in msg_ids {
        match delete_one(conn, &spec, access_hash, id) {
            Ok((verified, verdict)) => {
                if !as_json {
                    println!("✓ #{} 已删除（{}）", id, verdict);
                }
                ok.push((id, verified, verdict));
            }
            Err(e) => fails.push(format!("#{}: {}", id, e)),
        }
    }

    if msg_ids.len() == 1 && fails.is_empty() {
        let (id, verified, verdict) = &ok[0];
        if as_json {
            println!(
                "{{\"status\":\"deleted\",\"verified\":{},\"target\":\"{}\",\"msg_id\":{},\"response\":\"{}\"}}",
                verified, spec, id, json_escape(verdict)
            );
        } else {
            println!("消息 {} 已删除（{}）。", id, verdict);
        }
        return Ok(());
    }

    if as_json {
        println!(
            "{{\"status\":\"deleted\",\"target\":\"{}\",\"deleted\":{},\"total\":{},\"results\":[{}],\"failed\":[{}]}}",
            spec,
            ok.len(),
            msg_ids.len(),
            ok.iter()
                .map(|(id, v, r)| format!(
                    "{{\"msg_id\":{},\"verified\":{},\"response\":\"{}\"}}",
                    id, v, json_escape(r)
                ))
                .collect::<Vec<_>>()
                .join(","),
            fails.iter().map(|s| format!("\"{}\"", json_escape(s))).collect::<Vec<_>>().join(",")
        );
    } else {
        println!(
            "完成：删除 {} / {} 条{}",
            ok.len(),
            msg_ids.len(),
            if fails.is_empty() {
                String::new()
            } else {
                format!("；失败：{}", fails.join("; "))
            }
        );
    }
    if !fails.is_empty() {
        return Err(format!(
            "{} / {} 条删除成功；失败：{}",
            ok.len(),
            msg_ids.len(),
            fails.join("; ")
        ));
    }
    Ok(())
}

/// 取目标会话最新一条消息的 real_id（读不到返回 None）。
pub(super) fn fetch_latest_real_id(conn: &mut PotatoConnection, spec: &str, ah: u64) -> Option<u32> {
    fetch_latest_message(conn, spec, ah).map(|(id, _)| id)
}

/// 精确取一条消息的原始响应字节。
/// getHistory 的 offset_id 语义：`offset_id = N` 时只返回 **real_id < N** 的消息。
/// 所以 offset_id = msg_id + 1、limit = 1 恰好命中目标这一条；消息不存在时会返回
/// 更老的一条邻居，调用方按 real_id 比对即可判定「不存在」。
pub(super) fn fetch_history_at(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    msg_id: i32,
) -> Result<Vec<u8>, String> {
    let offset = if msg_id >= i32::MAX { i32::MAX } else { msg_id + 1 };
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, spec, access_hash)?;
    w.int(offset);
    w.int(0); // offset_date
    w.int(0); // add_offset
    w.int(1); // limit
    w.int(0); w.int(0); w.int(0);
    conn.invoke(&w.build())
}

/// 取目标会话最新一条消息的 (real_id, 展示文本)。
pub(super) fn fetch_latest_message(
    conn: &mut PotatoConnection,
    spec: &str,
    ah: u64,
) -> Option<(u32, String)> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, spec, ah).ok()?;
    w.int(0); w.int(0); w.int(0); w.int(1);
    w.int(0); w.int(0); w.int(0);
    let raw = conn.invoke(&w.build()).ok()?;
    let msgs = types::parse_messages_container(&raw).ok()?;
    msgs.first().map(|m| (m.real_id, display_text(m)))
}

/// 回读最近 N 条消息的文本，用于确认「刚发的内容真的落库了」。
#[allow(dead_code)]
pub(super) fn fetch_recent_texts(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    limit: i32,
) -> Option<Vec<String>> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, spec, access_hash).ok()?;
    w.int(0); w.int(0); w.int(0); w.int(limit);
    w.int(0); w.int(0); w.int(0);
    let raw = conn.invoke(&w.build()).ok()?;
    let msgs = types::parse_messages_container(&raw).ok()?;
    Some(msgs.into_iter().map(|m| m.text.trim().to_string()).collect())
}

/// 回读历史，判断某条消息是否还在。读不到返回 None。
pub(super) fn fetch_msg_exists(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    msg_id: i32,
) -> Option<bool> {
    // 精确回读（不限 50 条窗口），老消息也能确认是否已删
    let raw = fetch_history_at(conn, spec, access_hash, msg_id).ok()?;
    let msgs = types::parse_messages_container(&raw).ok()?;
    Some(msgs.iter().any(|m| m.real_id == msg_id as u32))
}


// ---------------------------------------------------------------------------
// 9. draft
// ---------------------------------------------------------------------------
pub fn cmd_draft(
    conn: &mut PotatoConnection,
    peer_arg: Option<&str>,
    text: Option<&str>,
    as_json: bool,
) -> Result<(), String> {
    // 写草稿模式：--peer + --text。
    // 实测：服务端未实现 messages.saveDraft（RPC 400: NOT_IMPLEMENTED），
    // 降级方案为写入系统剪贴板，供人在客户端粘贴确认后手动发送。
    if let Some(text) = text {
        #[cfg(windows)]
        {
            use std::io::Write as _;
            let mut child = std::process::Command::new("clip")
                .stdin(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| format!("clip.exe 启动失败: {}", e))?;
            let mut u16bytes: Vec<u8> = vec![0xFF, 0xFE]; // UTF-16LE BOM
            for u in text.encode_utf16() {
                u16bytes.extend_from_slice(&u.to_le_bytes());
            }
            child
                .stdin
                .take()
                .ok_or("拿不到 clip stdin")?
                .write_all(&u16bytes)
                .map_err(|e| format!("写剪贴板失败: {}", e))?;
            drop(child.stdin.take());
            let status = child.wait().map_err(|e| format!("等待 clip 失败: {}", e))?;
            if !status.success() {
                return Err("clip.exe 写入剪贴板未成功".to_string());
            }
        }
        #[cfg(not(windows))]
        {
            use std::io::Write as _;
            let cmd_candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
                &[("pbcopy", &[])]
            } else {
                &[
                    ("wl-copy", &[]),
                    ("xclip", &["-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--input"]),
                ]
            };
            let mut copied = false;
            for (bin, args) in cmd_candidates {
                if let Ok(mut child) = std::process::Command::new(bin)
                    .args(*args)
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    if child.wait().map(|s| s.success()).unwrap_or(false) {
                        copied = true;
                        break;
                    }
                }
            }
            if !copied {
                return Err("未找到可用的系统剪贴板命令（需 pbcopy / wl-copy / xclip / xsel）".to_string());
            }
        }
        if as_json {
            println!(
                "{{\"status\":\"ok\",\"target\":\"clipboard\",\"chars\":{},\"sent\":false,\"peer_hint\":\"{}\",\"note\":\"服务端不支持云草稿(saveDraft NOT_IMPLEMENTED)，内容已进剪贴板，请到 GUI 输入框粘贴确认后发送\"}}",
                text.chars().count(),
                peer_arg.unwrap_or("")
            );
        } else {
            println!("=== 内容已写入剪贴板（未发送）===");
            println!("  内容 : {} 字符", text.chars().count());
            if let Some(p) = peer_arg {
                println!("  目标 : {}（提示，粘贴时自行确认）", p);
            }
            println!("  下一步 : 到客户端 GUI 输入框粘贴 → 人工检查 → 手动发送");
            println!("  说明 : 服务端未实现云草稿同步（saveDraft NOT_IMPLEMENTED 实测），");
            println!("         无法直接写 GUI 输入框；剪贴板是唯一不发送的通道。");
        }
        return Ok(());
    }
    // 以前这里是硬编码的桩，直接打印「草稿为空」而不真的问服务器。
    // 现在真调 messages.getAllDrafts#6A3F8D65（0 入参），按实际响应汇报。
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getAllDrafts").unwrap());

    match conn.invoke(&w.build()) {
        Ok(raw) => {
            if raw.len() >= 4 {
                let c = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                if as_json {
                    println!(
                        "{{\"status\":\"ok\",\"cloud_draft_support\":true,\"response_ctor\":\"0x{:08X}\",\"bytes\":{}}}",
                        c, raw.len()
                    );
                } else {
                    println!("=== 草稿信息 ===");
                    println!("  服务端响应 : 0x{:08X} ({} 字节)", c, raw.len());
                    println!("  说明       : 服务端返回了数据，但 Draft 结构解析尚未实现");
                }
                return Ok(());
            }
            Err("getAllDrafts 响应过短".to_string())
        }
        Err(e) => {
            if as_json {
                println!(
                    "{{\"status\":\"unsupported\",\"cloud_draft_support\":false,\"error\":\"{}\",\"note\":\"Tato Talk 服务端未实现云端草稿同步，草稿仅存客户端本地\"}}",
                    json_escape(&e)
                );
                Ok(())
            } else {
                println!("=== 草稿信息 ===");
                println!("  查询结果 : {}", e);
                println!("  结论     : Tato Talk 服务端未实现云端草稿同步（messages.getAllDrafts 不可用），");
                println!("             输入框草稿只保存在客户端本地，CLI 无法读取。");
                Ok(())
            }
        }
    }
}


// ---------------------------------------------------------------------------
// 10e. forward —— 转发消息
// ---------------------------------------------------------------------------
/// 目标会话最近 N 条的展示文本（display_text），供转发回读确认用。
#[allow(dead_code)]
fn fetch_recent_display_texts(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    limit: i32,
) -> Option<Vec<String>> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, spec, access_hash).ok()?;
    w.int(0); w.int(0); w.int(0); w.int(limit);
    w.int(0); w.int(0); w.int(0);
    let raw = conn.invoke(&w.build()).ok()?;
    let msgs = types::parse_messages_container(&raw).ok()?;
    Some(msgs.iter().map(|m| display_text(m).trim().to_string()).collect())
}

/// 转发单条消息（含回读确认）。成功返回 (响应描述, 目标会话新消息 real_id)。
fn forward_one(
    conn: &mut PotatoConnection,
    from_spec: &str,
    from_ah: u64,
    to_spec: &str,
    to_ah: u64,
    msg_id: i32,
) -> Result<(String, u32), String> {
    // 先取源消息内容（回读确认用）
    let src = fetch_single_message(conn, from_spec, from_ah, msg_id)?
        .ok_or_else(|| format!("源消息 #{} 不存在或已删除（{}）", msg_id, from_spec))?;
    let src_text = display_text(&src.0);
    // 目标会话当前最新消息 id —— 必须在**转发之前**取，否则拿到的是转发后的新消息，
    // `new_id > before_id` 恒为 false（自己踩过：第一版就写反了顺序）。
    let before_id = fetch_latest_real_id(conn, to_spec, to_ah).unwrap_or(0);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let random_id = (now as i64) & 0x7FFFFFFFFFFFFFFF;

    // messages.forwardMessages#708E0195（ctor 与上游一致，按上游布局）：
    //   flags | from_peer | id:Vector<int> | random_id:Vector<long> | to_peer
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.forwardMessages").unwrap());
    w.int(0); // flags
    write_input_peer(&mut w, from_spec, from_ah)?;
    w.ctor(types::C_VECTOR).int(1).int(msg_id);
    w.ctor(types::C_VECTOR).int(1).long(random_id);
    write_input_peer(&mut w, to_spec, to_ah)?;
    let raw = conn.invoke(&w.build())?;
    let verdict = types::judge_response(&raw, "转发消息")?;

    // 回读确认（2026-11-18 重写）：
    //   旧实现是「目标最近 30 条里出现同样文本」→ 转发任何媒体都必然误判成功
    //   （媒体展示文本恒为 [图片]/[文件]，目标里本来就有）。
    //   现在改为：转发前记下目标最新消息 id，转发后必须出现 **id 更大的新消息**，
    //   且它的展示文本与源消息一致（媒体按占位符比，文本按全文比）。
    let want = src_text.trim().to_string();
    let mut confirmed = false;
    let mut new_real_id: Option<u32> = None;
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(400 * attempt as u64));
        }
        if let Some((new_id, new_text)) = fetch_latest_message(conn, to_spec, to_ah) {
            if new_id > before_id && new_text.trim() == want {
                // 2026-11-19：新消息 real_id 一并返回（转发完直接可引用/删除）
                new_real_id = Some(new_id);
                confirmed = true;
                break;
            }
        }
    }
    if !confirmed {
        return Err(format!(
            "转发未确认：服务端返回 {}，但目标 {} 没有出现内容为 {:?} 的新消息",
            verdict,
            to_spec,
            want.chars().take(40).collect::<String>()
        ));
    }
    Ok((verdict, new_real_id.unwrap_or(0)))
}

/// 2026-11-19：--id 支持逗号分隔多条（批量转发）。
/// 逐条转发 + 逐条回读确认；单条时保持旧输出形状，多条时输出汇总。
pub fn cmd_forward(
    conn: &mut PotatoConnection,
    from_peer_arg: &str,
    msg_ids: &[i32],
    to_peer_arg: &str,
    as_json: bool,
) -> Result<(), String> {
    let (from_spec, from_ah) = resolve_or_name(conn, from_peer_arg)?;
    let (to_spec, to_ah) = resolve_or_name(conn, to_peer_arg)?;

    let mut ok: Vec<(i32, String, u32)> = Vec::new();
    let mut fails: Vec<String> = Vec::new();
    for &id in msg_ids {
        match forward_one(conn, &from_spec, from_ah, &to_spec, to_ah, id) {
            Ok((v, new_id)) => {
                ok.push((id, v, new_id));
            }
            Err(e) => fails.push(format!("#{}: {}", id, e)),
        }
    }

    if msg_ids.len() == 1 && fails.is_empty() {
        let (id, verdict, new_id) = &ok[0];
        if as_json {
            println!(
                "{{\"status\":\"forwarded\",\"from\":\"{}\",\"msg_id\":{},\"to\":\"{}\",\"new_real_id\":{},\"response\":\"{}\"}}",
                from_spec, id, to_spec, new_id, verdict
            );
        } else {
            println!(
                "消息 #{} 已从 {} 转发至 {}（{}，已回读确认，新 real_id {}）",
                id, from_spec, to_spec, verdict, new_id
            );
        }
        return Ok(());
    }

    if as_json {
        println!(
            "{{\"status\":\"forwarded\",\"from\":\"{}\",\"to\":\"{}\",\"forwarded\":{},\"total\":{},\"results\":[{}],\"failed\":[{}]}}",
            from_spec,
            to_spec,
            ok.len(),
            msg_ids.len(),
            ok.iter()
                .map(|(id, r, nid)| format!(
                    "{{\"msg_id\":{},\"new_real_id\":{},\"response\":\"{}\"}}",
                    id, nid, json_escape(r)
                ))
                .collect::<Vec<_>>()
                .join(","),
            fails.iter().map(|s| format!("\"{}\"", json_escape(s))).collect::<Vec<_>>().join(",")
        );
    } else {
        for (id, _, nid) in &ok {
            println!("✓ #{} 已转发至 {}（新 real_id {}）", id, to_spec, nid);
        }
        println!(
            "完成：转发 {} / {} 条{}",
            ok.len(),
            msg_ids.len(),
            if fails.is_empty() {
                String::new()
            } else {
                format!("；失败：{}", fails.join("; "))
            }
        );
    }
    if !fails.is_empty() {
        return Err(format!(
            "{} / {} 条转发成功；失败：{}",
            ok.len(),
            msg_ids.len(),
            fails.join("; ")
        ));
    }
    Ok(())
}

