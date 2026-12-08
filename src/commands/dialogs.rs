use crate::schema;
use crate::tl::{TLReader, TLWriter};
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 8a. members —— 群成员列表（channels.getParticipants）
// ---------------------------------------------------------------------------
pub fn cmd_members(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    limit: i32,
    as_json: bool,
) -> Result<(), String> {
    let (spec, ah) = resolve_or_name(conn, peer_arg)?;
    if spec == "self" || spec.starts_with("user_") {
        return Err(format!("'{}' 是私聊，没有成员列表", peer_arg));
    }
    let chat_id: i64 = spec
        .rsplit('_')
        .next()
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or_else(|| format!("无法从 '{}' 解析出 id", spec))?;

    if spec.starts_with("chat_") {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("messages.getFullChat").unwrap());
        w.int(chat_id as i32);
        let raw = conn.invoke(&w.build())?;
        if raw.len() >= 4
            && u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) == 0x2144CA19
        {
            return Err(format!("取成员列表失败: {}", types::rpc_error_message(&raw)));
        }
        let users = parse_user_dict(&raw);
        let count = users.len();
        let ret = count.min(limit as usize);
        if as_json {
            println!("{{\"total\":{},\"returned\":{},\"members\":[", count, ret);
            for (i, (uid, uname)) in users.iter().take(limit as usize).enumerate() {
                let comma = if i + 1 < ret { "," } else { "" };
                println!(
                    "  {{\"user_id\":{},\"name\":\"{}\"}}{}",
                    uid, json_escape(uname), comma
                );
            }
            println!("]}}");
        } else {
            println!("=== {} 成员（总数 {}，本次返回 {}）===", peer_arg, count, ret);
            for (uid, uname) in users.iter().take(limit as usize) {
                println!("  {:<11} {}", uid, uname);
            }
        }
        return Ok(());
    }

    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("channels.getParticipants").unwrap());
    // InputChannel#AFEB712E = ctor(4) + channel_id:int(4) + access_hash:long(8)
    // （字节级验证见 docs/03-tl-wire-format.md）
    w.ctor(0xAFEB712E);
    w.int(chat_id as i32);
    w.ulong(ah);
    w.ctor(0xDE3F3C79);   // channelParticipantsRecent
    w.int(0);             // offset
    w.int(limit);         // limit
    w.long(0);            // hash
    let raw = conn.invoke(&w.build())?;

    let ctor = if raw.len() >= 4 {
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
    } else { 0 };

    if ctor == 0xF0173FE9 {
        // channels.channelParticipantsNotModified
        if as_json { println!("{{\"not_modified\":true}}"); }
        else { println!("成员列表未变化（服务端回 channelParticipantsNotModified）"); }
        return Ok(());
    }
    if ctor != 0xF56EE2A8 {
        // 用统一判定给出可读错误（CHANNEL_PRIVATE / CHAT_ADMIN_REQUIRED 等）
        let msg = types::judge_response(&raw, "取成员列表")
            .unwrap_or_else(|e| e);
        return Err(msg);
    }

    // channels.channelParticipants#F56EE2A8 { count:int, participants:Vector<ChannelParticipant>, users:Vector<User> }
    let mut r = TLReader::new(&raw);
    r.ctor().ok();
    let count = r.int().unwrap_or(0);
    // 解析 users 字典拿名字
    let users = parse_user_dict(&raw);

    if as_json {
        println!("{{\"total\":{},\"returned\":{},\"members\":[", count,
                 users.len().min(limit as usize));
        for (i, (uid, uname)) in users.iter().take(limit as usize).enumerate() {
            let comma = if i + 1 < users.len().min(limit as usize) { "," } else { "" };
            println!(
                "  {{\"user_id\":{},\"name\":\"{}\"}}{}",
                uid, json_escape(uname), comma
            );
        }
        println!("]}}");
    } else {
        println!("=== {} 成员（总数 {}，本次返回 {}）===", peer_arg, count, users.len());
        for (uid, uname) in users.iter().take(limit as usize) {
            println!("  {:<11} {}", uid, uname);
        }
    }
    Ok(())
}

/// 从容器响应里扫出 user（兼容 0x2E13F4C3 与 0xBCB626C1）的 (id, display_name)。
fn parse_user_dict(raw: &[u8]) -> Vec<(u32, String)> {
    types::parse_users_from_raw(raw)
}

