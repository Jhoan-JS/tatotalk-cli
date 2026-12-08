// Potato 数据类型解析器

use crate::tl::TLReader;

pub const C_MESSAGE: u32 = 0x81FF9C4A;
pub const C_MESSAGE_V2: u32 = 0x44F9B43D;
pub const C_MESSAGE_SERVICE: u32 = 0x44F9B43D;

#[inline]
fn is_message_ctor(c: u32) -> bool {
    c == C_MESSAGE || c == C_MESSAGE_V2
}
pub const C_MESSAGE_EMPTY: u32 = 0x83E5DE54;
pub const C_MESSAGES_MESSAGES: u32 = 0x8C718E87;
pub const C_MESSAGES_SLICE: u32 = 0x0B446AE3;
pub const C_MESSAGES_CHANNEL_HISTORY: u32 = 0xF6777771;
pub const C_MESSAGES_DIALOGS: u32 = 0xB1636607;
pub const C_MESSAGES_DIALOGS_SLICE: u32 = 0xF177E11A;
pub const C_VECTOR: u32 = 0x1CB5C415;

pub const C_PEER_USER: u32 = 0x9DB1BC6D;
pub const C_PEER_CHAT: u32 = 0xBAD0E5BB;
pub const C_PEER_CHANNEL: u32 = 0xBDDDE532;
pub const C_CONTACTS_FOUND: u32 = 0x1AA1F784;

pub const C_DIALOG: u32 = 0x73ABB983;
pub const C_DIALOG_V2: u32 = 0x2C171F72;

#[inline]
fn is_dialog_ctor(c: u32) -> bool {
    c == C_DIALOG || c == C_DIALOG_V2
}

// ---- 响应结果类构造器（用于判定「服务端到底认不认」）----
pub const C_RPC_ERROR: u32 = 0x2144CA19;
pub const C_BOOL_TRUE: u32 = 0x997275B5;
pub const C_BOOL_FALSE: u32 = 0xBC799737;
pub const C_UPDATES: u32 = 0x74AE4240;
pub const C_UPDATE_SHORT: u32 = 0x78D4DEC1;
pub const C_UPDATE_SHORT_SENT: u32 = 0x9015E101;
pub const C_UPDATES_COMBINED: u32 = 0x725B04C3;
pub const C_MESSAGES_AFFECTED_MESSAGES: u32 = 0x84D19185;
pub const C_MESSAGES_AFFECTED_HISTORY: u32 = 0xB45C69D1;

// ---- chat / user 结构体（用于解析 dialogs 里的名字）----
pub const C_CHANNEL: u32 = 0x450B7115;
pub const C_CHANNEL_FORBIDDEN: u32 = 0x289DA732;
pub const C_CHAT: u32 = 0xB7E37196;
pub const C_CHAT_FORBIDDEN: u32 = 0x07328BDB;
pub const C_CHAT_EMPTY: u32 = 0x9BA2D800;
/// Potato 旧版 user 构造器（2026-11-28 之前使用，含 f_04 字段）
pub const C_USER_POTATO: u32 = 0xBCB626C1;
/// 标准 MTProto user 构造器（2026-11-28 服务端升级后已切换至此构造器）
pub const C_USER: u32 = 0x2E13F4C3;
pub const C_USER_EMPTY: u32 = 0x200250BA;

// ---- 媒体类型 ----
pub const C_MEDIA_PHOTO: u32 = 0xB5223B0F;
pub const C_MEDIA_DOCUMENT: u32 = 0x7C4414D3;
pub const C_MEDIA_EMPTY: u32 = 0x3DED6320;
pub const C_MEDIA_WEBPAGE: u32 = 0xA32DD600;
pub const C_MEDIA_GEO: u32 = 0x56E0D474;
pub const C_MEDIA_GEO_LIVE: u32 = 0x7C3C2609;
pub const C_MEDIA_CONTACT: u32 = 0x5E7D2F39;
pub const C_MEDIA_VENUE: u32 = 0x2EC0533F;
pub const C_MEDIA_DICE: u32 = 0x3F7EE58B;
pub const C_MEDIA_GAME: u32 = 0xFDB19008;
pub const C_MEDIA_INVOICE: u32 = 0x84551347;
pub const C_MEDIA_UNSUPPORTED: u32 = 0x9F84F49E;

/// 解析 `rpc_error#2144CA19` 的 message 字段（TL string 带长度前缀）。
/// 2026-11-19 修：以前直接 `from_utf8_lossy(&raw[8..])`，把 1 字节长度前缀
/// 也当成正文（报错信息开头多一个控制字符），4 字节前缀的长错误更会带 3 个垃圾字节。
pub fn rpc_error_message(raw: &[u8]) -> String {
    if raw.len() < 9 {
        return String::new();
    }
    let first = raw[8] as usize;
    if first < 254 {
        let end = (9 + first).min(raw.len());
        String::from_utf8_lossy(&raw[9..end]).trim_end_matches('\0').to_string()
    } else if raw.len() >= 12 {
        let n = ((raw[11] as usize) << 16) | ((raw[10] as usize) << 8) | (raw[9] as usize);
        let end = (12 + n).min(raw.len());
        String::from_utf8_lossy(&raw[12..end]).trim_end_matches('\0').to_string()
    } else {
        String::new()
    }
}

