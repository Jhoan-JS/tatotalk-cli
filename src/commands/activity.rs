use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

/// 实时状态文件：<data_dir>/typing.json（一行一事件，保留最近 180 秒）。
pub fn typing_state_path() -> Option<std::path::PathBuf> {
    crate::config::data_dir().map(|p| p.join("typing.json"))
}

/// 记录一条实时状态（对方正在输入 / 正在上传文件）。
pub fn record_activities(acts: &[types::Activity]) -> Result<(), String> {
    let path = typing_state_path().ok_or("无法定位数据目录（请设置 TATOTALK_HOME）")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).ok();
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let mut lines: Vec<String> = Vec::new();
    if let Ok(old) = fs::read_to_string(&path) {
        for line in old.lines() {
            // 滚动窗口：只保留最近 180 秒
            let ts = line
                .find("\"ts\":")
                .and_then(|i| {
                    let rest = &line[i + 5..];
                    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                    rest[..end].parse::<u64>().ok()
                })
                .unwrap_or(0);
            if now.saturating_sub(ts) <= 180 {
                lines.push(line.to_string());
            }
        }
    }
    for a in acts {
        lines.push(format!(
            "{{\"ts\":{},\"kind\":\"{}\",\"user_id\":{},\"chat_id\":{}}}",
            now, a.kind, a.user_id, a.chat_id
        ));
    }
    fs::write(&path, lines.join("\n") + "\n").map_err(|e| format!("写 typing.json 失败: {}", e))
}

/// 诊断：记录收到的 updates 包（ctor + 时间，滚动最近 300 行）→ <data_dir>/updates-log.jsonl
pub(super) fn record_update_raws(raws: &[Vec<u8>]) {
    let path = match crate::config::data_dir() {
        Some(d) => d.join("updates-log.jsonl"),
        None => return,
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let mut lines: Vec<String> = fs::read_to_string(&path)
        .map(|t| t.lines().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    for raw in raws {
        let ctor = if raw.len() >= 4 {
            u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
        } else {
            0
        };
        // 容器包再往里看一层，记录第一个内层 update 类型
        let inner = if (ctor == 0x74AE4240 || ctor == 0x78D4DEC1) && raw.len() >= 16 {
            let off = if ctor == 0x74AE4240 { 12 } else { 4 };
            u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
        } else {
            0
        };
        lines.push(format!(
            "{{\"ts\":{},\"ctor\":\"0x{:08X}\",\"inner\":\"0x{:08X}\",\"len\":{}}}",
            now, ctor, inner, raw.len()
        ));
    }
    if lines.len() > 300 {
        let keep = lines.len() - 300;
        lines.drain(0..keep);
    }
    let _ = fs::write(&path, lines.join("\n") + "\n");

    // 原始包 hex dump（滚动最近 30 条）：用于逆向 draft/typing 等未知结构
    let hex_path = match crate::config::data_dir() {
        Some(d) => d.join("updates-raw.log"),
        None => return,
    };
    let mut hex_lines: Vec<String> = fs::read_to_string(&hex_path)
        .map(|t| t.lines().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    for raw in raws {
        hex_lines.push(format!("{} {}", now, crate::crypto::to_hex(raw)));
    }
    if hex_lines.len() > 30 {
        let keep = hex_lines.len() - 30;
        hex_lines.drain(0..keep);
    }
    let _ = fs::write(&hex_path, hex_lines.join("\n") + "\n");
}


/// 记录草稿同步事件（对方正在输入的内容）→ typing.json。
pub fn record_draft(peer_spec: &str, peer_id: u32, text: &str) -> Result<(), String> {
    let path = typing_state_path().ok_or("无法定位数据目录（请设置 TATOTALK_HOME）")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).ok();
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let mut lines: Vec<String> = Vec::new();
    if let Ok(old) = fs::read_to_string(&path) {
        for line in old.lines() {
            let ts = line
                .find("\"ts\":")
                .and_then(|i| {
                    let rest = &line[i + 5..];
                    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                    rest[..end].parse::<u64>().ok()
                })
                .unwrap_or(0);
            if now.saturating_sub(ts) <= 180 {
                lines.push(line.to_string());
            }
        }
    }
    let kind = if text.trim().is_empty() { "draft_clear" } else { "draft" };
    // 同时写 peer（channel_20000001 / user_10000001）与 chat_id：
    // 供外部消费方精确匹配（区分私聊/群聊）。
    lines.push(format!(
        "{{\"ts\":{},\"kind\":\"{}\",\"peer\":\"{}\",\"user_id\":0,\"chat_id\":{},\"text\":\"{}\"}}",
        now,
        kind,
        json_escape(peer_spec),
        peer_id,
        json_escape(&trim_msg_trailing(text))
    ));
    fs::write(&path, lines.join("\n") + "\n").map_err(|e| format!("写 typing.json 失败: {}", e))
}

/// 把当前所有会话的「名称映射」写到 <data_dir>/peers.json，供外部消费方显示可读会话名。
/// 返回写入的会话数。
pub fn write_peers_json(conn: &mut PotatoConnection) -> Result<usize, String> {
    let raw = conn.invoke(&build_get_dialogs_req(200))?;
    let (items, entities) = types::parse_dialogs_full(&raw)?;
    let mut lines: Vec<String> = Vec::new();
    for d in &items {
        let spec = types::peer_spec(d.ptype, d.peer_id);
        let name = entities
            .iter()
            .find(|e| e.ptype == d.ptype && e.id == d.peer_id)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        lines.push(format!("\"{}\":\"{}\"", json_escape(&spec), json_escape(&name)));
    }
    let Some(dir) = typing_state_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
        return Err("无法定位数据目录（请设置 TATOTALK_HOME）".to_string());
    };
    let path = dir.join("peers.json");
    fs::write(&path, format!("{{{}}}\n", lines.join(",")))
        .map_err(|e| format!("写 peers.json 失败: {}", e))?;
    Ok(items.len())
}

/// typing —— 广播「我正在输入 / 我正在上传文件」状态（也可用来测试对方端能否收到）。
pub fn cmd_typing(conn: &mut PotatoConnection, peer_arg: &str, upload: bool, as_json: bool) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.setTyping").unwrap());
    write_input_peer(&mut w, &spec, access_hash)?;
    if upload {
        // sendMessageUploadDocumentAction#AA0CD9E4 { progress:int }
        w.ctor(0xAA0CD9E4);
        w.int(0);
    } else {
        // sendMessageTypingAction#16BF744E {}
        w.ctor(0x16BF744E);
    }
    let raw = conn.invoke(&w.build())?;
    let verdict = types::judge_response(&raw, "设置输入状态")?;
    if as_json {
        println!("{{\"status\":\"ok\",\"action\":\"{}\",\"detail\":\"{}\"}}",
            if upload { "upload_document" } else { "typing" }, verdict);
    } else {
        println!("✓ 已广播{}：{}", if upload { "正在上传文件" } else { "正在输入" }, verdict);
    }
    Ok(())
}

