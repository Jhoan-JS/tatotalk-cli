use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 2. history
// ---------------------------------------------------------------------------
pub fn fetch_history_json(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    limit: i32,
    offset_id: i32,
    from_id: Option<u32>,
    since: Option<u32>,
    until: Option<u32>,
) -> Result<String, String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, &spec, access_hash)?;
    w.int(offset_id);
    w.int(0); // offset_date
    w.int(0); // add_offset
    w.int(limit);
    w.int(0); // max_id
    w.int(0); // min_id
    w.int(0); // hash

    let raw = conn.invoke(&w.build())?;
    let mut msgs = types::parse_messages_container(&raw)?;
    let names = name_map_from_container(&raw);

    if let Some(want) = from_id {
        msgs.retain(|m| m.from_id == want);
    }
    if let Some(s) = since {
        msgs.retain(|m| m.date_unix >= s);
    }
    if let Some(u) = until {
        msgs.retain(|m| m.date_unix <= u);
    }

    let mut out = String::from("[\n");
    for (i, m) in msgs.iter().enumerate() {
        let comma = if i + 1 < msgs.len() { "," } else { "" };
        let media_json = if m.media.is_empty() {
            "null".to_string()
        } else {
            format!("\"{}\"", json_escape(&m.media))
        };
        let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
        out.push_str(&format!(
            "  {{\n    \"id\": {},\n    \"real_id\": {},\n    \"date\": \"{}\",\n    \"peer\": \"{}_{}\",\n    \"from_id\": {},\n    \"from_name\": \"{}\",\n    \"reply_to\": {},\n    \"fwd_from\": {},\n    \"text\": \"{}\",\n    \"media\": {}\n  }}{}\n",
            m.id, m.real_id, format_ts(m.date_unix), m.peer.ptype, m.peer.id,
            m.from_id, json_escape(from_name), reply_json(m), fwd_json(m), json_escape(&m.text), media_json, comma
        ));
    }
    out.push(']');
    Ok(out)
}

