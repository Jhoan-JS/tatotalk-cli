use crate::tl::TLReader;

#[allow(unused_imports)]
use super::*;

pub fn parse_dialogs_scan(raw: &[u8]) -> Result<(Vec<DialogItem>, Vec<EntityName>), String> {
    let pat1 = C_DIALOG.to_le_bytes();
    let pat2 = C_DIALOG_V2.to_le_bytes();
    let mut items: Vec<DialogItem> = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= raw.len() {
        if raw[pos..pos + 4] == pat1 || raw[pos..pos + 4] == pat2 {
            let mut d = TLReader::new(raw);
            d.pos = pos;
            if d.ctor().ok().map(is_dialog_ctor).unwrap_or(false) {
                let _flags = d.int().ok();
                if let Ok(pctor) = d.ctor() {
                    if let Ok(peer_id) = d.uint() {
                        let ptype = match pctor {
                            C_PEER_USER => "user",
                            C_PEER_CHAT => "chat",
                            C_PEER_CHANNEL => "channel",
                            _ => "peer",
                        };
                        let top_message = d.int().unwrap_or(0) as u32;
                        let _ri = d.int().unwrap_or(0);
                        let _ro = d.int().unwrap_or(0);
                        let unread = d.int().unwrap_or(0) as u32;
                        let mentions = d.int().unwrap_or(0) as u32;
                        if peer_id > 0 || top_message > 0 {
                            if !items.iter().any(|x| x.peer_id == peer_id && x.ptype == ptype) {
                                items.push(DialogItem { ptype, peer_id, top_message, unread, mentions });
                            }
                        }
                    }
                }
            }
            pos += 4;
        } else {
            pos += 4;
        }
    }
    let entities = parse_container_entities(raw);
    Ok((items, entities))
}

