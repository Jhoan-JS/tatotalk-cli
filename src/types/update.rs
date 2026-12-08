#[allow(unused_imports)]
use super::*;

// ---- updates 容器里的「新消息」类 update ----
// ---- updates 容器里的「新消息」类 update ----
//   updateNewMessage        = 0x1F2B0AFD  ✓（原值正确）
//   updateNewChannelMessage = **0x62BA04D9**（原写 0x9E84BC99，schema 里不存在）
//   updateNewMessages(0x4E5D4E35) / updateNewChannelMessages —— schema 里都没有，删除
//   0x62D6B459 是 **msgs_ack**，之前被当成「频道新消息」→ 假阳性
pub const C_UPDATE_NEW_MESSAGE: u32 = 0x1F2B0AFD;
pub const C_UPDATE_NEW_CHANNEL_MESSAGE: u32 = 0x62BA04D9;

// ---- 实时状态（对方正在输入 / 正在上传文件），2026-11-19 ----
pub const C_UPDATE_USER_TYPING: u32 = 0x5C486927; // {user_id:int, action:SendMessageAction}
pub const C_UPDATE_CHAT_USER_TYPING: u32 = 0x9A65EA1F; // {chat_id:int, user_id:int, action}

/// 一条实时活动事件（typing / upload_*）。
#[derive(Debug, Clone)]
pub struct Activity {
    pub kind: String,
    pub user_id: u32,
    pub chat_id: u32, // 0 = 未知（私聊 typing 无 chat_id）
}

/// 草稿同步事件：对方在输入框里打的字（updateDraftMessage，Potato 服务端确实推）。
#[derive(Debug, Clone)]
pub struct DraftInfo {
    pub peer_id: u32,
    /// 会话类型：user / chat / channel（由 peer ctor 判定，用来区分 user_123 与 channel_123）
    pub ptype: &'static str,
    pub text: String,
}

/// 把 peer 类型 + id 拼成与 msglog 文件名一致的 spec（channel_20000001 / user_10000001）。
pub fn peer_spec(ptype: &str, id: u32) -> String {
    format!("{}_{}", ptype, id)
}

pub const C_UPDATE_DRAFT: u32 = 0xEE2BB969;
const C_DRAFT_MESSAGE: u32 = 0xFD8E711F; // 有文本
const C_DRAFT_EMPTY: u32 = 0xBA4BAEC5; // 清空

/// 解析 updateDraftMessage → 对方正在输入的内容。
/// 实测结构（群聊 channel）：
///   updates#74AE4240 { Vector(1){ updateDraftMessage#EE2BB969 { peer{ctor,id}, draft{ctor,flags?,string}, date } }, ... }
///   draft ctor 0xFD8E711F = 有文本（flags=0 时紧跟 TL string）；0xBA4BAEC5 = 已清空。
pub fn parse_draft(body: &[u8]) -> Option<DraftInfo> {
    let needle = C_UPDATE_DRAFT.to_le_bytes();
    let pos = body.windows(4).position(|w| w == needle)?;
    let mut p = pos + 4;
    let peer_ctor = rd_u32(body, p)?;
    let peer_id = rd_u32(body, p + 4)?;
    // 会话类型：区分 user_123 与 channel_123（此前只存数字 id，无法区分私聊/群聊）
    let ptype = match peer_ctor {
        C_PEER_USER => "user",
        C_PEER_CHANNEL => "channel",
        C_PEER_CHAT => "chat",
        _ => "unknown",
    };
    p += 8;
    let draft_ctor = rd_u32(body, p)?;
    p += 4;
    if draft_ctor == C_DRAFT_EMPTY {
        return Some(DraftInfo {
            peer_id,
            ptype,
            text: String::new(),
        });
    }
    if draft_ctor != C_DRAFT_MESSAGE {
        return None;
    }
    let flags = rd_u32(body, p)?;
    p += 4;
    if flags & 1 != 0 {
        p += 4; // reply_to_msg_id
    }
    if p >= body.len() {
        return None;
    }
    let lb = body[p] as usize;
    let (start, n) = if lb < 254 {
        (p + 1, lb)
    } else if body.len() >= p + 4 {
        (
            p + 4,
            (body[p + 1] as usize) | ((body[p + 2] as usize) << 8) | ((body[p + 3] as usize) << 16),
        )
    } else {
        return None;
    };
    let end = (start + n).min(body.len());
    Some(DraftInfo {
        peer_id,
        ptype,
        text: String::from_utf8_lossy(&body[start..end]).to_string(),
    })
}


fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    if b.len() < off + 4 {
        return None;
    }
    Some(u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]))
}

fn action_kind(c: u32) -> Option<&'static str> {
    match c {
        0x16BF744E => Some("typing"),          // sendMessageTypingAction
        0xAA0CD9E4 => Some("upload_document"), // sendMessageUploadDocumentAction (uploading document)
        0xD1D34A26 => Some("upload_photo"),
        0xE9763AEC => Some("upload_video"),
        0xF351D7AB => Some("upload_audio"),
        0x243E1C66 => Some("upload_round"),
        0xFD5EC8F5 => Some("cancel"), // sendMessageCancelAction
        _ => None,
    }
}

/// 从服务端推送的 updates 包里提取 typing / 上传状态。
/// 支持：updates 容器（取第一个 update）、updateShort、裸 updateUserTyping/updateChatUserTyping。
/// 未知 update 类型无法安全跳过 → 混合容器里只解析第一个，宁可少报不误报。
pub fn parse_activities(body: &[u8]) -> Vec<Activity> {
    let mut out = Vec::new();
    let ctor = match rd_u32(body, 0) {
        Some(c) => c,
        None => return out,
    };
    match ctor {
        C_UPDATE_USER_TYPING => {
            if let (Some(uid), Some(act)) = (rd_u32(body, 4), rd_u32(body, 8)) {
                if let Some(k) = action_kind(act) {
                    out.push(Activity { kind: k.to_string(), user_id: uid, chat_id: 0 });
                }
            }
        }
        C_UPDATE_CHAT_USER_TYPING => {
            if let (Some(chat), Some(uid), Some(act)) =
                (rd_u32(body, 4), rd_u32(body, 8), rd_u32(body, 12))
            {
                if let Some(k) = action_kind(act) {
                    out.push(Activity { kind: k.to_string(), user_id: uid, chat_id: chat });
                }
            }
        }
        C_UPDATE_SHORT => {
            // {update:Update, date:int}
            if body.len() > 4 {
                out.extend(parse_activities(&body[4..]));
            }
        }
        C_UPDATES => {
            // {updates:Vector<Update>, users, chats, date, seq} —— 只解析第一个 update
            if rd_u32(body, 4) == Some(C_VECTOR) {
                if let Some(n) = rd_u32(body, 8) {
                    if n > 0 && body.len() > 12 {
                        out.extend(parse_activities(&body[12..]));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

pub fn is_message_update(c: u32) -> bool {
    matches!(c, C_UPDATE_NEW_MESSAGE | C_UPDATE_NEW_CHANNEL_MESSAGE)
}

/// 数一下 updates 容器里到底有几个「新消息」update。
///
/// 结构：ctor | updates:Vector<Update> | users:Vector<User> | chats:Vector<Chat> | date | seq
/// 这里只关心 updates 向量，跳过 users/chats（它们变长且不影响判定）。
pub fn count_message_updates(raw: &[u8]) -> usize {
    if raw.len() < 12 {
        return 0;
    }
    // vec ctor
    if raw[4..8] != C_VECTOR.to_le_bytes() {
        return 0;
    }
    let n = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    if n <= 0 {
        return 0;
    }
    // 统计 updates 区间内出现的消息类构造器。
    // updates 区段起点 = 12，用户的向量紧随其后；为了稳妥，
    // 只扫到「第一个 users/chats 向量之前」，但那个位置依赖逐条跳过，
    // 这里放宽为「扫整个包，但只认那些紧跟 Vector 之后的头几个」。
    // 简化判据：整包内消息类 ctor 出现次数 > 0 即认为有落库。
    // 2026-11-18 修：原实现「整包按 4 字节步进扫 ctor」，会被 msgs_ack(0x62D6B459)
    // 之类误报，也会被正文里凑巧出现的字节骗到。
    // 现在要求：ctor 命中后，紧跟的必须是 message#81FF9C4A（updateNewMessage /
    // updateNewChannelMessage 的第一个字段都是 message:Message）。
    let mut cnt = 0usize;
    let mut pos = 0usize;
    while pos + 8 <= raw.len() {
        let c = u32::from_le_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]);
        if is_message_update(c) {
            let next = u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]]);
            if is_message_ctor(next) {
                cnt += 1;
            }
        }
        pos += 4;
    }
    cnt
}
