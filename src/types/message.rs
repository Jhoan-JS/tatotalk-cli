use crate::tl::TLReader;

#[allow(unused_imports)]
use super::*;

pub fn parse_messages_container(raw: &[u8]) -> Result<Vec<MessageItem>, String> {
    let mut r = TLReader::new(raw);
    let ctor = r.ctor().map_err(|e| e.to_string())?;

    if ctor != C_MESSAGES_MESSAGES && ctor != C_MESSAGES_SLICE && ctor != C_MESSAGES_CHANNEL_HISTORY {
        return Err(format!("不是合法消息容器: 0x{:08X}", ctor));
    }

    if ctor == C_MESSAGES_SLICE {
        r.int().ok(); // total count
    } else if ctor == C_MESSAGES_CHANNEL_HISTORY {
        r.int().ok(); // flags
        r.int().ok(); // total
        r.int().ok(); // limit
    }

    let vec_ctor = r.ctor().map_err(|e| e.to_string())?;
    if vec_ctor != C_VECTOR {
        return Err(format!("期望 vector 0x1CB5C415, 实际 0x{:08X}", vec_ctor));
    }

    let _count = r.int().map_err(|e| e.to_string())? as usize;
    let body_start = r.pos;

    // 按消息构造器 0x81FF9C4A / 0x44F9B43D 切分消息记录
    let ctor_b1 = C_MESSAGE.to_le_bytes();
    let ctor_b2 = C_MESSAGE_V2.to_le_bytes();
    let mut starts = Vec::new();
    let mut pos = body_start;
    while pos + 4 <= raw.len() {
        if raw[pos..pos+4] == ctor_b1 || raw[pos..pos+4] == ctor_b2 {
            starts.push(pos);
            pos += 4;
        } else {
            pos += 4;
        }
    }

    let mut out = Vec::new();
    for i in 0..starts.len() {
        let s = starts[i];
        let end = if i + 1 < starts.len() { starts[i+1] } else { raw.len() };
        if let Ok(msg) = parse_single_message(&raw[s..end]) {
            out.push(msg);
        }
    }

    Ok(out)
}

/// 从 messages 容器响应（messages.messages / slice / channelHistory）里
/// 抽出尾部 chats + users 向量中的实体（名字 + access_hash）。
///
/// 布局依据 docs/03-tl-wire-format.md §7：
///   messages.messages#8C718E87 = messages:vector + chats + users
/// 消息记录是变长的，无法精确走位，所以沿用本仓库已验证的
/// 「构造器扫描 + 严格读校验」路线（同 parse_user_dict / scan_entity_starts）：
///   · user#2E13F4C3:      ctor | flags | id | [flags.0:access_hash] | [flags.1:first_name] | [flags.2:last_name] | [flags.3:username]
///   · user#BCB626C1:      ctor | flags | f_04 | id | access_hash | first_name
///   · channel#450B7115:   ctor | flags | id | access_hash | title
/// 误报防线：字段必须读通 + id>0 + access_hash>0 + 名字严格 UTF-8 且非空；
/// 消息正文/媒体二进制里恰好落出这种形状的概率可以忽略。

    fn extract_media_caption(record: &[u8], from: usize) -> Option<String> {
    let tail = 0x4F2B9479u32.to_le_bytes();
    let mut k = from;
    while k + 4 <= record.len() {
        if record[k..k + 4] == tail {
            break;
        }
        k += 4; // 占位与 TL 字段都是 4 字节对齐，按 4 步进扫
    }
    if k + 4 > record.len() {
        return None; // 没找到尾占位
    }
    // 从占位位置往回跳对齐 padding（最多 3 字节）
    let mut end = k;
    let mut skipped = 0;
    while end > 0 && record[end - 1] == 0 && skipped < 3 {
        end -= 1;
        skipped += 1;
    }
    if end == 0 {
        return None;
    }
    // 反推 TL string：内容结束于 end，枚举内容长度 len，
    // 要求长度前缀正好落在内容前（1 字节前缀：record[p]==len；4 字节：record[p]==0xFE），
    // 且整段是合法 UTF-8。photo(27B) / document(17B) 两路已字节级验证。
    // 1 字节前缀（len 1..=253）
    for len in 2usize..=253.min(end.saturating_sub(1)) {
        let ppos = end - len - 1;
        if record[ppos] as usize != len {
            continue;
        }
        if let Ok(st) = std::str::from_utf8(&record[ppos + 1..end]) {
            if !st.trim().is_empty() {
                return Some(st.trim().to_string());
            }
        }
    }
    // 4 字节前缀（0xFE + 24 位，len 254..=4096）
    let max4 = 4096.min(end.saturating_sub(4));
    for len in 254..=max4 {
        let ppos = end.checked_sub(len + 4)?;
        if record[ppos] != 0xFE {
            continue;
        }
        let n = (record[ppos + 1] as usize)
            | ((record[ppos + 2] as usize) << 8)
            | ((record[ppos + 3] as usize) << 16);
        if n != len {
            continue;
        }
        if let Ok(st) = std::str::from_utf8(&record[ppos + 4..end]) {
            if !st.trim().is_empty() {
                return Some(st.trim().to_string());
            }
        }
    }
    None
}

