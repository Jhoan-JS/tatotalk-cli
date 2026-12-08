use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 10h. revoke —— 防撤回/编辑对照（本地日志 vs 服务器现状，设计见 docs/06-msglog-antirevoke.md）
// ---------------------------------------------------------------------------

/// 会话快照（dialogs + access_hash 表 + 名字表）—— revoke --all / daemon 巡检 / watch --all 共用。
pub fn dialog_snapshot(
    conn: &mut PotatoConnection,
) -> Result<
    (
        Vec<types::DialogItem>,
        std::collections::HashMap<(&'static str, u32), u64>,
        std::collections::HashMap<(&'static str, u32), String>,
    ),
    String,
> {
    let raw = conn.invoke(&build_get_dialogs_req(100))?;
    let (items, entities) = types::parse_dialogs_full(&raw)?;
    let mut ah = std::collections::HashMap::new();
    let mut nm = std::collections::HashMap::new();
    for e in entities {
        ah.insert((e.ptype, e.id), e.access_hash);
        nm.insert((e.ptype, e.id), e.name);
    }
    Ok((items, ah, nm))
}

/// 有本地日志的会话列表（只有见过消息的会话才可能判定撤回/编辑）。
pub fn logged_peers() -> Vec<String> {
    let dir = match msglog_dir() {
        Some(d) => d,
        None => return Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "jsonl").unwrap_or(false) {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    out.push(stem.to_string());
                }
            }
        }
    }
    out.sort();
    out
}

/// 撤回/编辑事件（daemon 巡检写入，events 命令读取）。
#[derive(Debug, Clone)]
pub struct RevokeEvent {
    pub ts: String,
    pub event: String, // revoked | edited
    pub peer: String,
    pub chat: String,
    pub real_id: u32,
    pub from_id: u32,
    pub text: String,
    pub new_text: String,
}

/// 事件文件路径：<data_dir>/events.jsonl
pub fn events_path() -> Option<std::path::PathBuf> {
    crate::config::data_dir().map(|p| p.join("events.jsonl"))
}

/// 读全部事件（最新在后）。
pub fn read_events() -> Vec<RevokeEvent> {
    let path = match events_path() {
        Some(p) => p,
        None => return Vec::new(),
    };
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let get = |k: &str| -> Option<String> {
            let pat = format!("\"{}\":", k);
            let start = line.find(&pat)? + pat.len();
            let rest = line[start..].trim_start();
            let rest = rest.strip_prefix('"')?;
            let mut esc = false;
            for (i, c) in rest.char_indices() {
                if esc {
                    esc = false;
                    continue;
                }
                match c {
                    '\\' => esc = true,
                    '"' => return Some(rest[..i].to_string()),
                    _ => {}
                }
            }
            None
        };
        let num = |k: &str| -> Option<u32> {
            let pat = format!("\"{}\":", k);
            let start = line.find(&pat)? + pat.len();
            let rest = line[start..].trim_start();
            let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            rest[..end].parse().ok()
        };
        let event = match get("event") {
            Some(v) => v,
            None => continue,
        };
        out.push(RevokeEvent {
            ts: get("ts").unwrap_or_default(),
            event,
            peer: get("peer").unwrap_or_default(),
            chat: get("chat").unwrap_or_default(),
            real_id: num("real_id").unwrap_or(0),
            from_id: num("from_id").unwrap_or(0),
            text: json_unescape(&get("text").unwrap_or_default()),
            new_text: json_unescape(&get("new_text").unwrap_or_default()),
        });
    }
    out
}

/// 追加一条事件（append-only）。
pub fn append_event(ev: &RevokeEvent) -> Result<(), String> {
    let path = events_path().ok_or("无法定位数据目录（请设置 TATOTALK_HOME）")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {}", e))?;
    }
    let line = format!(
        "{{\"ts\":\"{}\",\"event\":\"{}\",\"peer\":\"{}\",\"chat\":\"{}\",\"real_id\":{},\"from_id\":{},\"text\":\"{}\",\"new_text\":\"{}\"}}\n",
        ev.ts,
        ev.event,
        json_escape(&ev.peer),
        json_escape(&ev.chat),
        ev.real_id,
        ev.from_id,
        json_escape(&ev.text),
        json_escape(&ev.new_text)
    );
    use std::io::Write as _;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("打开事件文件失败: {}", e))?;
    f.write_all(line.as_bytes())
        .map_err(|e| format!("写事件失败: {}", e))
}