// ---------------------------------------------------------------------------
// 8b. pinned —— 置顶会话（messages.getPinnedDialogs）
// ---------------------------------------------------------------------------
pub fn cmd_pinned(conn: &mut PotatoConnection, as_json: bool) -> Result<(), String> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getPinnedDialogs").unwrap());
    w.int(0);   // folder_id
    let raw = conn.invoke(&w.build())?;
    // 2026-11-18 修：messages.getPinnedDialogs 回的是 **messages.peerDialogs#3371C354**
    // （peers + dialogs + messages + chats + users），不是 messages.dialogs，
    // 以前直接丢给 parse_dialogs_full → 永远报「不是 messages.dialogs: 0x910F5B85」，
    // 这条命令实际从未工作过。这里对 peerDialogs 走「扫描 dialog 构造器」兜底。
    let (items, entities) = match types::parse_dialogs_full(&raw) {
        Ok(v) => v,
        Err(_) => types::parse_dialogs_scan(&raw)?,
    };
    // 名字 + access_hash 一次建好（避免每个会话都重拉 getDialogs —— 之前的 45s 就是这儿）
    let lookup: std::collections::HashMap<(&str, u32), &str> = entities
        .iter()
        .map(|e| ((e.ptype, e.id), e.name.as_str()))
        .collect();

    if as_json {
        println!("[");
        for (i, d) in items.iter().enumerate() {
            let comma = if i + 1 < items.len() { "," } else { "" };
            let name = lookup.get(&(d.ptype, d.peer_id)).copied().unwrap_or("");
            println!(
                "  {{\"type\":\"{}\",\"peer_id\":{},\"name\":\"{}\",\"unread\":{}}}{}",
                d.ptype, d.peer_id, json_escape(name), d.unread, comma
            );
        }
        println!("]");
    } else {
        println!("=== 置顶会话（{} 个）===", items.len());
        for d in &items {
            let name = lookup.get(&(d.ptype, d.peer_id)).copied().unwrap_or("(无名称)");
            println!("  {:<11} {}", d.peer_id, name);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 8c. mentions —— @我的消息（messages.getUnreadMentions）
// ---------------------------------------------------------------------------
pub fn cmd_mentions(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    limit: i32,
    as_json: bool,
) -> Result<(), String> {
    let (spec, ah) = resolve_or_name(conn, peer_arg)?;
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getUnreadMentions").unwrap());
    write_input_peer(&mut w, &spec, ah)?;
    w.int(0);        // offset_id
    w.int(0);        // add_offset
    w.int(limit);    // limit
    w.int(0);        // max_id
    w.int(0);        // min_id
    let raw = conn.invoke(&w.build())?;
    let msgs = types::parse_messages_container(&raw)?;
    let names = name_map_from_container(&raw);

    if as_json {
        println!("[");
        for (i, m) in msgs.iter().enumerate() {
            let comma = if i + 1 < msgs.len() { "," } else { "" };
            let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
            println!(
                "  {{\"real_id\":{},\"date\":\"{}\",\"from_id\":{},\"from_name\":\"{}\",\"text\":\"{}\"}}{}",
                m.real_id,
                format_ts(m.date_unix),
                m.from_id,
                json_escape(from_name),
                json_escape(&display_text(m)),
                comma
            );
        }
        println!("]");
    } else if msgs.is_empty() {
        println!("{} 里没有未读的 @我 消息", peer_arg);
    } else {
        println!("=== {} 的 @我（{} 条）===", peer_arg, msgs.len());
        for m in &msgs {
            println!(
                "  #{}  {}  from:{}  {}",
                m.real_id,
                format_ts(m.date_unix),
                human_from_id(&names, m.from_id),
                display_text(m)
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 8d. unread —— 未读汇总（从 dialogs 算，比逐会话查轻）
// ---------------------------------------------------------------------------
pub fn cmd_unread(conn: &mut PotatoConnection, as_json: bool) -> Result<(), String> {
    let raw = conn.invoke(&build_get_dialogs_req(100))?;
    let (items, entities) = types::parse_dialogs_full(&raw)?;
    let lookup: std::collections::HashMap<(&str, u32), &str> = entities
        .iter()
        .map(|e| ((e.ptype, e.id), e.name.as_str()))
        .collect();

    let unread: Vec<_> = items.iter().filter(|d| d.unread > 0 || d.mentions > 0).collect();
    let total_unread: u32 = unread.iter().map(|d| d.unread).sum();
    let total_mentions: u32 = unread.iter().map(|d| d.mentions).sum();

    if as_json {
        println!("{{\"conversations\":{},\"unread_total\":{},\"mentions_total\":{},\"items\":[",
                 unread.len(), total_unread, total_mentions);
        for (i, d) in unread.iter().enumerate() {
            let comma = if i + 1 < unread.len() { "," } else { "" };
            let name = lookup.get(&(d.ptype, d.peer_id)).copied().unwrap_or("");
            println!(
                "  {{\"type\":\"{}\",\"peer_id\":{},\"name\":\"{}\",\"unread\":{},\"mentions\":{}}}{}",
                d.ptype, d.peer_id, json_escape(name), d.unread, d.mentions, comma
            );
        }
        println!("]}}");
    } else if unread.is_empty() {
        println!("全部已读，没有未读会话");
    } else {
        println!("=== 未读（{} 个会话，共 {} 条，其中 @我 {} 条）===",
                 unread.len(), total_unread, total_mentions);
        for d in &unread {
            let name = lookup.get(&(d.ptype, d.peer_id)).copied().unwrap_or("(无名称)");
            let m = if d.mentions > 0 { format!("  ({} @)", d.mentions) } else { String::new() };
            println!("  {:<11} {:>4} 条  {}{}", d.peer_id, d.unread, name, m);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 8e. read —— 标记已读（messages.readHistory / channels.readHistory）
// ---------------------------------------------------------------------------
pub fn cmd_read(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    max_id: i32,
    as_json: bool,
) -> Result<(), String> {
    let (spec, ah) = resolve_or_name(conn, peer_arg)?;
    // channel 用 channels.readHistory#CC104937 { channel:InputChannel, max_id:int }
    // 其余用 messages.readHistory#0E306D3A { peer:InputPeer, max_id:int }
    let mut w = TLWriter::new();
    if spec.starts_with("channel_") {
        let cid: i32 = spec
            .rsplit('_')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        w.ctor(schema::find_ctor("channels.readHistory").unwrap());
        // InputChannel = ctor + id:int + access_hash:long（同 cmd_members 的修正）
        w.ctor(0xAFEB712E).int(cid).ulong(ah);
        w.int(max_id);
    } else {
        w.ctor(schema::find_ctor("messages.readHistory").unwrap());
        write_input_peer(&mut w, &spec, ah)?;
        w.int(max_id);
    }
    let raw = conn.invoke(&w.build())?;
    let verdict = types::judge_response(&raw, "标记已读")?;
    if as_json {
        println!("{{\"status\":\"read\",\"target\":\"{}\",\"max_id\":{},\"response\":\"{}\"}}",
                 spec, max_id, verdict);
    } else if max_id == 0 {
        println!("{} 已全部标记为已读（{}）", peer_arg, verdict);
    } else {
        println!("{} 已标记已读到 #{}（{}）", peer_arg, max_id, verdict);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 8. groups
// ---------------------------------------------------------------------------
pub fn cmd_groups(conn: &mut PotatoConnection, as_json: bool) -> Result<(), String> {
    // 旧实现只扫 getDialogs 里的 peerChannel，漏了两种：
    //   · chat（普通小群，peerChat#BAD0E5BB）
    //   · user（私聊，不是"群"，但统计里单独报数更清楚）
    // 改为用精确的 dialogs 解析（含名字），按类型分组统计。
    let raw = conn.invoke(&build_get_dialogs_req(100))?;
    let (dialogs, entities) = types::parse_dialogs_full(&raw)?;

    // 按类型分组：channel（频道/超级群）、chat（普通小群）、user（私聊）
    let mut channels: Vec<(u32, String)> = Vec::new();
    let mut chats: Vec<(u32, String)> = Vec::new();
    let mut users: Vec<(u32, String)> = Vec::new();

    let name_of = |ptype: &str, id: u32| -> String {
        entities
            .iter()
            .find(|e| e.ptype == ptype && e.id == id)
            .map(|e| e.name.clone())
            .unwrap_or_default()
    };

    for d in &dialogs {
        match d.ptype {
            "channel" => {
                if !channels.iter().any(|(id, _)| *id == d.peer_id) {
                    channels.push((d.peer_id, name_of("channel", d.peer_id)));
                }
            }
            "chat" => {
                if !chats.iter().any(|(id, _)| *id == d.peer_id) {
                    chats.push((d.peer_id, name_of("chat", d.peer_id)));
                }
            }
            "user" => {
                if !users.iter().any(|(id, _)| *id == d.peer_id) {
                    users.push((d.peer_id, name_of("user", d.peer_id)));
                }
            }
            _ => {}
        }
    }

    let total_groups = channels.len() + chats.len();
    let chan_ids: Vec<u32> = channels.iter().map(|(id, _)| *id).collect();
    let chat_ids: Vec<u32> = chats.iter().map(|(id, _)| *id).collect();

    if as_json {
        println!(
            "{{\"total_groups\":{},\"channels\":{},\"chats\":{},\"users\":{},\
             \"channel_ids\":{:?},\"chat_ids\":{:?},\
             \"channel_names\":[{}],\"chat_names\":[{}]}}",
            total_groups,
            channels.len(),
            chats.len(),
            users.len(),
            chan_ids,
            chat_ids,
            channels.iter().map(|(id, n)| format!("{{\"id\":{},\"name\":\"{}\"}}", id, json_escape(n))).collect::<Vec<_>>().join(","),
            chats.iter().map(|(id, n)| format!("{{\"id\":{},\"name\":\"{}\"}}", id, json_escape(n))).collect::<Vec<_>>().join(","),
        );
    } else {
        println!("=== 群组与频道统计 ===");
        println!("  群组总数     : {}（频道/超级群 {} + 普通群 {}）",
                 total_groups, channels.len(), chats.len());
        println!("  私聊会话     : {}", users.len());
        if !channels.is_empty() {
            println!("\n  --- 频道 / 超级群 ({}) ---", channels.len());
            for (id, n) in &channels {
                println!("    {:<11} {}", id, if n.is_empty() { "(无名称)" } else { n });
            }
        }
        if !chats.is_empty() {
            println!("\n  --- 普通群 ({}) ---", chats.len());
            for (id, n) in &chats {
                println!("    {:<11} {}", id, if n.is_empty() { "(无名称)" } else { n });
            }
        }
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 10. dialogs — 真正的会话列表（解析 Dialog 结构）
// ---------------------------------------------------------------------------
pub fn cmd_dialogs(conn: &mut PotatoConnection, limit: i32, as_json: bool) -> Result<(), String> {
    let raw = conn.invoke(&build_get_dialogs_req(limit))?;
    let (items, entities) = types::parse_dialogs_full(&raw)?;

    // 原第 14 项：Potato 的 messages.getDialogs **完全忽略 limit**
    // （实测传 12 仍返回 34 个；换 offset_id 也回同一批，服务端没有游标分页）。
    // 服务端改不了，所以这里在客户端履行 --limit 的契约：
    // 服务端给多少都照单收下，但只输出调用方要的条数。
    let server_total = items.len();
    let items: Vec<_> = if limit > 0 && (limit as usize) < items.len() {
        items.into_iter().take(limit as usize).collect()
    } else {
        items
    };

    // (type, id) -> 显示名
    let lookup: std::collections::HashMap<(&str, u32), &str> = entities
        .iter()
        .map(|e| ((e.ptype, e.id), e.name.as_str()))
        .collect();

    if as_json {
        println!("[");
        for (i, d) in items.iter().enumerate() {
            let comma = if i + 1 < items.len() { "," } else { "" };
            let name = lookup.get(&(d.ptype, d.peer_id)).copied().unwrap_or("");
            println!(
                "  {{\"type\":\"{}\",\"peer_id\":{},\"name\":\"{}\",\"top_message\":{},\"unread\":{},\"mentions\":{}}}{}",
                d.ptype, d.peer_id, json_escape(name), d.top_message, d.unread, d.mentions, comma
            );
        }
        println!("]");
    } else {
        if server_total > items.len() {
            println!(
                "=== Dialogs (显示 {} / 服务端返回 {} 个会话) ===",
                items.len(),
                server_total
            );
        } else {
            println!("=== Dialogs ({} 个会话) ===", items.len());
        }
        println!();
        for d in &items {
            let name = lookup.get(&(d.ptype, d.peer_id)).copied().unwrap_or("(无名称)");
            let unread_mark = if d.unread > 0 {
                format!(" [未读 {}]", d.unread)
            } else {
                String::new()
            };
            println!("  {:<8} {:<10} {}{}", d.ptype, d.peer_id, name, unread_mark);
            println!(
                "           top={} mentions={}",
                d.top_message, d.mentions
            );
        }
    }
    Ok(())
}



// ---------------------------------------------------------------------------
// 10f. chatinfo —— 会话详情
// ---------------------------------------------------------------------------
/// 在一段 raw 里找指定构造器的位置（容错解析用）。
fn find_ctor_pos(raw: &[u8], want: u32) -> Option<usize> {
    let pat = want.to_le_bytes();
    (0..raw.len().saturating_sub(3)).find(|&p| &raw[p..p + 4] == &pat)
}

pub fn cmd_chatinfo(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    as_json: bool,
) -> Result<(), String> {
    let (spec, ah) = resolve_or_name(conn, peer_arg)?;
    let (mut ptype, mut pid) = if spec == "self" {
        ("user".to_string(), 0u32)
    } else {
        (
            spec.split_once('_').map(|(t, _)| t).unwrap_or("").to_string(),
            spec.rsplit_once('_').and_then(|(_, i)| i.parse::<u32>().ok()).unwrap_or(0),
        )
    };

    // ① 名字：self 查 users.getUsers([inputUserSelf])；其余查 getDialogs 实体表
    let mut name = String::new();
    if spec == "self" {
        let mut w2 = TLWriter::new();
        w2.ctor(schema::find_ctor("users.getUsers").unwrap());
        w2.ctor(types::C_VECTOR).int(1).ctor(0xF7C1B13F); // inputUserSelf
        if let Ok(raw2) = conn.invoke(&w2.build()) {
            let ents = types::parse_container_entities(&raw2);
            if let Some(e) = ents.first() {
                pid = e.id;
                name = e.name.clone();
            }
        }
        if name.is_empty() {
            name = "Saved Messages".to_string();
        }
    } else {
        let raw = conn.invoke(&build_get_dialogs_req(100))?;
        let (_, entities) = types::parse_dialogs_full(&raw)?;
        if let Some(e) = entities.iter().find(|e| e.ptype == ptype && e.id == pid) {
            name = e.name.clone();
        }
    }

    // ② 最近活跃（getHistory limit=1；容器实体兜底补名字）
    let (last_date, last_text, last_from) = {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("messages.getHistory").unwrap());
        write_input_peer(&mut w, &spec, ah)?;
        w.int(0); w.int(0); w.int(0); w.int(1); w.int(0); w.int(0); w.int(0);
        let raw = conn.invoke(&w.build())?;
        let ent_names = name_map_from_container(&raw);
        if name.is_empty() {
            if let Some(n) = ent_names.get(&(ptype.as_str(), pid)) {
                name = n.clone();
            }
        }
        let msgs = types::parse_messages_container(&raw)?;
        match msgs.first() {
            Some(m) => (
                format_ts(m.date_unix),
                display_text(m).chars().take(120).collect::<String>(),
                human_from_id(&ent_names, m.from_id),
            ),
            None => ("-".to_string(), String::new(), "-".to_string()),
        }
    };

    // ③ 成员数（channel 用 getParticipants；chat 用 getFullChat）
    let mut members: Option<i32> = None;
    if ptype == "channel" {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("channels.getParticipants").unwrap());
        w.ctor(0xAFEB712E);
        w.int(pid as i32);
        w.ulong(ah);
        w.ctor(0xDE3F3C79); // channelParticipantsRecent
        w.int(0);
        w.int(1); // 只取 1 个成员，count 字段就是总数
        w.long(0);
        if let Ok(raw) = conn.invoke(&w.build()) {
            if raw.len() >= 4
                && u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) == 0xF56EE2A8
            {
                let mut r = TLReader::new(&raw);
                r.ctor().ok();
                members = r.int().ok();
            }
        }
    } else if ptype == "chat" {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("messages.getFullChat").unwrap());
        w.int(pid as i32);
        if let Ok(raw) = conn.invoke(&w.build()) {
            if raw.len() >= 4
                && u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) != 0x2144CA19
            {
                members = Some(parse_user_dict(&raw).len() as i32);
            }
        }
    }
    let _ = &mut ptype;

    // ④ about（channels.getFullChannel → chatFull#1AFC49A4 容错解析；失败不致命）
    let mut about = String::new();
    if ptype == "channel" {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("channels.getFullChannel").unwrap());
        w.ctor(0xAFEB712E);
        w.int(pid as i32);
        w.ulong(ah);
        if let Ok(raw) = conn.invoke(&w.build()) {
            if let Some(pos) = find_ctor_pos(&raw, 0x1AFC49A4) {
                let mut r = TLReader::new(&raw[pos..]);
                r.ctor().ok();
                let _flags = r.int().ok();
                let _id = r.int().ok();
                if let Ok(a) = r.string() {
                    about = a;
                }
            }
        }
    }

    let members_disp = members.map(|v| v.to_string()).unwrap_or_else(|| "n/a".to_string());
    if as_json {
        println!(
            "{{\"peer\":\"{}\",\"name\":\"{}\",\"type\":\"{}\",\"members\":\"{}\",\"about\":\"{}\",\"last_date\":\"{}\",\"last_from\":\"{}\",\"last_text\":\"{}\"}}",
            spec,
            json_escape(&name),
            ptype,
            members_disp,
            json_escape(&about),
            last_date,
            json_escape(&last_from),
            json_escape(&last_text)
        );
    } else {
        println!("=== 会话详情 {}「{}」 ===", spec, name);
        println!("  type        : {}", ptype);
        println!("  members     : {}", members_disp);
        println!("  about       : {}", if about.is_empty() { "-" } else { &about });
        println!("  last        : {} from:{}", last_date, last_from);
        println!("  last text   : {}", if last_text.is_empty() { "-" } else { &last_text });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 10g. readall —— 一键已读全部未读会话
// ---------------------------------------------------------------------------
pub fn cmd_readall(conn: &mut PotatoConnection, as_json: bool) -> Result<(), String> {
    let raw = conn.invoke(&build_get_dialogs_req(100))?;
    let (items, entities) = types::parse_dialogs_full(&raw)?;
    let mut ah_map: std::collections::HashMap<(&str, u32), u64> = std::collections::HashMap::new();
    let mut name_map: std::collections::HashMap<(&str, u32), &str> = std::collections::HashMap::new();
    for e in &entities {
        ah_map.insert((e.ptype, e.id), e.access_hash);
        name_map.insert((e.ptype, e.id), e.name.as_str());
    }

    let targets: Vec<_> = items
        .iter()
        .filter(|d| d.unread > 0 || d.mentions > 0)
        .collect();
    let total_unread: u32 = targets.iter().map(|d| d.unread).sum();
    let mut done = 0usize;
    let mut fails: Vec<String> = Vec::new();

    for d in &targets {
        let spec = format!("{}_{}", d.ptype, d.peer_id);
        let a = ah_map.get(&(d.ptype, d.peer_id)).copied().unwrap_or(0);
        let mut w2 = TLWriter::new();
        if d.ptype == "channel" {
            w2.ctor(schema::find_ctor("channels.readHistory").unwrap());
            // InputChannel = ctor + id:int + access_hash:long（同 cmd_read 修正）
            w2.ctor(0xAFEB712E).int(d.peer_id as i32).ulong(a);
            w2.int(0);
        } else {
            w2.ctor(schema::find_ctor("messages.readHistory").unwrap());
            write_input_peer(&mut w2, &spec, a)?;
            w2.int(0);
        }
        match conn.invoke(&w2.build()) {
            Ok(_) => done += 1,
            Err(e) => fails.push(format!("{}: {}", spec, e)),
        }
        if d.mentions > 0 {
            let mut w3 = TLWriter::new();
            w3.ctor(schema::find_ctor("messages.readMentions").unwrap());
            write_input_peer(&mut w3, &spec, a)?;
            let _ = conn.invoke(&w3.build());
        }
    }

    if as_json {
        println!(
            "{{\"status\":\"readall\",\"targets\":{},\"done\":{},\"total_unread\":{},\"failed\":[{}]}}",
            targets.len(),
            done,
            total_unread,
            fails.iter().map(|s| format!("\"{}\"", json_escape(s))).collect::<Vec<_>>().join(",")
        );
    } else if fails.is_empty() {
        println!("已读 {} 个会话（共 {} 条未读）", done, total_unread);
    } else {
        println!("已读 {} / {} 个会话；失败：{}", done, targets.len(), fails.join("; "));
    }
    Ok(())
}