pub(super) fn parse_single_message(record: &[u8]) -> Result<MessageItem, String> {
    let mut r = TLReader::new(record);
    let ctor = r.ctor().map_err(|e| e.to_string())?;
    if !is_message_ctor(ctor) {
        return Err("not message".to_string());
    }

    let flags = r.int().map_err(|e| e.to_string())?;
    let (static_id, f_0c, f_10) = if ctor == C_MESSAGE {
        let sid = r.uint().map_err(|e| e.to_string())?;
        let rid = r.uint().map_err(|e| e.to_string())?; // real_id
        let fid = r.uint().map_err(|e| e.to_string())?; // from_id
        (sid, rid, fid)
    } else {
        // message#44F9B43D (标准 Layer 布局，无假 static_id=16；flags.8=0x100 控制 from_id)
        let rid = r.uint().map_err(|e| e.to_string())?;
        let fid = if (flags & 0x100) != 0 {
            r.uint().map_err(|e| e.to_string())?
        } else {
            0
        };
        (rid, rid, fid)
    };
    let peer = read_peer(&mut r).map_err(|e| e.to_string())?;

    // 2026-11-19：fwd_header（flags bit2）里的 from_id 抓出来供显示（0 = 非转发）。
    // 以前只跳过 —— 转发消息看不出是谁转来的。
    let mut fwd_from: u32 = 0;
    // 检查是否有 fwd_header
    if (flags & 4) != 0 {
        r.int().ok(); // ctor
        let fwd_flags = r.int().unwrap_or(0);
        if (fwd_flags & 1) != 0 {
            fwd_from = r.uint().unwrap_or(0); // from_id（本方案里是裸 int，已按下游字段对齐验证）
        } else {
            r.int().ok();
        }
        r.int().ok(); // date
        if (fwd_flags & 2) != 0 { r.int().ok(); }
        if (fwd_flags & 4) != 0 { r.int().ok(); }
        if (fwd_flags & 8) != 0 { r.int().ok(); }
        if (fwd_flags & 16) != 0 { r.ulong().ok(); }
    }
    // 字节验证（对称性校验）：
    //   #48 jpg  flags=0x302（无 bit3）→ peer 后第一 int = date
    //   #47 转发 flags=0x306（无 bit3）→ peer 后第一 int = fwd_header 开头
    //   #46 回复 flags=0x8010A（有 bit3）→ peer 后第一 int = 40 = reply_to_msg_id
    // 结论：bit3 置位时 peer 后第一个 int 是 reply_to_msg_id（以前当无名 f_28 吞掉，
    // 回复关系在输出里丢失）；非 reply 消息该位置就是 date。
    let mut reply_to: Option<u32> = None;
    if (flags & 2048) != 0 { r.int().ok(); }
    if (flags & 8) != 0 {
        reply_to = r.uint().ok();
    }

    let date_unix = r.uint().map_err(|e| e.to_string())?;
    let mut text = r.string().unwrap_or_default();

    // 媒体判断：**不能只看 flags.1**。
    //
    // 实测（2026-11-13，34 条消息逐条比对）：
    //   flags=0x302 → text="" → 后面 0xB5223B0F (mediaPhoto)   ← 真媒体
    //   flags=0x302 → text="" → 后面 0x7C4414D3 (mediaDocument) ← 真媒体
    //   flags=0x102 → text="x" → 后面 0x4F2B9479               ← **不是媒体**
    //   flags=0x102 → text="对啊" → 后面 0x4F2B9479            ← **不是媒体**
    //   flags=0x108 → text="功能维护中..." → 0x4F2B9479         ← bit1=0，也不是
    //
    // 0x4F2B9479 是每条消息尾部的固定占位（ValueFalse/空槽之类），
    // 如果按 bit1 判就会把普通文本消息全标成 [媒体]（82/200 条误报）。
    // 所以判据是：bit1 置位 **且** 紧跟的构造器确实是已知 messageMedia*。
    let mut media = String::new();
    let mut media_ctor = 0u32;
    if (flags & 0x200) != 0 {
        if let Some(mc) = r.peek_uint() {
            if is_known_media_ctor(mc) {
                media_ctor = mc;
                media = media_placeholder(mc).to_string();
                let media_pos = r.pos;
                // 图片：走 photo_meta 读真实宽高与大小（不可喂给 document_meta，否则把 sizes 误当文件大小）
                if mc == C_MEDIA_PHOTO {
                    if let Some((w, h, sz)) = photo_meta(&record[media_pos..]) {
                        let mut desc = "[图片]".to_string();
                        if w > 0 && h > 0 {
                            desc.push_str(&format!(" {}x{}", w, h));
                        }
                        let hs = human_size(sz as i64);
                        if !hs.is_empty() {
                            desc.push(' ');
                            desc.push_str(&hs);
                        }
                        media = desc;
                    }
                } else if mc == C_MEDIA_DOCUMENT {
                    // 文件：补真实文件名与大小
                    if let Some((mime, msize, fname)) = document_meta(&record[media_pos..]) {
                        let label = if mime.starts_with("image/") {
                            "图片"
                        } else if mime.starts_with("video/") {
                            "视频"
                        } else if mime.starts_with("audio/") {
                            "音频"
                        } else {
                            "文件"
                        };
                        let mut desc = format!("[{}]", label);
                        if let Some(f) = fname.as_ref() {
                            desc.push(' ');
                            desc.push_str(f);
                        }
                        let hs = human_size(msize);
                        if !hs.is_empty() {
                            desc.push(' ');
                            desc.push_str(&hs);
                        }
                        media = desc;
                    }
                }
                // Potato 把媒体说明文字（caption）存在 **media 对象尾部**，
                // 紧贴消息尾部固定占位 0x4F2B9479 之前；message.text 恒空。
                // 以前只读 message.text，带说明的图/文件显示成裸 [图片]/[文件]，
                // caption 被吞。这里从尾占位反向解出 TL string 并拼进 text。
                if matches!(mc, 0xB5223B0F | 0x7C4414D3) {
                    let media_pos = r.pos;
                    if let Some(cap) = extract_media_caption(record, media_pos) {
                        if text.is_empty() {
                            text = cap;
                        } else {
                            text = format!("{} {}", text, cap);
                        }
                    }
                }
            }
        }
    }

    Ok(MessageItem {
        id: static_id,
        real_id: f_0c,
        date_unix,
        text,
        peer,
        media,
        media_ctor,
        from_id: f_10,
        reply_to,
        fwd_from,
    })
}