/// 关注用户发言实时流条目（daemon 采集时按 `--watch-ids` 追加，供本地脚本秒读）。
#[derive(Debug, Clone)]
pub struct FeedEntry {
    pub ts: String,
    pub peer: String,
    pub chat: String,
    pub real_id: u32,
    pub from_id: u32,
    pub from_name: String,
    pub date_unix: u32,
    pub text: String,
    pub media: String,
}

/// <data_dir>/<feed_filename>
pub fn feed_path() -> Option<std::path::PathBuf> {
    crate::config::data_dir().map(|p| p.join(&crate::config::profile().feed_filename))
}

/// 追加一条关注用户的发言（append-only）。
pub fn append_feed(
    spec: &str,
    chat: &str,
    from_name: &str,
    m: &types::MessageItem,
) -> Result<(), String> {
    let path = feed_path().ok_or("无法定位数据目录（请设置 TATOTALK_HOME）")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {}", e))?;
    }
    let line = format!(
        "{{\"ts\":\"{}\",\"peer\":\"{}\",\"chat\":\"{}\",\"real_id\":{},\"from_id\":{},\"from_name\":\"{}\",\"date_unix\":{},\"text\":\"{}\",\"media\":\"{}\"}}\n",
        format_ts(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as u32
        ),
        json_escape(spec),
        json_escape(chat),
        m.real_id,
        m.from_id,
        json_escape(from_name),
        m.date_unix,
        json_escape(&m.text),
        json_escape(&m.media)
    );
    use std::io::Write as _;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("打开 feed 失败: {}", e))?;
    f.write_all(line.as_bytes())
        .map_err(|e| format!("写 feed 失败: {}", e))
}

/// 解析一行 feed JSON（容忍 `": "` 空格；字段缺失返回 None）。
pub fn parse_feed_line(line: &str) -> Option<FeedEntry> {
    let get = |k: &str| -> Option<String> {
        let pat = format!("\"{}\":", k);
        let start = line.find(&pat)? + pat.len();
        let rest = line[start..].trim_start();
        let rest = rest.strip_prefix('"')?;
        let mut esc = false;
        for (i, c) in rest.char_indices() {
            if esc {
                esc = false;
                continue;
            }
            match c {
                '\\' => esc = true,
                '"' => return Some(json_unescape(&rest[..i])),
                _ => {}
            }
        }
        None
    };
    let num = |k: &str| -> Option<u32> {
        let pat = format!("\"{}\":", k);
        let start = line.find(&pat)? + pat.len();
        let rest = line[start..].trim_start();
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        rest[..end].parse().ok()
    };
    if num("real_id").is_none() {
        return None;
    }
    Some(FeedEntry {
        ts: get("ts").unwrap_or_default(),
        peer: get("peer").unwrap_or_default(),
        chat: get("chat").unwrap_or_default(),
        real_id: num("real_id").unwrap_or(0),
        from_id: num("from_id").unwrap_or(0),
        from_name: get("from_name").unwrap_or_default(),
        date_unix: num("date_unix").unwrap_or(0),
        text: get("text").unwrap_or_default(),
        media: get("media").unwrap_or_default(),
    })
}

/// 读全部关注用户发言（最新在后）。
pub fn read_feed() -> Vec<FeedEntry> {
    let path = match feed_path() {
        Some(p) => p,
        None => return Vec::new(),
    };
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    content.lines().filter_map(parse_feed_line).collect()
}

