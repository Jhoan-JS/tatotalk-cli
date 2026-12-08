use crate::schema;
use crate::tl::{TLReader, TLWriter};
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

pub fn write_input_peer(w: &mut TLWriter, peer_spec: &str, access_hash: u64) -> Result<(), String> {
    let s = peer_spec.trim().to_lowercase();
    if s == "self" || s == "me" || s == "saved" {
        w.ctor(0x7DA07EC9); // inputPeerSelf
    } else if s.starts_with("channel_") {
        let id: u32 = s[8..].parse().map_err(|e| format!("非法 channel id: {}", e))?;
        w.ctor(0x20ADAEF8); // inputPeerChannel
        w.int(id as i32);
        w.ulong(access_hash);
    } else if s.starts_with("user_") {
        let id: u32 = s[5..].parse().map_err(|e| format!("非法 user id: {}", e))?;
        w.ctor(0x7B8E7DE6); // inputPeerUser
        w.int(id as i32);
        w.ulong(access_hash);
    } else if s.starts_with("chat_") {
        let id: u32 = s[5..].parse().map_err(|e| format!("非法 chat id: {}", e))?;
        w.ctor(0x179BE863); // inputPeerChat
        w.int(id as i32);
    } else {
        return Err(format!("未识别的 peer 格式: {} (使用 self / channel_<id> / user_<id> / chat_<id>)", peer_spec));
    }
    Ok(())
}

/// 构造符合 Potato Desktop 2.22.0.0 (`0x4ceb70`) 反汇编布局的 `messages.getDialogs#A0EE3B73` 请求：
/// `flags(0) + offset_date(0) + offset_id(0) + offset_peer(inputPeerEmpty#7F3B18EA) + limit + hash(0)`。
/// 2026-11-28 起服务端严格校验字段完整性，旧版缺 flags/hash 且写 int(0) 会被直回原始 -404 断连。
pub fn build_get_dialogs_req(limit: i32) -> Vec<u8> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("messages.getDialogs").unwrap());
    w.int(0);           // flags (bit 0: exclude_pinned, bit 1: folder_id)
    w.int(0);           // offset_date
    w.int(0);           // offset_id
    w.ctor(0x7F3B18EA); // offset_peer = inputPeerEmpty
    w.int(limit);       // limit
    w.int(0);           // hash
    w.build()
}

pub fn resolve_or_name(conn: &mut PotatoConnection, target: &str) -> Result<(String, u64), String> {
    let s = target.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("self") || s.eq_ignore_ascii_case("me") {
        return Ok(("self".to_string(), 0));
    }
    if s.starts_with("channel_") || s.starts_with("user_") || s.starts_with("chat_") {
        // 直接给了 ID：access_hash 仍需要，去 dialogs 里找
        return Ok((s.to_string(), lookup_access_hash(conn, s).unwrap_or(0)));
    }
    // 以前只认带前缀的 spec，`--from 10000001` 这种裸数字会被当成名字去
    // contacts.search，返回垃圾条后报「未识别的 peer 格式: peer_0」。
    // 现在裸数字按 id 在会话实体表里找；类型不唯一时报错让人补前缀。
    if let Ok(num) = s.parse::<u32>() {
        let (spec, ah) = id_lookup_in_dialogs(conn, num)?;
        return Ok((spec, ah));
    }

    // ① 先在 dialogs 的实体表里按名字找 —— 这里同时拿得到 access_hash，
    //    比 contacts.search 更可靠（contacts.search 只覆盖联系人，不含群）。
    if let Some((spec, ah)) = find_in_dialogs(conn, s)? {
        return Ok((spec, ah));
    }

    // ② 退回 contacts.search
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("contacts.search").unwrap());
    w.string(s);
    w.int(20);
    let raw = conn.invoke(&w.build())?;
    let found = types::parse_contacts_found(&raw)?;
    if found.is_empty() {
        return Err(format!(
            "未找到名为 '{}' 的会话或联系人。用 `{} dialogs` 看看有哪些会话。",
            s, crate::config::profile().bin_name
        ));
    }

    let pick = found.iter().find(|c| c.name == s).unwrap_or(&found[0]);
    // 2026-11-18 修：以前不校验解析结果，contacts.search 返回垃圾条（ptype="peer", id=0）
    // 时会把 "peer_0" 一路带到 write_input_peer，报出「未识别的 peer 格式: peer_0」，
    // 完全误导（真实原因是没找到这个会话）。
    if !matches!(pick.ptype, "user" | "chat" | "channel") || pick.peer_id == 0 {
        return Err(format!(
            "未找到名为 '{}' 的会话或联系人（解析结果无效：{}_{}）。用 `{} dialogs` 看看有哪些会话。",
            s, pick.ptype, pick.peer_id, crate::config::profile().bin_name
        ));
    }
    let spec = format!("{}_{}", pick.ptype, pick.peer_id);
    let ah = types::parse_container_entities(&raw)
        .into_iter()
        .find(|e| e.ptype == pick.ptype && e.id == pick.peer_id && e.access_hash != 0)
        .map(|e| e.access_hash)
        .unwrap_or_else(|| lookup_access_hash(conn, &spec).unwrap_or(0));
    Ok((spec, ah))
}