pub fn parse_dialogs_full(raw: &[u8]) -> Result<(Vec<DialogItem>, Vec<EntityName>), String> {
    let mut r = TLReader::new(raw);
    let ctor = r.ctor().map_err(|e| e.to_string())?;
    if ctor == C_MESSAGES_DIALOGS_SLICE {
        let _total_count = r.int().map_err(|e| e.to_string())?;
    } else if ctor != C_MESSAGES_DIALOGS {
        return Err(format!("不是 messages.dialogs: 0x{:08X}", ctor));
    }

    // ---- ① dialogs ----
    // Dialog 是**变长**结构（实测 52 或 56 字节，尾部随 flags 变化），
    // 不能按固定长度顺序推进。改为：
    //   ① 在 dialogs 区间内扫出所有 dialog 构造器的位置当边界
    //   ② 每个 dialog 从自己的起点独立解析前 7 个定长字段
    // 区间终点 = 从起点数够 n 个构造器之后的那个位置（也就是 messages vector 的起点）。
    if r.ctor().map_err(|e| e.to_string())? != C_VECTOR {
        return Err("期望 dialogs vector".to_string());
    }
    let n = r.int().map_err(|e| e.to_string())? as usize;
    let region_start = r.pos;

    let pat1 = C_DIALOG.to_le_bytes();
    let pat2 = C_DIALOG_V2.to_le_bytes();
    let mut starts = Vec::new();
    let mut probe = region_start;
    while probe + 4 <= raw.len() && starts.len() < n {
        if raw[probe..probe + 4] == pat1 || raw[probe..probe + 4] == pat2 {
            starts.push(probe);
            probe += 4;
        } else {
            probe += 4;
        }
    }
    if starts.len() != n {
        return Err(format!(
            "dialogs 解析失败：期望 {} 个 dialog，只找到 {} 个构造器",
            n,
            starts.len()
        ));
    }

    let mut dialogs = Vec::with_capacity(n);
    for &s in &starts {
        let mut d = TLReader::new(raw);
        d.pos = s;
        if !d.ctor().ok().map(is_dialog_ctor).unwrap_or(false) {
            continue;
        }
        let _flags = d.int().map_err(|e| e.to_string())?;
        let pctor = d.ctor().map_err(|e| e.to_string())?;
        let peer_id = d.uint().map_err(|e| e.to_string())?;
        let ptype = match pctor {
            C_PEER_USER => "user",
            C_PEER_CHAT => "chat",
            C_PEER_CHANNEL => "channel",
            _ => "peer",
        };
        let top_message = d.int().unwrap_or(0) as u32;
        let _read_inbox = d.int().unwrap_or(0);
        let _read_outbox = d.int().unwrap_or(0);
        let unread = d.int().unwrap_or(0) as u32;
        let mentions = d.int().unwrap_or(0) as u32;
        dialogs.push(DialogItem { ptype, peer_id, top_message, unread, mentions });
    }

    // 跳过 dialog 区间，落到 messages vector
    r.pos = *starts.last().unwrap_or(&region_start);
    // 从最后一个 dialog 起点往后找 messages vector
    let vpat = C_VECTOR.to_le_bytes();
    let mut p2 = r.pos;
    while p2 + 8 <= raw.len() {
        if raw[p2..p2 + 4] == vpat {
            break;
        }
        p2 += 4;
    }
    r.pos = p2;

    // ---- ② messages：跳过 ----
    // 服务端忽略 limit，一次返回所有会话。
    // messages 区的结束位置不能靠「数 n_msg 个构造器」——消息体里也可能出现
    // 0x81FF9C4A 字节。这里换个更稳的判据：chats vector 的 count 必然等于
    // dialogs 里 channel+chat 的**去重数量**，用它反推位置。
    if r.ctor().map_err(|e| e.to_string())? != C_VECTOR {
        return Err("期望 messages vector".to_string());
    }
    let _n_msg = r.int().map_err(|e| e.to_string())?;
    let msg_region_start = r.pos;

    // 统计 dialogs 里出现的 channel/chat 去重数，作为 chats 的期望条数
    let mut expect_chats: Vec<u32> = dialogs
        .iter()
        .filter(|d| d.ptype == "channel" || d.ptype == "chat")
        .map(|d| d.peer_id)
        .collect();
    expect_chats.sort_unstable();
    expect_chats.dedup();
    let expect_chat_count = expect_chats.len();

    // 在 messages 区之后找「count == expect_chat_count 且紧接着是合法 chat ctor」的 vector
    let vpat = C_VECTOR.to_le_bytes();
    let mut found = None;
    let mut p = msg_region_start;
    while p + 12 <= raw.len() {
        if raw[p..p + 4] == vpat {
            let cnt = u32::from_le_bytes([raw[p + 4], raw[p + 5], raw[p + 6], raw[p + 7]]) as usize;
            if cnt == expect_chat_count {
                // 校验：紧随其后（或 count=0 时跳过）应当是合法 chat ctor
                if cnt == 0 {
                    found = Some(p);
                    break;
                }
                let q = p + 8;
                if q + 4 <= raw.len() {
                    let c = u32::from_le_bytes([raw[q], raw[q + 1], raw[q + 2], raw[q + 3]]);
                    if matches!(
                        c,
                        C_CHANNEL | C_CHANNEL_FORBIDDEN | C_CHAT | C_CHAT_FORBIDDEN | C_CHAT_EMPTY
                    ) {
                        found = Some(p);
                        break;
                    }
                }
            }
        }
        p += 4;
    }
    match found {
        Some(pos) => r.pos = pos,
        None => {
            return Err(format!(
                "定位 chats 向量失败（期望 {} 个 chat/channel）",
                expect_chat_count
            ))
        }
    }

    // ---- ③ chats ----
    // chat/channel 的 title 之后有变长尾部（photo/date/username/...），
    // 无法逐字段精确跳过。所以每个实体只解前 5 个字段取名字，
    // 下一条的起点靠「扫描下一个合法实体构造器」定位。
    let mut entities = Vec::new();
    if r.remaining() >= 8 && r.peek_uint() == Some(C_VECTOR) {
        r.ctor().ok();
        let n_chat = r.int().unwrap_or(0) as usize;
        let region_start = r.pos;
        let mut starts = scan_entity_starts(raw, region_start, n_chat, true);
        starts.sort_unstable();
        starts.truncate(n_chat);
        for &s in &starts {
            let mut rr = TLReader::new(raw);
            rr.pos = s;
            if let Some(e) = read_chat_entity(&mut rr) {
                entities.push(e);
            }
        }
        // 推进到 chats 区结束之后
        if let Some(&last) = starts.last() {
            r.pos = last;
            // 从最后一个 chat 起点往后找 users vector
            let vpat = C_VECTOR.to_le_bytes();
            let mut p = r.pos;
            while p + 8 <= raw.len() {
                if raw[p..p + 4] == vpat {
                    break;
                }
                p += 4;
            }
            r.pos = p;
        }
    }

    // ---- ④ users ----
    if r.remaining() >= 8 && r.peek_uint() == Some(C_VECTOR) {
        r.ctor().ok();
        let n_user = r.int().unwrap_or(0) as usize;
        let region_start = r.pos;
        let mut starts = scan_entity_starts(raw, region_start, n_user, false);
        starts.sort_unstable();
        starts.truncate(n_user);
        for &s in &starts {
            let mut rr = TLReader::new(raw);
            rr.pos = s;
            if let Some(e) = read_user_entity(&mut rr) {
                entities.push(e);
            }
        }
    }

    Ok((dialogs, entities))
}