/// diff —— 用 updates.getDifference 拉增量（服务端保留 pts，只返回变化；比全量扫会话轻得多）。
/// 用法：potato diff [--seconds N] [--pts N]；不传 --pts 则先 getState 取基线。
pub fn cmd_diff(conn: &mut PotatoConnection, seconds: Option<f64>, pts_arg: Option<u32>, as_json: bool) -> Result<(), String> {
    // 基线 pts：getState → updates_state#A56C2A3E { pts, qts, date, seq }
    let mut pts = match pts_arg {
        Some(p) => p,
        None => {
            let mut w = TLWriter::new();
            w.ctor(schema::find_ctor("updates.getState").unwrap());
            let raw = conn.invoke(&w.build())?;
            // 24 字节：ctor(4) pts(4) qts(4) date(4) seq(4) extra(4)
            if raw.len() < 8 {
                return Err(format!("getState 响应过短: {} 字节", raw.len()));
            }
            u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]])
        }
    };
    if !as_json {
        println!("基线 pts = {}（每秒拉一次增量，Ctrl+C 退出）", pts);
    }
    let start = SystemTime::now();
    loop {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("updates.getDifference").unwrap());
        w.int(0); // flags
        w.int(pts as i32);
        w.int(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i32);
        w.int(0); // qts
        let raw = conn.invoke(&w.build())?;
        // 解析：new_messages 数量 + 新 pts（state ctor 0xA56C2A3E 后 4 字节）
        let ctor = if raw.len() >= 4 { u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) } else { 0 };
        let new_msgs = count_ctor(&raw, 0x81FF9C4A) + count_ctor(&raw, 0x44F9B43D); // message 出现次数
        let too_long = count_ctor(&raw, 0xEB0467FB) > 0; // updateChannelTooLong
        let new_pts = find_state_pts(&raw).unwrap_or(pts);
        let changed = new_msgs > 0 || new_pts != pts || too_long;
        if changed {
            if as_json {
                println!(
                    "{{\"pts_old\":{},\"pts_new\":{},\"new_messages\":{},\"too_long\":{},\"raw_len\":{},\"ctor\":\"0x{:08X}\"}}",
                    pts, new_pts, new_msgs, too_long, raw.len(), ctor
                );
            } else {
                println!(
                    "[{}] 增量: 新消息 {} 条, pts {} → {}, 响应 {} 字节{}",
                    format_ts(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as u32),
                    new_msgs,
                    pts,
                    new_pts,
                    raw.len(),
                    if too_long { " ⚠ updateChannelTooLong（需全量重同步）" } else { "" }
                );
            }
        }
        pts = new_pts;
        if let Some(s) = seconds {
            if SystemTime::now().duration_since(start).unwrap().as_secs_f64() >= s {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
    Ok(())
}

fn count_ctor(raw: &[u8], needle: u32) -> usize {
    let n = needle.to_le_bytes();
    let mut c = 0usize;
    let mut i = 0usize;
    while i + 4 <= raw.len() {
        if raw[i..i + 4] == n {
            c += 1;
        }
        i += 4;
    }
    c
}

/// differences 尾部 state: updates_state#A56C2A3E { pts:int, ... } → 取 pts。
fn find_state_pts(raw: &[u8]) -> Option<u32> {
    let n = 0xA56C2A3Eu32.to_le_bytes();
    let mut i = 0usize;
    while i + 8 <= raw.len() {
        if raw[i..i + 4] == n {
            return Some(u32::from_le_bytes([raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7]]));
        }
        i += 4;
    }
    None
}