/// 按纯数字 id 在会话实体表里定位（用于 `--from 10000001` 这类裸 id）。
/// 唯一命中才返回；用户/群同名 id 撞车时要求调用方补 user_/channel_ 前缀。
fn id_lookup_in_dialogs(conn: &mut PotatoConnection, id: u32) -> Result<(String, u64), String> {
    let raw = conn.invoke(&build_get_dialogs_req(200))?;
    let (_, entities) = types::parse_dialogs_full(&raw)?;
    let hits: Vec<&types::EntityName> = entities.iter().filter(|e| e.id == id).collect();
    match hits.len() {
        1 => Ok((format!("{}_{}", hits[0].ptype, hits[0].id), hits[0].access_hash)),
        0 => Err(format!(
            "会话列表里没有 id={} 的实体；如确定是用户/群，请写成 user_{} / channel_{} / chat_{}",
            id, id, id, id
        )),
        _ => {
            let list: Vec<String> = hits.iter().take(6)
                .map(|e| format!("{}_{} ({})", e.ptype, e.id, e.name)).collect();
            Err(format!("id={} 匹配到 {} 个实体，请加前缀：
  {}", id, hits.len(), list.join("
  ")))
        }
    }
}

/// 从 dialogs 里按显示名查找，返回 (spec, access_hash)。
/// 支持精确匹配，也支持唯一的包含匹配（方便只写关键词）。
fn find_in_dialogs(
    conn: &mut PotatoConnection,
    name: &str,
) -> Result<Option<(String, u64)>, String> {
    let raw = match conn.invoke(&build_get_dialogs_req(200)) {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    let (_, entities) = match types::parse_dialogs_full(&raw) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };

    let lower = name.to_lowercase();

    // 精确匹配优先
    if let Some(e) = entities.iter().find(|e| e.name == name) {
        return Ok(Some((format!("{}_{}", e.ptype, e.id), e.access_hash)));
    }
    // 大小写不敏感
    if let Some(e) = entities.iter().find(|e| e.name.to_lowercase() == lower) {
        return Ok(Some((format!("{}_{}", e.ptype, e.id), e.access_hash)));
    }
    // 唯一包含
    let hits: Vec<&types::EntityName> = entities
        .iter()
        .filter(|e| !e.name.is_empty() && e.name.to_lowercase().contains(&lower))
        .collect();
    if hits.len() == 1 {
        let e = hits[0];
        return Ok(Some((format!("{}_{}", e.ptype, e.id), e.access_hash)));
    }
    if hits.len() > 1 {
        let list: Vec<String> = hits
            .iter()
            .take(8)
            .map(|e| format!("{}_{} ({})", e.ptype, e.id, e.name))
            .collect();
        return Err(format!(
            "'{}' 匹配到 {} 个会话，请写得更精确：\n  {}",
            name,
            hits.len(),
            list.join("\n  ")
        ));
    }
    Ok(None)
}

fn lookup_access_hash(conn: &mut PotatoConnection, spec: &str) -> Option<u64> {
    let (ptype, id_str) = spec.split_once('_')?;
    let id: u32 = id_str.parse().ok()?;
    let raw = conn.invoke(&build_get_dialogs_req(200)).ok()?;
    let (_, entities) = types::parse_dialogs_full(&raw).ok()?;
    entities
        .iter()
        .find(|e| e.ptype == ptype && e.id == id)
        .map(|e| e.access_hash)
}

// ---------------------------------------------------------------------------
// 1. status
// ---------------------------------------------------------------------------
pub fn cmd_status(conn: &mut PotatoConnection, as_json: bool) -> Result<(), String> {
    let mut w = TLWriter::new();
    w.ctor(schema::find_ctor("updates.getState").unwrap());
    let raw = conn.invoke(&w.build())?;
    let mut r = TLReader::new(&raw);
    let _ctor = r.ctor().unwrap_or(0);
    let pts = r.int().unwrap_or(0);
    let qts = r.int().unwrap_or(0);
    let date_unix = r.uint().unwrap_or(0);
    let seq = r.int().unwrap_or(0);
    let unread_count = r.int().unwrap_or(0);

    let date_str = format_ts(date_unix);
    let proxy_display = conn
        .proxy_str
        .clone()
        .unwrap_or_else(|| "none (direct)".to_string());

    // whoami：users.getUsers + inputUserSelf。以前 status 只报 auth_key_id，
    // 多账号排障时看不出当前是哪个号。
    let self_info: Option<String> = {
        let mut w2 = TLWriter::new();
        w2.ctor(schema::find_ctor("users.getUsers").unwrap());
        w2.ctor(types::C_VECTOR).int(1).ctor(0xF7C1B13F); // inputUserSelf
        match conn.invoke(&w2.build()) {
            Ok(raw2) => {
                let ents = types::parse_container_entities(&raw2);
                ents.first().map(|e| format!("user_{} ({})", e.id, e.name))
            }
            Err(_) => None,
        }
    };
    let self_str = self_info.unwrap_or_else(|| "unknown".to_string());

    if as_json {
        println!(
            "{{\n  \"status\": \"online\",\n  \"protocol\": \"MTProto 2.0 (obfuscated2 TCP)\",\n  \"endpoint\": \"{}:{}\",\n  \"proxy\": \"{}\",\n  \"self\": \"{}\",\n  \"auth_key_id\": \"0x{:016X}\",\n  \"server_salt\": \"0x{:016X}\",\n  \"pts\": {},\n  \"qts\": {},\n  \"seq\": {},\n  \"unread_count\": {},\n  \"date\": \"{}\"\n}}",
            conn.host, conn.port, &proxy_display, &self_str, conn.key_id, conn.server_salt, pts, qts, seq, unread_count, date_str
        );
    } else {
        println!("=== TatoTalk Protocol Status ===");
        println!("  status        : online");
        println!("  protocol      : MTProto 2.0 (obfuscated2 TCP)");
        println!("  endpoint      : {}:{}", conn.host, conn.port);
        println!("  proxy         : {}", proxy_display);
        println!("  self          : {}", self_str);
        println!("  auth_key_id   : 0x{:016X}", conn.key_id);
        println!("  server_salt   : 0x{:016X}", conn.server_salt);
        println!("  pts           : {}", pts);
        println!("  date          : {}", date_str);
        println!("  unread_count  : {}", unread_count);
    }
    Ok(())
}


// ---------------------------------------------------------------------------
// 3. resolve
// ---------------------------------------------------------------------------
pub fn cmd_resolve(conn: &mut PotatoConnection, name: &str, as_json: bool) -> Result<(), String> {
    // 2026-11-19 改：以前只走 contacts.search（不含群），`history --peer` 能解析的
    // 名字它反而失败。现在统一走 resolve_or_name（dialogs 实体表优先），并补出
    // access_hash —— `rpc` / `cgm` 这类要手拼 ah 的命令直接从这里抄。
    let (spec, ah) = resolve_or_name(conn, name)?;
    let (ptype, pid) = if spec == "self" {
        ("user".to_string(), 0u32)
    } else {
        let (t, i) = spec
            .split_once('_')
            .ok_or_else(|| format!("解析结果无效: {}", spec))?;
        (t.to_string(), i.parse::<u32>().map_err(|_| format!("解析结果无效: {}", spec))?)
    };
    // 显示名：dialogs 实体表兜底（contacts.search 路径不带出名字）
    let mut display = String::new();
    if spec != "self" {
        if let Ok(raw) = conn.invoke(&build_get_dialogs_req(100)) {
            if let Ok((_, entities)) = types::parse_dialogs_full(&raw) {
                if let Some(e) = entities.iter().find(|e| e.ptype == ptype && e.id == pid) {
                    display = e.name.clone();
                }
            }
        }
    }

    if as_json {
        println!(
            "{{\n  \"name\": \"{}\",\n  \"spec\": \"{}\",\n  \"type\": \"{}\",\n  \"peer_id\": {},\n  \"access_hash\": \"{}\"\n}}",
            json_escape(&display),
            spec,
            ptype,
            pid,
            ah
        );
    } else {
        println!("=== Resolved Peer ===");
        println!("  name        : {}", if display.is_empty() { "-" } else { &display });
        println!("  spec        : {}", spec);
        println!("  type        : {}", ptype);
        println!("  peer_id     : {}", pid);
        println!("  access_hash : {}", ah);
    }
    Ok(())
}