/// 从 `from` 开始向后扫描，收集最多 `want` 个合法实体构造器的位置。
/// `chats=true` 认 channel/chat，否则认 user。

pub fn parse_dialogs(raw: &[u8]) -> Result<Vec<DialogItem>, String> {
    let mut r = TLReader::new(raw);
    let ctor = r.ctor().map_err(|e| e.to_string())?;
    if ctor == C_MESSAGES_DIALOGS_SLICE {
        let _total_count = r.int().map_err(|e| e.to_string())?;
    } else if ctor != C_MESSAGES_DIALOGS {
        return Err(format!("不是 messages.dialogs: 0x{:08X}", ctor));
    }

    let vec_ctor = r.ctor().map_err(|e| e.to_string())?;
    if vec_ctor != C_VECTOR {
        return Err(format!("期望 dialogs vector，实际 0x{:08X}", vec_ctor));
    }
    let n = r.int().map_err(|e| e.to_string())? as usize;

    let out = Vec::with_capacity(n);
    // Dialog 有变长尾部，无法顺序精确跳过；改为按 ctor 出现位置扫描。
    let pat1 = C_DIALOG.to_le_bytes();
    let pat2 = C_DIALOG_V2.to_le_bytes();
    let mut starts = Vec::new();
    let mut pos = r.pos;
    while pos + 12 <= raw.len() {
        if raw[pos..pos + 4] == pat1 || raw[pos..pos + 4] == pat2 {
            starts.push(pos);
            pos += 4;
        } else {
            pos += 4;
        }
    }
    starts.truncate(n);

    let mut items = out;
    for &s in &starts {
        let mut d = TLReader::new(raw);
        d.pos = s;
        if d.ctor().ok() != Some(C_DIALOG) {
            continue;
        }
        let _flags = match d.int() { Ok(v) => v, Err(_) => continue };
        let pctor = match d.ctor() { Ok(v) => v, Err(_) => continue };
        let peer_id = match d.uint() { Ok(v) => v, Err(_) => continue };
        let ptype = match pctor {
            C_PEER_USER => "user",
            C_PEER_CHAT => "chat",
            C_PEER_CHANNEL => "channel",
            _ => "peer",
        };
        let top_message = d.int().unwrap_or(0) as u32;
        let _read_inbox = d.int().unwrap_or(0);
        let _read_outbox = d.int().unwrap_or(0);
        let unread = d.int().unwrap_or(0) as u32;
        let mentions = d.int().unwrap_or(0) as u32;

        items.push(DialogItem {
            ptype,
            peer_id,
            top_message,
            unread,
            mentions,
        });
    }

    Ok(items)
}