/// feed —— 查看 daemon 实时采集的指定发送者发言（本地文件，零网络请求）。
pub fn cmd_feed(
    last: usize,
    since_ts: Option<u32>,
    as_json: bool,
) -> Result<(), String> {
    let mut evs = read_feed();
    if let Some(t) = since_ts {
        evs.retain(|e| e.date_unix >= t);
    }
    if last > 0 && evs.len() > last {
        evs = evs.split_off(evs.len() - last);
    }
    if as_json {
        println!(
            "{{\"count\":{},\"items\":[{}]}}",
            evs.len(),
            evs.iter()
                .map(|e| format!(
                    "{{\"ts\":\"{}\",\"peer\":\"{}\",\"chat\":\"{}\",\"real_id\":{},\"from_id\":{},\"from_name\":\"{}\",\"date_unix\":{},\"text\":\"{}\",\"media\":\"{}\"}}",
                    json_escape(&e.ts), json_escape(&e.peer), json_escape(&e.chat),
                    e.real_id, e.from_id, json_escape(&e.from_name), e.date_unix,
                    json_escape(&e.text), json_escape(&e.media)
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
    } else if evs.is_empty() {
        println!("实时发言流为空（daemon 未采集到匹配消息，或未设置 --watch-ids）");
    } else {
        println!("=== 实时发言流 {} 条（daemon 本地采集） ===", evs.len());
        for e in &evs {
            println!(
                "[{}] {} 【{}】{}",
                e.real_id,
                format_ts(e.date_unix),
                e.chat,
                if e.media.is_empty() { String::new() } else { e.media.clone() }
            );
            println!("    {}", e.text.replace('\n', "\n    "));
        }
    }
    Ok(())
}

/// 解析 "channel_20000001" 形式的 peer spec → (ptype, id)。
pub fn parse_peer_spec(spec: &str) -> Option<(&'static str, u32)> {
    let (ptype, id_s) = spec.split_once('_')?;
    let id: u32 = id_s.parse().ok()?;
    let ptype: &'static str = match ptype {
        "channel" => "channel",
        "chat" => "chat",
        "user" => "user",
        _ => return None,
    };
    Some((ptype, id))
}

/// daemon 巡检：自动发现撤回/编辑并写入 events.jsonl（被动防撤回的最后一环）。
/// 只扫有本地日志的会话；同一 (peer, real_id, event) 只记一次。
pub(super) fn sweep_revoke_events(conn: &mut PotatoConnection, limit: i32) -> Result<usize, String> {
    let peers = logged_peers();
    if peers.is_empty() {
        return Ok(0);
    }
    let (_items, ah_map, nm_map) = dialog_snapshot(conn)?;
    let mut seen: std::collections::HashSet<String> = read_events()
        .iter()
        .map(|e| format!("{}|{}|{}", e.peer, e.real_id, e.event))
        .collect();
    let now_ts = format_ts(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as u32,
    );
    let mut added = 0usize;
    for spec in &peers {
        let (ptype, id) = match parse_peer_spec(spec) {
            Some(v) => v,
            None => continue,
        };
        let a = match ah_map.get(&(ptype, id)).copied() {
            Some(v) if v != 0 || ptype == "chat" => v,
            _ if ptype == "chat" => 0,
            _ => continue,
        };
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("messages.getHistory").unwrap());
        if write_input_peer(&mut w, spec, a).is_err() {
            continue;
        }
        w.int(0);
        w.int(0);
        w.int(0);
        w.int(limit);
        w.int(0);
        w.int(0);
        w.int(0);
        let raw = match conn.invoke(&w.build()) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let msgs = match types::parse_messages_container(&raw) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let log = match read_peer_log(spec) {
            Ok(l) => l,
            Err(_) => continue,
        };
        let floor = msgs.iter().map(|m| m.real_id).min().unwrap_or(0);
        let cmp = compare_window(&log, &msgs, floor);
        let chat = nm_map.get(&(ptype, id)).cloned().unwrap_or_default();
        for e in cmp.revoked {
            let key = format!("{}|{}|revoked", spec, e.real_id);
            if seen.insert(key) {
                let _ = append_event(&RevokeEvent {
                    ts: now_ts.clone(),
                    event: "revoked".to_string(),
                    peer: spec.clone(),
                    chat: chat.clone(),
                    real_id: e.real_id,
                    from_id: e.from_id,
                    text: e.text.clone(),
                    new_text: String::new(),
                });
                added += 1;
            }
        }
        for (e, cur) in cmp.edited {
            let key = format!("{}|{}|edited", spec, e.real_id);
            if seen.insert(key) {
                let _ = append_event(&RevokeEvent {
                    ts: now_ts.clone(),
                    event: "edited".to_string(),
                    peer: spec.clone(),
                    chat: chat.clone(),
                    real_id: e.real_id,
                    from_id: e.from_id,
                    text: e.text.clone(),
                    new_text: cur.text.clone(),
                });
                added += 1;
            }
        }
    }
    Ok(added)
}

/// revoke --all：跨全部「有本地日志的会话」做撤回/编辑对照。
/// 只扫有日志的会话（daemon 见过消息的）—— 没日志的会话不可能判出撤回/编辑，
/// 这样请求量与日志会话数成正比（通常个位数），而不是全部 30+ 会话。
fn cmd_revoke_all(conn: &mut PotatoConnection, limit: i32, as_json: bool) -> Result<(), String> {
    let peers = logged_peers();
    if peers.is_empty() {
        if as_json {
            println!("{{\"status\":\"empty\",\"peers\":0,\"revoked_count\":0,\"edited_count\":0}}");
        } else {
            println!("没有本地日志（daemon 还没采集过消息）—— 先跑 `{} daemon`", crate::config::profile().bin_name);
        }
        return Ok(());
    }
    let (_items, ah_map, nm_map) = dialog_snapshot(conn)?;

    struct Hit {
        peer: String,
        chat: String,
        real_id: u32,
        from_id: u32,
        date: String,
        versions: usize,
        text: String,
        new_text: String,
    }
    let mut revoked: Vec<Hit> = Vec::new();
    let mut edited: Vec<Hit> = Vec::new();
    let mut healed_total = 0usize;
    let mut scanned = 0usize;
    let mut skipped: Vec<String> = Vec::new();

    for spec in &peers {
        // spec 形如 channel_20000001 / user_10000001 / chat_123
        let (ptype, id_s) = match spec.split_once('_') {
            Some(v) => v,
            None => {
                skipped.push(format!("{}: 名字格式异常", spec));
                continue;
            }
        };
        let id: u32 = match id_s.parse() {
            Ok(v) => v,
            Err(_) => {
                skipped.push(format!("{}: id 解析失败", spec));
                continue;
            }
        };
        let ptype: &'static str = match ptype {
            "channel" => "channel",
            "chat" => "chat",
            "user" => "user",
            _ => {
                skipped.push(format!("{}: 未知 peer 类型", spec));
                continue;
            }
        };
        let a = match ah_map.get(&(ptype, id)).copied() {
            Some(v) if v != 0 || ptype == "chat" => v,
            _ if ptype == "chat" => 0,
            _ => {
                skipped.push(format!("{}: 无 access_hash（会话已不可见）", spec));
                continue;
            }
        };
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("messages.getHistory").unwrap());
        if write_input_peer(&mut w, spec, a).is_err() {
            skipped.push(format!("{}: peer 写入失败", spec));
            continue;
        }
        w.int(0);
        w.int(0);
        w.int(0);
        w.int(limit);
        w.int(0);
        w.int(0);
        w.int(0);
        let raw = match conn.invoke(&w.build()) {
            Ok(v) => v,
            Err(e) => {
                skipped.push(format!("{}: {}", spec, e));
                continue;
            }
        };
        let msgs = match types::parse_messages_container(&raw) {
            Ok(v) => v,
            Err(e) => {
                skipped.push(format!("{}: 解析失败 {}", spec, e));
                continue;
            }
        };
        scanned += 1;
        let log = match read_peer_log(spec) {
            Ok(l) => l,
            Err(_) => continue,
        };
        for m in &msgs {
            if !log.contains_key(&m.real_id) && log_message(spec, m).is_ok() {
                healed_total += 1;
            }
        }
        let floor = msgs.iter().map(|m| m.real_id).min().unwrap_or(0);
        let cmp = compare_window(&log, &msgs, floor);
        let chat = nm_map.get(&(ptype, id)).cloned().unwrap_or_default();
        for e in cmp.revoked {
            revoked.push(Hit {
                peer: spec.clone(),
                chat: chat.clone(),
                real_id: e.real_id,
                from_id: e.from_id,
                date: format_ts(e.date),
                versions: e.versions,
                text: e.text.clone(),
                new_text: String::new(),
            });
        }
        for (e, cur) in cmp.edited {
            edited.push(Hit {
                peer: spec.clone(),
                chat: chat.clone(),
                real_id: e.real_id,
                from_id: e.from_id,
                date: format_ts(e.date),
                versions: e.versions,
                text: e.text.clone(),
                new_text: cur.text.clone(),
            });
        }
    }

    let hit_json = |h: &Hit| {
        format!(
            "{{\"peer\":\"{}\",\"chat\":\"{}\",\"real_id\":{},\"from_id\":{},\"date\":\"{}\",\"versions\":{},\"text\":\"{}\",\"new_text\":\"{}\"}}",
            json_escape(&h.peer),
            json_escape(&h.chat),
            h.real_id,
            h.from_id,
            h.date,
            h.versions,
            json_escape(&h.text),
            json_escape(&h.new_text)
        )
    };
    if as_json {
        println!(
            "{{\"peers_scanned\":{},\"healed\":{},\"revoked_count\":{},\"edited_count\":{},\"skipped\":[{}],\"revoked\":[{}],\"edited\":[{}]}}",
            scanned,
            healed_total,
            revoked.len(),
            edited.len(),
            skipped.iter().map(|s| format!("\"{}\"", json_escape(s))).collect::<Vec<_>>().join(","),
            revoked.iter().map(&hit_json).collect::<Vec<_>>().join(","),
            edited.iter().map(&hit_json).collect::<Vec<_>>().join(",")
        );
    } else {
        println!(
            "=== 全会话防撤回对照（扫了 {} 个有日志的会话，本次自愈补写 {} 条）===",
            scanned, healed_total
        );
        if revoked.is_empty() && edited.is_empty() {
            println!("无撤回、无编辑");
        }
        for h in &revoked {
            println!(
                "  [撤回] {} #{} {} from:{} {}",
                h.chat, h.real_id, h.date, h.from_id, h.text.replace('\n', " / ")
            );
        }
        for h in &edited {
            println!(
                "  [编辑] {} #{} {} from:{}",
                h.chat, h.real_id, h.date, h.from_id
            );
            println!("     原文: {}", h.text.replace('\n', " / "));
            println!("     现文: {}", h.new_text.replace('\n', " / "));
        }
        if !skipped.is_empty() {
            println!("（跳过 {} 个会话：{}）", skipped.len(), skipped.join("; "));
        }
    }
    Ok(())
}