pub fn cmd_history(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    limit: i32,
    offset_id: i32,
    from_id: Option<u32>,
    since: Option<u32>,
    until: Option<u32>,
    as_json: bool,
) -> Result<(), String> {
    if as_json {
        let s = fetch_history_json(conn, peer_arg, limit, offset_id, from_id, since, until)?;
        println!("{}", s);
        return Ok(());
    }
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, &spec, access_hash)?;
    w.int(offset_id);
    w.int(0); // offset_date
    w.int(0); // add_offset
    w.int(limit);
    w.int(0); // max_id
    w.int(0); // min_id
    w.int(0); // hash

    let raw = conn.invoke(&w.build())?;
    let mut msgs = types::parse_messages_container(&raw)?;
    let names = name_map_from_container(&raw);

    // 2026-11-14: --from 过滤（from_id 是消息实际发送者，群聊里验证可靠）
    // 翻页提示要用**过滤前**的最老一条 —— 过滤后最老的 real_id 会跳过被滤掉的消息段
    let oldest_any = msgs.last().map(|m| m.real_id);
    if let Some(want) = from_id {
        msgs.retain(|m| m.from_id == want);
    }
    // 日期过滤（客户端侧；--since/--unix 由 main.rs 解析好传进来）
    if let Some(s) = since {
        msgs.retain(|m| m.date_unix >= s);
    }
    if let Some(u) = until {
        msgs.retain(|m| m.date_unix <= u);
    }

    if as_json {
        println!("[");
        for (i, m) in msgs.iter().enumerate() {
            let comma = if i + 1 < msgs.len() { "," } else { "" };
            let media_json = if m.media.is_empty() {
                "null".to_string()
            } else {
                format!("\"{}\"", json_escape(&m.media))
            };
            let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
            println!(
                "  {{\n    \"id\": {},\n    \"real_id\": {},\n    \"date\": \"{}\",\n    \"peer\": \"{}_{}\",\n    \"from_id\": {},\n    \"from_name\": \"{}\",\n    \"reply_to\": {},\n    \"fwd_from\": {},\n    \"text\": \"{}\",\n    \"media\": {}\n  }}{}",
                m.id, m.real_id, format_ts(m.date_unix), m.peer.ptype, m.peer.id,
                m.from_id, json_escape(from_name), reply_json(m), fwd_json(m), json_escape(&m.text), media_json, comma
            );
        }
        println!("]");
    } else {
        println!("=== {} message(s) in {} ===", msgs.len(), spec);
        if let Some(oldest) = oldest_any {
            println!("(翻页：加 --offset-id {} 可继续往前读)", oldest);
        }
        println!();
        for m in &msgs {
            println!(
                "[{}] {}  {}_{}  from:{}{}{}",
                m.real_id,
                format_ts(m.date_unix),
                m.peer.ptype,
                m.peer.id,
                human_from_id(&names, m.from_id),
                reply_disp(m),
                fwd_disp(m)
            );
            println!("    {}", display_text(m).replace('\n', "\n    "));
            println!();
        }
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 10b. boss —— 跨所有会话拉取最近发言（需求汇总专用；--from 省略 = 所有人）
// ---------------------------------------------------------------------------
/// 一次性拉最近 N 个会话的最近 M 条消息，按时间倒序输出。
/// 默认只看最近 `--days` 天（0 = 不限）。
///
/// `--from` 为可选：省略时不过滤发送者，返回会话里全部发言（带 `from_id`/`from_name`）。
///
/// 典型用法：
///   tatotalk digest --days 2
///   tatotalk digest --from 10000001 --days 2
/// 返回会话的展示顺序：最新命中的会话在前，命中列表本身保持时间倒序。
/// 文本输出按这个顺序二次遍历，避免全局时间排序把同一个群拆成多个段落。
pub(super) fn digest_group_order(hits: &[(u32, String, String, types::MessageItem)]) -> Vec<(u32, String)> {
    let mut groups: Vec<(u32, String)> = Vec::new();
    for (peer_id, name, _, _) in hits {
        if !groups.iter().any(|(id, _)| id == peer_id) {
            groups.push((*peer_id, name.clone()));
        }
    }
    groups
}

/// digest 增量水位的状态文件：<data_dir>/<digest_state_filename>（{"<from_id>": <unix_ts>}）。
fn digest_watermark_path() -> Option<std::path::PathBuf> {
    crate::config::data_dir().map(|p| p.join(&crate::config::profile().digest_state_filename))
}

fn read_digest_watermark(from_id: u32) -> Option<u32> {
    let path = digest_watermark_path()?;
    let content = fs::read_to_string(path).ok()?;
    let pat = format!("\"{}\":", from_id);
    let start = content.find(&pat)? + pat.len();
    let rest = &content[start..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn write_digest_watermark(from_id: u32, ts: u32) -> Result<(), String> {
    let path = digest_watermark_path().ok_or("无法定位数据目录（请设置 TATOTALK_HOME）")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {}", e))?;
    }
    let mut map: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    if let Ok(content) = fs::read_to_string(&path) {
        for kv in content
            .trim_matches(|c: char| c.is_whitespace() || c == '{' || c == '}')
            .split(',')
        {
            if let Some((k, v)) = kv.split_once(':') {
                let k2 = k.trim().trim_matches('"');
                if let (Ok(k), Ok(v)) = (k2.parse::<u32>(), v.trim().parse::<u32>()) {
                    map.insert(k, v);
                }
            }
        }
    }
    map.insert(from_id, ts);
    let body = format!(
        "{{{}}}\n",
        map.iter()
            .map(|(k, v)| format!("\"{}\":{}", k, v))
            .collect::<Vec<_>>()
            .join(",")
    );
    fs::write(&path, body).map_err(|e| format!("写水位失败: {}", e))
}

pub fn cmd_digest(
    conn: &mut PotatoConnection,
    from_id: u32,
    days: i64,
    per_chat: i32,
    max_chats: i32,
    chat_arg: Option<&str>,
    proxy_override: Option<&str>,
    since_last: bool,
    since_ts: Option<u32>,
    as_json: bool,
) -> Result<(), String> {
    // 1. 先拿会话列表（含名字）
    let draw = conn.invoke(&build_get_dialogs_req(if max_chats > 0 { max_chats } else { 100 }))?;
    let (mut items, entities) = types::parse_dialogs_full(&draw)?;
    if let Some(chat) = chat_arg {
        let (chat_spec, _) = resolve_or_name(conn, chat)?;
        let (chat_type, chat_id) = chat_spec
            .split_once('_')
            .and_then(|(kind, id)| id.parse::<u32>().ok().map(|id| (kind, id)))
            .ok_or_else(|| format!("--chat 解析结果无效: {}", chat_spec))?;
        items.retain(|d| d.ptype == chat_type && d.peer_id == chat_id);
        if items.is_empty() {
            return Err(format!("--chat '{}' 不在当前会话列表中", chat));
        }
    } else if max_chats > 0 && items.len() > max_chats as usize {
        items.truncate(max_chats as usize);
    }

    // 名字 + access_hash 一次建好（避免每个会话都重拉 getDialogs —— 之前的 45s 就是这儿）
    let lookup: std::collections::HashMap<(&str, u32), &str> = entities
        .iter()
        .map(|e| ((e.ptype, e.id), e.name.as_str()))
        .collect();
    let ah_map: std::collections::HashMap<(&str, u32), u64> = entities
        .iter()
        .map(|e| ((e.ptype, e.id), e.access_hash))
        .collect();

    // 2. 每个会话拉最近 per_chat 条
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let cutoff = if days > 0 { now - days * 86400 } else { 0 };
    // --since-last：增量水位，只给上次跑之后的新消息。
    // 水位 = max(上次水位, --days 窗口)；裕量 60s 允许少量重复但不漏。
    // --since-ts：无状态窗口（由外部脚本自己管水位，不读不写状态文件）。
    let mut cutoff = cutoff;
    if let Some(ts) = since_ts {
        let ts = ts as i64;
        if ts > cutoff {
            cutoff = ts;
        }
    }
    if since_last {
        if let Some(wm) = read_digest_watermark(from_id) {
            let wm = wm as i64;
            if wm > cutoff {
                cutoff = wm;
            }
        }
    }

    // 3. 分片并发拉取（单连接串行 = 16s，4 条连接 ~4s）
    //    每条连接独立走 obfuscated2 握手 + 复用同一 auth_key。
    let targets: Vec<(String, String, u64)> = items
        .iter()
        .map(|d| {
            let name = lookup.get(&(d.ptype, d.peer_id)).copied().unwrap_or("").to_string();
            let ah = ah_map.get(&(d.ptype, d.peer_id)).copied().unwrap_or(0);
            (format!("{}_{}", d.ptype, d.peer_id), name, ah)
        })
        .collect();

    let scanned = targets.len();
    let nconn = if targets.len() >= 16 { 5 } else { 2 };
    let chunk = (targets.len() + nconn - 1) / nconn;
    let mut hits: Vec<(u32, String, String, types::MessageItem)> = Vec::new();

    std::thread::scope(|sc| {
        let mut handles = Vec::new();
        for (idx, part) in targets.chunks(chunk.max(1)).enumerate() {
            let proxy = std::env::var("TATOTALK_PROXY")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| std::env::var("POTATO_PROXY").ok().filter(|v| !v.trim().is_empty()));
            handles.push(sc.spawn(move || -> Vec<(u32, String, String, types::MessageItem)> {
                let mut out: Vec<(u32, String, String, types::MessageItem)> = Vec::new();
                // 优先用主连接的 proxy 参数。
                let eff_proxy: Option<String> = match proxy_override {
                    Some(p) => Some(p.to_string()),
                    None => proxy.clone(),
                };
                match PotatoConnection::new(eff_proxy.as_deref(), 30) {
                    Ok(mut c2) => {
                        for (spec, name, ah) in part {
                            let peer_id: u32 = spec
                                .rsplit_once('_')
                                .and_then(|(_, id)| id.parse().ok())
                                .unwrap_or(0);
                            let mut w2 = TLWriter::new();
                            w2.ctor(schema::find_ctor("messages.getHistory").unwrap());
                            if write_input_peer(&mut w2, spec, *ah).is_err() {
                                continue;
                            }
                            w2.int(0);
                            w2.int(0);
                            w2.int(0);
                            w2.int(per_chat);
                            w2.int(0);
                            w2.int(0);
                            w2.int(0);
                            let raw = match c2.invoke(&w2.build()) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            let msgs = match types::parse_messages_container(&raw) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            let names = name_map_from_container(&raw);
                            for m in msgs {
                                // from_id=0（省略 --from）= 不过滤发送者
                                if from_id != 0 && m.from_id != from_id {
                                    continue;
                                }
                                if cutoff > 0 && (m.date_unix as i64) < cutoff {
                                    continue;
                                }
                                let from_name =
                                    name_of(&names, "user", m.from_id).unwrap_or("").to_string();
                                out.push((peer_id, name.clone(), from_name, m));
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "digest: 一条并发连接建立失败，{} 个会话被跳过: {}",
                            part.len(),
                            e.lines().next().unwrap_or("未知错误")
                        );
                    }
                }
                out
            }));
            let _ = idx;
        }
        for h in handles {
            if let Ok(v) = h.join() {
                hits.extend(v);
            }
        }
    });

    hits.sort_by(|a, b| b.3.date_unix.cmp(&a.3.date_unix));

    // 增量模式：扫描完成后推进水位（now - 60s 裕量，宁可少量重复不漏消息）
    if since_last {
        let _ = write_digest_watermark(from_id, (now - 60).max(0) as u32);
    }

    if as_json {
        println!("[");
        for (i, (peer_id, name, from_name, m)) in hits.iter().enumerate() {
            let comma = if i + 1 < hits.len() { "," } else { "" };
            let media_json = if m.media.is_empty() {
                "null".to_string()
            } else {
                format!("\"{}\"", json_escape(&m.media))
            };
            println!(
                "  {{\"chat\":\"{}\",\"chat_spec\":\"{}_{}\",\"peer_id\":{},\"from_id\":{},\"from_name\":\"{}\",\"real_id\":{},\"date\":\"{}\",\"text\":\"{}\",\"media\":{}}}{}",
                json_escape(name),
                m.peer.ptype,
                peer_id,
                peer_id,
                m.from_id,
                json_escape(from_name),
                m.real_id,
                format_ts(m.date_unix),
                json_escape(&m.text),
                media_json,
                comma
            );
        }
        println!("]");
    } else {
        if from_id == 0 {
            println!(
                "=== 全部发言 {} 条（扫了 {} 个会话；发送者见 from_name(from_id)）===",
                hits.len(),
                scanned
            );
        } else {
            println!(
                "=== 来自 {} 的消息 {} 条（扫了 {} 个会话）===",
                from_id,
                hits.len(),
                scanned
            );
        }
        for (peer_id, name) in digest_group_order(&hits) {
            println!();
            println!("【{}】", name);
            for (_, _, from_name, m) in hits.iter().filter(|(id, _, _, _)| *id == peer_id) {
                let who = if from_name.is_empty() {
                    format!("user {}", m.from_id)
                } else {
                    format!("{}({})", from_name, m.from_id)
                };
                println!(
                    "  [{}] {} {} {}",
                    m.real_id,
                    format_ts(m.date_unix),
                    who,
                    display_text(m).replace('\n', " / ")
                );
            }
        }
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 10c. get —— 单条消息获取
// ---------------------------------------------------------------------------
/// 取单条消息（real_id 精确命中）。已删除/不存在返回 None。
/// getHistory 语义：offset_id 非零时只返回 id < offset_id 的消息，
/// 所以 offset_id = real_id + 1、limit = 1 恰好命中这一条；
/// 若消息已删除，会返回更低一条的邻居 → real_id 对不上 → 判不存在。
pub(super) fn fetch_single_message(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    msg_id: i32,
) -> Result<Option<(types::MessageItem, NameMap)>, String> {
    let offset = if msg_id >= i32::MAX { i32::MAX } else { msg_id + 1 };
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getHistory").unwrap());
    write_input_peer(&mut w, spec, access_hash)?;
    w.int(offset);
    w.int(0); // offset_date
    w.int(0); // add_offset
    w.int(1); // limit
    w.int(0); w.int(0); w.int(0);
    let raw = conn.invoke(&w.build())?;
    let names = name_map_from_container(&raw);
    let msgs = types::parse_messages_container(&raw)?;
    Ok(msgs.into_iter().find(|m| m.real_id == msg_id as u32).map(|m| (m, names)))
}

pub fn cmd_get(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    msg_id: i32,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;
    let found = fetch_single_message(conn, &spec, access_hash, msg_id)?;
    let (m, names) = found
        .ok_or_else(|| format!("消息 #{} 不存在或已删除（{}）", msg_id, spec))?;
    if as_json {
        let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
        let media_json = if m.media.is_empty() {
            "null".to_string()
        } else {
            format!("\"{}\"", json_escape(&m.media))
        };
        println!(
            "{{\"peer\":\"{}\",\"real_id\":{},\"id\":{},\"date\":\"{}\",\"from_id\":{},\"from_name\":\"{}\",\"reply_to\":{},\"fwd_from\":{},\"text\":\"{}\",\"media\":{}}}",
            spec, m.real_id, m.id, format_ts(m.date_unix), m.from_id,
            json_escape(from_name), reply_json(&m), fwd_json(&m), json_escape(&m.text), media_json
        );
    } else {
        println!("=== 消息 #{} @ {} ===", msg_id, spec);
        println!("  date : {}", format_ts(m.date_unix));
        println!("  from : {}{}{}", human_from_id(&names, m.from_id), reply_disp(&m), fwd_disp(&m));
        println!("  media: {}", if m.media.is_empty() { "-".to_string() } else { m.media.clone() });
        println!("  text : {}", m.text.replace('\n', "\n         "));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 10d. export —— 自动翻页导出会话历史到文件
// ---------------------------------------------------------------------------
pub fn cmd_export(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    out_path: &str,
    fmt: &str,
    max: i32,
    since: Option<u32>,
    until: Option<u32>,
    from_id: Option<u32>,
    as_json: bool,
) -> Result<(), String> {
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;
    let ptype = spec.split_once('_').map(|(t, _)| t).unwrap_or("user");
    let pid = spec.rsplit_once('_').and_then(|(_, i)| i.parse::<u32>().ok()).unwrap_or(0);

    let max = if max <= 0 { 5000usize } else { max as usize };
    let batch = 200;
    let mut all: Vec<types::MessageItem> = Vec::new();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut names: NameMap = NameMap::new();
    let mut offset_id = 0i32;
    let mut pages = 0u32;
    loop {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("messages.getHistory").unwrap());
        write_input_peer(&mut w, &spec, access_hash)?;
        w.int(offset_id);
        w.int(0); w.int(0); w.int(batch); w.int(0); w.int(0); w.int(0);
        let raw = conn.invoke(&w.build())?;
        for (k, v) in name_map_from_container(&raw) {
            names.insert(k, v);
        }
        let msgs = types::parse_messages_container(&raw)?;
        if msgs.is_empty() {
            break;
        }
        pages += 1;
        // 兜底翻页上限：max 失效或服务端不游标时，防止无限翻页。
        // 2026-11-19 修：以前写死 200 页（4 万条），--max 100000 时先撞页数上限。
        // 现在页数上限随 max 走：max/200 + 8，下限仍 200 页。
        let page_cap = ((max as usize) / batch.max(1) as usize + 8).max(200);
        if pages >= page_cap as u32 {
            break;
        }
        // 2026-11-18 修：以前这里拿「最老消息的 id」和 since 的 unix 时间戳比，
        // id(几百/几百万) 恒小于时间戳(17 亿) → 第一页就 break，--days 永远只能导一页。
        let oldest_id = msgs.last().map(|m| m.real_id).unwrap_or(0);
        let oldest_date = msgs.last().map(|m| m.date_unix).unwrap_or(0);
        let mut any_new = false;
        for m in msgs {
            // 2026-11-19 修：any_new 以前只在「通过 --from 过滤」时才置位 ——
            // 如果第一页（最近 200 条）里没有目标用户的消息，分页立刻断掉，
            // 更早的消息全部漏掉。现在 any_new 只看「这页有没有新进展」，
            // --from 过滤不影响翻页决策。
            if seen.insert(m.real_id) {
                any_new = true;
                if let Some(f) = from_id {
                    if m.from_id != f {
                        continue;
                    }
                }
                all.push(m);
            }
        }
        // 2026-11-18 修：`all.len() >= max` 永远不成立（all 是累积量，一页就 200 条，
        // max<200 时永远达不到）→ --max 完全失效，--max 0 反而导出全部。
        // 现在：① 累积超 max 就停；② 再按 real_id 升序截断到恰好 max 条。
        if !any_new || all.len() >= max as usize {
            break;
        }
        // 已翻过 since 下限（更早的全在范围外）就提前停 —— 比对的是**消息日期**
        if let Some(s) = since {
            if (oldest_date as i64) < s as i64 {
                break;
            }
        }
        offset_id = oldest_id as i32;
        if offset_id <= 0 {
            break;
        }
    }
    if let Some(s) = since { all.retain(|m| m.date_unix >= s); }
    if let Some(u) = until { all.retain(|m| m.date_unix <= u); }
    all.sort_by_key(|m| m.date_unix);
    // --max 是「导出条数上限」：取**最新**的 max 条（按时间倒序取，再排回正序）。
    if max > 0 && all.len() > max as usize {
        let keep_from = all.len() - max as usize;
        all.drain(0..keep_from);
    }

    let chat_name = name_of(&names, ptype, pid).map(|x| x.to_string()).unwrap_or_default();
    let first = all.first().map(|m| format_ts(m.date_unix)).unwrap_or_default();
    let last = all.last().map(|m| format_ts(m.date_unix)).unwrap_or_default();

    let mut body = String::new();
    match fmt {
        "json" => {
            body.push_str("[\n");
            for (i, m) in all.iter().enumerate() {
                let comma = if i + 1 < all.len() { "," } else { "" };
                let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
                let media_json = if m.media.is_empty() {
                    "null".to_string()
                } else {
                    format!("\"{}\"", json_escape(&m.media))
                };
                body.push_str(&format!(
                    "  {{\"peer\":\"{}\",\"chat_name\":\"{}\",\"real_id\":{},\"date\":\"{}\",\"from_id\":{},\"from_name\":\"{}\",\"reply_to\":{},\"text\":\"{}\",\"media\":{}}}{}\n",
                    spec, json_escape(&chat_name), m.real_id, format_ts(m.date_unix),
                    m.from_id, json_escape(from_name), reply_json(m), json_escape(&m.text), media_json, comma
                ));
            }
            body.push_str("]\n");
        }
        // JSONL：一行一条，AI/管道逐行消费（jq、python readline），无需整体解析
        "jsonl" => {
            for m in &all {
                let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
                let media_json = if m.media.is_empty() {
                    "null".to_string()
                } else {
                    format!("\"{}\"", json_escape(&m.media))
                };
                body.push_str(&format!(
                    "{{\"peer\":\"{}\",\"chat_name\":\"{}\",\"real_id\":{},\"date\":\"{}\",\"from_id\":{},\"from_name\":\"{}\",\"reply_to\":{},\"text\":\"{}\",\"media\":{}}}\n",
                    spec, json_escape(&chat_name), m.real_id, format_ts(m.date_unix),
                    m.from_id, json_escape(from_name), reply_json(m), json_escape(&m.text), media_json
                ));
            }
        }
        "md" => {
            body.push_str(&format!(
                "# Potato 导出 {}「{}」\n\n- 范围：{} ~ {}\n- 条数：{}\n\n",
                spec, chat_name, first, last, all.len()
            ));
            for m in &all {
                body.push_str(&format!(
                    "### #{} {} from:{}{}\n\n{}\n\n",
                    m.real_id,
                    format_ts(m.date_unix),
                    human_from_id(&names, m.from_id),
                    reply_disp(m),
                    display_text(m)
                ));
            }
        }
        _ => {
            body.push_str(&format!(
                "=== 导出 {} 「{}」 ===\n时间范围: {} ~ {}\n消息数: {}\n\n",
                spec, chat_name, first, last, all.len()
            ));
            for m in &all {
                body.push_str(&format!(
                    "[{}] {} from:{}{}\n    {}\n\n",
                    m.real_id,
                    format_ts(m.date_unix),
                    human_from_id(&names, m.from_id),
                    reply_disp(m),
                    display_text(m).replace('\n', "\n    ")
                ));
            }
        }
    }
    fs::write(out_path, body.as_bytes()).map_err(|e| format!("写出 '{}' 失败: {}", out_path, e))?;

    if as_json {
        println!(
            "{{\"status\":\"exported\",\"peer\":\"{}\",\"chat_name\":\"{}\",\"count\":{},\"range\":\"{} ~ {}\",\"out\":\"{}\"}}",
            spec, json_escape(&chat_name), all.len(), first, last, json_escape(out_path)
        );
    } else {
        println!("已导出 {} 条（{} ~ {}）→ {}", all.len(), first, last, out_path);
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 13. search — 在指定会话内搜索消息关键字
// ---------------------------------------------------------------------------
pub fn cmd_search(
    conn: &mut PotatoConnection,
    peer_arg: Option<&str>,
    query: &str,
    limit: i32,
    from_arg: Option<&str>,
    offset_id: i32,
    as_json: bool,
) -> Result<(), String> {
    // 给了 --peer 就在该会话里搜（messages.search）；
    // 没给就走全局搜索（messages.searchGlobal#9E3CACB0）。
    //
    // messages.search 的 from_id 由 flags bit0 控制，位置在 q 之后、filter 之前。
    // 本地过滤用：服务端不支持 from_id，这里在拿到结果后自己筛（作用域要活到解析之后）
    // 2026-11-19 改：--from 的解析提前到两个分支之前 —— 以前全局搜索（不给 --peer）
    // 时 --from 被**静默忽略**，用户以为过滤了其实没有。
    let mut from_uid: Option<u32> = None;
    if let Some(f) = from_arg {
        let (fspec, _) = resolve_or_name(conn, f)?;
        let id_part = fspec.rsplit('_').next().unwrap_or("");
        from_uid = Some(id_part.parse::<u32>().map_err(|_| {
            format!("--from 需要能唯一确定一个用户，解析到 '{}' 无法取数字 id", fspec)
        })?);
    }
    let (raw, scope) = match peer_arg {
        Some(p) => {
            let (spec, access_hash) = resolve_or_name(conn, p)?;
            // 服务端忽略 messages.search 的 from_id（带不同 from_id 返回相同结果），
            // 所以请求里不带 from_id，取到结果后本地按 from_id 过滤，
            // 并多要一些（limit*4）以抵消过滤损失。
            let fetch_limit = if from_uid.is_some() {
                // 2026-11-19 修：以前写 (limit*4).clamp(limit, 100) —— clamp 的
                // min>max 时会 panic（main 允许 --limit 到 1000，传 200 直接崩）。
                // 现在语义不变（多取 4 倍抵消本地过滤损失）但不再 panic。
                (limit.saturating_mul(4)).min(100).max(limit)
            } else {
                limit
            };

            let mut w = TLWriter::new();
            w.ctor(schema::find_ctor("messages.search").unwrap());
            w.int(0);                       // flags（不带 from_id）
            write_input_peer(&mut w, &spec, access_hash)?;
            w.string(query);                // q
            w.ctor(0x57E2F66C);             // inputMessagesFilterEmpty#57E2F66C
            w.int(0);                       // min_date
            w.int(0);                       // max_date
            w.int(offset_id);               // offset_id（2026-11-19：支持 --offset-id 往前翻页）
            w.int(0);                       // add_offset
            w.int(fetch_limit);             // limit
            w.int(0);                       // max_id
            w.int(0);                       // min_id
            let scope = match (&from_arg, from_uid) {
                (Some(f), Some(uid)) => format!("{} 中 {} 发的（uid {}，本地过滤）", spec, f, uid),
                _ => spec,
            };
            (conn.invoke(&w.build())?, scope)
        }
        None => {
            // messages.searchGlobal#9E3CACB0: q:string | offset_date:int
            //                                | offset_peer:InputPeer | offset_id:int | limit:int
            let mut w = TLWriter::new();
            w.ctor(schema::find_ctor("messages.searchGlobal").unwrap());
            w.string(query);
            w.int(0);                       // offset_date
            w.ctor(0x7DA07EC9);             // offset_peer = inputPeerSelf
            w.int(offset_id);               // offset_id（2026-11-19：支持 --offset-id 往前翻页）
            w.int(limit);                   // limit
            let scope = if from_uid.is_some() {
                format!("全部会话（{} 发的，本地过滤）", from_arg.unwrap_or(""))
            } else {
                "全部会话".to_string()
            };
            (conn.invoke(&w.build())?, scope)
        }
    };

    let mut msgs = types::parse_messages_container(&raw)?;
    let names = name_map_from_container(&raw);

    // 本地过滤（服务端不认 from_id）：截断到调用方要的条数
    if let Some(uid) = from_uid {
        msgs.retain(|m| m.from_id == uid);
        msgs.truncate(limit.max(1) as usize);
    }

    if as_json {
        println!("[");
        for (i, m) in msgs.iter().enumerate() {
            let comma = if i + 1 < msgs.len() { "," } else { "" };
            let media_json = if m.media.is_empty() {
                "null".to_string()
            } else {
                format!("\"{}\"", json_escape(&m.media))
            };
            let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
            let chat_name = name_of(&names, m.peer.ptype, m.peer.id).unwrap_or("");
            println!(
                "  {{\"real_id\":{},\"date\":\"{}\",\"peer\":\"{}_{}\",\"chat_name\":\"{}\",\"from_id\":{},\"from_name\":\"{}\",\"reply_to\":{},\"fwd_from\":{},\"text\":\"{}\",\"media\":{}}}{}",
                m.real_id, format_ts(m.date_unix), m.peer.ptype, m.peer.id,
                json_escape(chat_name), m.from_id, json_escape(from_name),
                reply_json(m), fwd_json(m), json_escape(&m.text), media_json, comma
            );
        }
        println!("]");
    } else {
        println!("=== 在 {} 中搜索 {:?} —— 命中 {} 条 ===", scope, query, msgs.len());
        if msgs.is_empty() {
            println!("  （无匹配消息）");
        }
        for m in &msgs {
            let chat_disp = match name_of(&names, m.peer.ptype, m.peer.id) {
                Some(n) => format!("{}_{}「{}」", m.peer.ptype, m.peer.id, n),
                None => format!("{}_{}", m.peer.ptype, m.peer.id),
            };
            println!("[{}] {}  {}  from:{}{}{}", m.real_id, format_ts(m.date_unix),
                     chat_disp, human_from_id(&names, m.from_id), reply_disp(m), fwd_disp(m));
            println!("    {}", display_text(m).replace('\n', "\n    "));
            println!();
        }
        if let Some(oldest) = msgs.last() {
            println!("(继续往前搜：加 --offset-id {})", oldest.real_id);
        }
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 7x. cgm —— channels.getMessages 诊断命令（取消息原始对象，验证 ah 是否脱敏）
// ---------------------------------------------------------------------------
pub fn cmd_cgm(
    conn: &mut PotatoConnection,
    channel_id: u32,
    channel_ah: u64,
    ids: &[i32],
) -> Result<(), String> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("channels.getMessages").unwrap());
    // InputChannel：ctor | id:int | access_hash:long
    w.ctor(0xAFEB712E);
    w.int(channel_id as i32);
    w.ulong(channel_ah);
    // Vector<int>
    w.ctor(types::C_VECTOR);
    w.int(ids.len() as i32);
    for id in ids {
        w.int(*id);
    }
    let raw = conn.invoke(&w.build())?;
    if raw.len() < 4 {
        return Err(format!("channels.getMessages 响应过短（{} 字节）", raw.len()));
    }
    println!("resp {} bytes, ctor=0x{:08X}", raw.len(),
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]));
    // dump 前 200 字节十六进制
    for chunk_start in (0..raw.len().min(400)).step_by(16) {
        let end = (chunk_start + 16).min(raw.len());
        let hexs: String = raw[chunk_start..end].iter().map(|b| format!("{:02x} ", b)).collect();
        println!("  {:04x}  {}", chunk_start, hexs);
    }
    Ok(())
}