/// 把响应构造器翻译成「这个响应到底算不算成功」。
/// 返回 Ok(描述) 或 Err(失败原因)。
pub fn judge_response(raw: &[u8], what: &str) -> Result<String, String> {
    if raw.len() < 4 {
        return Err(format!("{}: 响应过短 ({} 字节)，无法确认结果", what, raw.len()));
    }
    let c = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    match c {
        C_BOOL_TRUE => Ok("boolTrue".to_string()),
        C_BOOL_FALSE => Err(format!("{} 被服务端拒绝 (boolFalse)", what)),
        // updates#74AE4240 { updates:Vector<Update>, users, chats, date, seq }
        //
        // ⚠️ 只看到 updates 构造器不能判成功。实测（2026-11-13）：
        //   send-photo 上传返回 boolTrue、发送返回 updates，
        //   两项都判成功，但消息**根本没落到群里**。
        // 所以必须往后解析，确认里面真的带了 updateNewMessage / updateNewChannelMessage /
        // updateShortSentMessage 之类的「新消息」update。
        C_UPDATES | C_UPDATES_COMBINED => {
            let n = count_message_updates(raw);
            if n == 0 {
                // 实测（群聊）：send-photo 的 updates 里可能不含 updateNewChannelMessage，
                // 但消息确实落库了。所以这里不能直接判失败，要降级成「需回读确认」，
                // 由调用方决定怎么处理。
                return Ok("updates(未含新消息 update，需回读确认)".to_string());
            }
            Ok(format!("updates(含 {} 条新消息)", n))
        }
        C_UPDATE_SHORT => {
            // updateShort { update:Update, date:int } —— 同样要确认是不是消息类 update
            if raw.len() >= 8 {
                let inner = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
                if is_message_update(inner) {
                    return Ok("updateShort(含新消息)".to_string());
                }
            }
            Err(format!("{} 未生效：updateShort 里不是消息类 update", what))
        }
        C_UPDATE_SHORT_SENT => Ok("updateShortSentMessage(已落库)".to_string()),
        C_MESSAGES_AFFECTED_MESSAGES => {
            // messages.affectedMessages { pts:int, pts_count:int }
            // 注意第二个字段的真实含义是「本次实际影响了几条消息」。
            // 撤回一条存在的消息 → count=1；撤回一条不存在的 → count=0。
            // 以前这里一律当成功，AI 会把「什么都没删」报成「已撤回」。
            if raw.len() >= 12 {
                let pts = i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
                let cnt = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
                if cnt <= 0 {
                    return Err(format!(
                        "{} 未生效：服务端返回 affectedMessages(pts={}, count={})，实际改动 0 条",
                        what, pts, cnt
                    ));
                }
                Ok(format!("affectedMessages(pts={}, count={})", pts, cnt))
            } else {
                Ok("affectedMessages".to_string())
            }
        }
        C_MESSAGES_AFFECTED_HISTORY => Ok("affectedHistory".to_string()),
        C_RPC_ERROR => {
            let code = if raw.len() >= 8 {
                format!("{}", i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]))
            } else { "?".to_string() };
            let msg = rpc_error_message(raw);
            Err(format!("{} 失败: RPC 错误 {}: {}", what, code, msg))
        }
        other => Err(format!("{}: 未预期的响应构造器 0x{:08X}", what, other)),
    }
}



#[derive(Debug, Clone)]
pub struct Peer {
    pub ptype: &'static str,
    pub id: u32,
}

/// 会话列表条目（Dialog#73ABB983 的 peer 字段抽出来）
#[derive(Debug, Clone)]
pub struct DialogItem {
    pub ptype: &'static str,
    pub peer_id: u32,
    pub top_message: u32,
    pub unread: u32,
    pub mentions: u32,
}

#[derive(Debug, Clone)]
pub struct MessageItem {
    pub id: u32,
    pub real_id: u32,
    pub date_unix: u32,
    pub text: String,
    pub peer: Peer,
    /// 媒体占位符，如 "[图片]"；纯文本消息为空串。
    /// 以前这里完全没读 media 位，导致 22 条图片消息在输出里变成空字符串，
    /// AI 会误以为「这条消息是空的」。
    pub media: String,
    /// 媒体对象的原始构造器（0 = 无媒体），供 download 判断类型
    pub media_ctor: u32,
    /// 发送者 user_id（f_10 字段，2026-11-14 实测推断）
    pub from_id: u32,
    /// 回复的目标消息 real_id（flags bit11 置位时 peer 后第一个 int；
    /// 2026-11-18 字节验证：--reply-to 40 的消息该值为 40，一一对应。
    /// 以前被当无名 f_24 吞掉，回复关系在输出里丢失）
    pub reply_to: Option<u32>,
    /// 转发来源 user_id（fwd_header flags bit0 置位时的 from_id；0 = 非转发）。
    /// 2026-11-19：以前只跳过 fwd_header，转发消息看不出是谁转来的。
    pub fwd_from: u32,
}

pub fn read_peer(r: &mut TLReader) -> Result<Peer, &'static str> {
    let c = r.ctor()?;
    let ptype = match c {
        C_PEER_USER => "user",
        C_PEER_CHAT => "chat",
        C_PEER_CHANNEL => "channel",
        _ => "unknown",
    };
    let id = r.uint()?;
    Ok(Peer { ptype, id })
}


mod dialog;
mod entity;
mod media;
mod message;
mod update;

#[cfg(test)]
mod tests;

pub use dialog::*;
pub use entity::*;
pub use media::*;
pub use message::*;
pub use update::*;