/// events —— 查看 daemon 巡检自动发现的撤回/编辑事件。
pub fn cmd_events(peer_filter: Option<&str>, last: usize, as_json: bool) -> Result<(), String> {
    let mut evs = read_events();
    if let Some(p) = peer_filter {
        evs.retain(|e| e.peer == p || e.chat == p);
    }
    if last > 0 && evs.len() > last {
        evs = evs.split_off(evs.len() - last);
    }
    if as_json {
        println!(
            "{{\"count\":{},\"events\":[{}]}}",
            evs.len(),
            evs.iter()
                .map(|e| format!(
                    "{{\"ts\":\"{}\",\"event\":\"{}\",\"peer\":\"{}\",\"chat\":\"{}\",\"real_id\":{},\"from_id\":{},\"text\":\"{}\",\"new_text\":\"{}\"}}",
                    json_escape(&e.ts), json_escape(&e.event), json_escape(&e.peer), json_escape(&e.chat),
                    e.real_id, e.from_id, json_escape(&e.text), json_escape(&e.new_text)
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
    } else if evs.is_empty() {
        println!("没有撤回/编辑事件（daemon 巡检未发现，或还没跑起来）");
    } else {
        println!("=== 撤回/编辑事件（{} 条）===", evs.len());
        for e in &evs {
            let kind = if e.event == "revoked" { "撤回" } else { "编辑" };
            println!(
                "  [{}] {} {} #{} from:{}",
                kind, e.ts, e.chat, e.real_id, e.from_id
            );
            println!("     {}", e.text.replace('\n', " / "));
            if e.event == "edited" && !e.new_text.is_empty() {
                println!("     现文: {}", e.new_text.replace('\n', " / "));
            }
        }
    }
    Ok(())
}

/// 窗口对照结果（`revoke` 命令与 daemon 巡检共用同一判定实现）。
pub struct CompareResult<'a> {
    pub revoked: Vec<&'a LogEntry>,
    pub edited: Vec<(&'a LogEntry, &'a types::MessageItem)>,
}

/// 本地日志 vs 服务器窗口的对照判定（**单一实现**，revoke / daemon 巡检都走这里）。
/// 只判 `real_id >= window_floor` 的日志条目 —— 窗口外的条目无法区分
/// 「被撤回」与「自然滚出窗口」，一律不判。
pub fn compare_window<'a>(
    log: &'a std::collections::HashMap<u32, LogEntry>,
    msgs: &'a [types::MessageItem],
    window_floor: u32,
) -> CompareResult<'a> {
    let mut revoked: Vec<&LogEntry> = Vec::new();
    let mut edited: Vec<(&LogEntry, &types::MessageItem)> = Vec::new();
    for (id, entry) in log {
        if *id < window_floor {
            continue;
        }
        match msgs.iter().find(|m| m.real_id == *id) {
            None => revoked.push(entry),
            Some(cur) => {
                if cur.text.trim() != entry.text.trim() {
                    edited.push((entry, cur));
                }
            }
        }
    }
    revoked.sort_by_key(|e| std::cmp::Reverse(e.real_id));
    edited.sort_by_key(|(e, _)| std::cmp::Reverse(e.real_id));
    CompareResult { revoked, edited }
}