/// live —— 观察实时状态（对方正在输入 / 正在上传文件）。
/// `--direct` 用独立连接（需先停 daemon）；否则只读 typing.json（tail 模式，零连接）。
pub fn cmd_live(
    conn: Option<&mut PotatoConnection>,
    seconds: Option<f64>,
    as_json: bool,
) -> Result<(), String> {
    let start = SystemTime::now();
    let mut conn = conn;
    match conn.as_mut() {
        None => {
            // tail 模式：轮询 typing.json
            let path = typing_state_path().ok_or("无法定位数据目录（请设置 TATOTALK_HOME）")?;
            let mut shown: usize = 0;
            loop {
                if let Ok(txt) = fs::read_to_string(&path) {
                    let lines: Vec<&str> = txt.lines().collect();
                    if lines.len() > shown {
                        for line in &lines[shown..] {
                            if as_json {
                                println!("{}", line);
                            } else {
                                println!("{}", describe_activity_line(line));
                            }
                        }
                        shown = lines.len();
                    }
                }
                let elapsed = SystemTime::now().duration_since(start).unwrap().as_secs_f64();
                if let Some(s) = seconds {
                    if elapsed >= s {
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
        Some(c) => loop {
            let got = c.poll_updates(800).unwrap_or(false);
            if got {
                let raws = c.drain_updates();
                for raw in raws {
                    for a in types::parse_activities(&raw) {
                        if as_json {
                            println!(
                                "{{\"kind\":\"{}\",\"user_id\":{},\"chat_id\":{}}}",
                                a.kind, a.user_id, a.chat_id
                            );
                        } else {
                            println!(
                                "[{}] user {} @ chat {} {}",
                                format_ts(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as u32),
                                a.user_id,
                                if a.chat_id == 0 { "-".to_string() } else { a.chat_id.to_string() },
                                activity_label(&a.kind)
                            );
                        }
                    }
                    if let Some(d) = types::parse_draft(&raw) {
                        let spec = types::peer_spec(d.ptype, d.peer_id);
                        if as_json {
                            println!(
                                "{{\"kind\":\"draft\",\"peer\":\"{}\",\"chat_id\":{},\"text\":\"{}\"}}",
                                json_escape(&spec),
                                d.peer_id,
                                json_escape(&d.text)
                            );
                        } else {
                            println!(
                                "[{}] {} {}：{}",
                                format_ts(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as u32),
                                spec,
                                activity_label(if d.text.trim().is_empty() { "draft_clear" } else { "draft" }),
                                d.text
                            );
                        }
                    }
                }
            }
            let elapsed = SystemTime::now().duration_since(start).unwrap().as_secs_f64();
            if let Some(s) = seconds {
                if elapsed >= s {
                    break;
                }
            }
        },
    }
    Ok(())
}

/// 状态文字：upload_document → 正在上传文件。
pub fn activity_label(kind: &str) -> &'static str {
    match kind {
        "typing" => "正在输入…",
        "upload_document" => "正在上传文件",
        "upload_photo" => "正在上传图片",
        "upload_video" => "正在上传视频",
        "upload_audio" => "正在上传音频",
        "upload_round" => "正在上传视频消息",
        "cancel" => "取消输入",
        "draft" => "正在输入草稿",
        "draft_clear" => "清空了草稿",
        _ => "活动",
    }
}

fn describe_activity_line(line: &str) -> String {
    let field = |k: &str| -> String {
        let pat = format!("\"{}\":", k);
        let start = match line.find(&pat) {
            Some(i) => i + pat.len(),
            None => return String::new(),
        };
        let rest = line[start..].trim_start();
        if let Some(r) = rest.strip_prefix('"') {
            let end = r.find('"').unwrap_or(0);
            r[..end].to_string()
        } else {
            let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            rest[..end].to_string()
        }
    };
    format!(
        "user {} @ chat {} {}{}",
        field("user_id"),
        field("chat_id"),
        activity_label(&field("kind")),
        {
            let t = field("text");
            if t.is_empty() {
                String::new()
            } else {
                format!("：{}", t)
            }
        }
    )
}