pub fn cmd_revoke(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    limit: i32,
    all_peers: bool,
    as_json: bool,
) -> Result<(), String> {
    if all_peers {
        return cmd_revoke_all(conn, limit, as_json);
    }
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    // ① 服务器现状（最近 limit 条）
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, &spec, access_hash)?;
    w.int(0); w.int(0); w.int(0); w.int(limit);
    w.int(0); w.int(0); w.int(0);
    let raw = conn.invoke(&w.build())?;
    let msgs = types::parse_messages_container(&raw)?;
    let names = name_map_from_container(&raw);
    let window_floor = msgs.iter().map(|m| m.real_id).min().unwrap_or(0);

    // ② 本地日志（按 real_id 聚合，最后版本生效）
    let log = read_peer_log(&spec)?;

    // ③ 自愈：窗口内有、日志没有 → 补写（下次对照才有基线）
    let mut healed = 0usize;
    for m in &msgs {
        if !log.contains_key(&m.real_id) {
            if log_message(&spec, m).is_ok() {
                healed += 1;
            }
        }
    }

    // ④ 对照：走公共判定（revoke 命令与 daemon 巡检同一实现）
    let cmp = compare_window(&log, &msgs, window_floor);
    let revoked = cmp.revoked;
    let edited = cmp.edited;

    // ⑤ 输出
    if as_json {
        println!(
            "{{\"peer\":\"{}\",\"window_floor\":{},\"log_entries\":{},\"healed\":{},\"revoked_count\":{},\"edited_count\":{},\"revoked\":[{}],\"edited\":[{}]}}",
            spec,
            window_floor,
            log.len(),
            healed,
            revoked.len(),
            edited.len(),
            revoked
                .iter()
                .map(|e| format!(
                    "{{\"real_id\":{},\"date\":\"{}\",\"from_id\":{},\"versions\":{},\"text\":\"{}\"}}",
                    e.real_id, format_ts(e.date), e.from_id, e.versions, json_escape(&e.text)
                ))
                .collect::<Vec<_>>()
                .join(","),
            edited
                .iter()
                .map(|(e, cur)| format!(
                    "{{\"real_id\":{},\"from_id\":{},\"versions\":{},\"old_text\":\"{}\",\"new_text\":\"{}\"}}",
                    e.real_id, e.from_id, e.versions, json_escape(&e.text), json_escape(&cur.text)
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
    } else {
        println!(
            "=== 防撤回对照 {}（本地日志 {} 条 / 服务器最近 {} 条）===",
            spec,
            log.len(),
            msgs.len()
        );
        println!(
            "对照窗口：real_id >= {}（窗口外的日志条目不判，无法区分撤回与老化）；本次自愈补写 {} 条",
            window_floor, healed
        );
        if revoked.is_empty() && edited.is_empty() {
            println!("无撤回、无编辑（对照范围内）");
        }
        if !revoked.is_empty() {
            println!("已撤回 {} 条（内容来自本地缓存，服务器已不可见）：", revoked.len());
            for e in &revoked {
                let edited_note = if e.versions > 1 {
                    format!("，曾改过 {} 次", e.versions - 1)
                } else {
                    String::new()
                };
                println!(
                    "  [{}] {} from:{}{}  {}",
                    e.real_id,
                    format_ts(e.date),
                    human_from_id(&names, e.from_id),
                    edited_note,
                    e.text.replace('\n', " / ")
                );
            }
        }
        if !edited.is_empty() {
            println!("已编辑 {} 条（原文来自本地缓存）：", edited.len());
            for (e, cur) in &edited {
                println!("  [{}] from:{}", e.real_id, human_from_id(&names, e.from_id));
                println!("    原文: {}", e.text.replace('\n', " / "));
                println!("    现文: {}", cur.text.replace('\n', " / "));
            }
        }
        println!("（边界：日志里没有的消息撤回后无法恢复 —— 服务器不留内容）");
    }
    Ok(())
}

