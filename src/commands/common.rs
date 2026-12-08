// 完整的 Potato CLI 业务子命令实现


use crate::types;

/// 消息的完整可读文本：正文 + 媒体占位符。
/// 纯文本消息原样返回；图片/文件消息返回 "[图片]" 这样的占位，
/// 避免 AI 把「有图无字」误判成「空消息」。
pub fn display_text(m: &types::MessageItem) -> String {
    let body = m.text.trim();
    if m.media.is_empty() {
        return body.to_string();
    }
    if body.is_empty() {
        return m.media.clone();
    }
    format!("{} {}", body, m.media)
}

/// JSON 字符串转义（含控制字符）
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

use std::sync::atomic::{AtomicI32, Ordering};

/// 全局时区偏移（秒）。默认 +8 小时，可通过 `--tz` 改。
/// 以前硬编码 `+8 * 3600`，用户不在东八区就全错。
pub static TZ_OFFSET_SECS: AtomicI32 = AtomicI32::new(8 * 3600);

/// 解析 `--tz +08:00` / `--tz -05:00` / `--tz 0` 之类的形式，返回偏移秒数。
pub fn parse_tz(spec: &str) -> Result<i32, String> {
    let s = spec.trim();
    if s.is_empty() {
        return Err("时区不能为空".to_string());
    }
    // 2026-11-18 修：Rust 里 "+0800" 能被 parse::<i32>() 解析成 **800**，
    // 所以「纯数字 → 当小时」这条早于符号剥离的分支会先把 "+0800" 吃掉，
    // 结果报「时区小时超出范围: 800」。
    // 现在：先剥离符号，再判断「剩下的部分是不是纯小时」。
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1, r)
    } else if let Some(r) = s.strip_prefix('-') {
        (-1, r)
    } else {
        (1, s)
    };
    // 4 位纯数字（"0800"）→ HHMM 格式，必须**先于**「纯数字当小时」判定，
    // 否则 "+0800" 会被当成 800 小时。
    if rest.len() == 4 && rest.chars().all(|c| c.is_ascii_digit()) {
        let h: i32 = rest[0..2].parse().map_err(|_| format!("时区小时非法: {}", &rest[0..2]))?;
        let m: i32 = rest[2..4].parse().map_err(|_| format!("时区分钟非法: {}", &rest[2..4]))?;
        if h > 14 || m > 59 {
            return Err(format!("时区超出范围: {}", spec));
        }
        return Ok(sign * (h * 3600 + m * 60));
    }
    // 其余情况：纯数字 → 直接当小时（8 / -8）
    if let Ok(h) = rest.parse::<i32>() {
        if !(-14..=14).contains(&h) {
            return Err(format!("时区小时超出范围: {}", h));
        }
        return Ok(sign * h * 3600);
    }
    // 2026-11-18：支持 "+0800"（无冒号）—— 以前报「小时超出范围: 800」
    let (hh, mm) = match rest.split_once(':') {
        Some((a, b)) => (a, b),
        None if rest.len() == 4 => (&rest[0..2], &rest[2..4]),
        None => (rest, "0"),
    };
    let h: i32 = hh.parse().map_err(|_| format!("时区小时非法: {}", hh))?;
    let m: i32 = mm.parse().map_err(|_| format!("时区分钟非法: {}", mm))?;
    if h > 14 || m > 59 {
        return Err(format!("时区超出范围: {}", spec));
    }
    Ok(sign * (h * 3600 + m * 60))
}

pub fn format_ts(unix: u32) -> String {
    format_ts_tz(unix, TZ_OFFSET_SECS.load(Ordering::Relaxed))
}

pub fn format_ts_tz(unix: u32, offset_secs: i32) -> String {
    let s = (unix as i64 + offset_secs as i64).max(0) as u64;
    let days = s / 86400;
    let rem = s % 86400;
    let hours = rem / 3600;
    let mins = (rem % 3600) / 60;
    let secs = rem % 60;

    // 从 1970 计算年月日
    let mut year = 1970u64;
    let mut d = days;
    loop {
        let leap = if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) { 1 } else { 0 };
        let days_in_year = 365 + leap;
        if d >= days_in_year {
            d -= days_in_year;
            year += 1;
        } else {
            break;
        }
    }
    let leap = if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) { 1 } else { 0 };
    let month_days = [31, 28 + leap, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1;
    for mdays in month_days.iter() {
        if d >= *mdays {
            d -= *mdays;
            month += 1;
        } else {
            break;
        }
    }
    let day = d + 1;
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", year, month, day, hours, mins, secs)
}

// ---------------------------------------------------------------------------
// 实体名字映射：把 messages 容器里的 users/chats 实体变成 (ptype, id) -> 名字
// ---------------------------------------------------------------------------
pub type NameMap = std::collections::HashMap<(&'static str, u32), String>;

/// 从一段 messages 容器响应里建名字表。
pub fn name_map_from_container(raw: &[u8]) -> NameMap {
    let entities = types::parse_container_entities(raw);
    entities
        .into_iter()
        .map(|e| ((e.ptype, e.id), e.name))
        .collect()
}

/// 查名字，查不到返回 None。显示时用 `human_from_id` 兜底成纯数字。
pub fn name_of<'a>(map: &'a NameMap, ptype: &str, id: u32) -> Option<&'a str> {
    map.get(&(ptype_key(ptype), id)).map(|s| s.as_str())
}

/// ptype 在不同响应里可能是 "user"/"chat"/"channel"，统一成 &str 键。
pub fn ptype_key(ptype: &str) -> &'static str {
    match ptype {
        "user" => "user",
        "chat" => "chat",
        "channel" => "channel",
        _ => "user",
    }
}

/// 发送者显示串：有名字给 `名字(id)`，没有给 `id`。
pub fn human_from_id(map: &NameMap, from_id: u32) -> String {
    if from_id == 0 {
        return "-".to_string();
    }
    match name_of(map, "user", from_id) {
        Some(n) => format!("{}({})", n, from_id),
        None => format!("{}", from_id),
    }
}

/// 回复关系显示串：有回复给 ` 回复#N`，没有给空串。
pub fn reply_disp(m: &types::MessageItem) -> String {
    match m.reply_to {
        Some(v) => format!(" 回复#{}", v),
        None => String::new(),
    }
}

/// 回复关系的 JSON 值：数字串或 null。
pub fn reply_json(m: &types::MessageItem) -> String {
    m.reply_to.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string())
}

/// 转发来源显示串：有转发给 ` 转发自<id>`，没有给空串。
pub fn fwd_disp(m: &types::MessageItem) -> String {
    if m.fwd_from == 0 {
        String::new()
    } else {
        format!(" 转发自{}", m.fwd_from)
    }
}

/// 转发来源的 JSON 值：数字或 null。
pub fn fwd_json(m: &types::MessageItem) -> String {
    if m.fwd_from == 0 {
        "null".to_string()
    } else {
        m.fwd_from.to_string()
    }
}


// ---------------------------------------------------------------------------
// 日期过滤：--since "2026-11-18" / "2026-11-18 15:30" / --days N
// ---------------------------------------------------------------------------
/// Howard Hinnant 的 days_from_civil：公历日期 → 1970-01-01 起的天数。
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// 解析 "YYYY-MM-DD[ HH:MM[:SS]]"，按当前 --tz 时区换算成 unix 秒。
/// 缺省 HH:MM:SS 补 00:00:00。返回 (unix, 描述串)。
pub fn parse_datetime(spec: &str) -> Result<u32, String> {
    let s = spec.trim();
    let (date_part, time_part) = match s.split_once(' ') {
        Some((a, b)) => (a, b.trim()),
        None => (s, ""),
    };
    let dparts: Vec<&str> = date_part.split('-').collect();
    if dparts.len() != 3 {
        return Err(format!("日期格式应为 YYYY-MM-DD: {}", spec));
    }
    let y: i64 = dparts[0].parse().map_err(|_| format!("年非法: {}", dparts[0]))?;
    let m: i64 = dparts[1].parse().map_err(|_| format!("月非法: {}", dparts[1]))?;
    let d: i64 = dparts[2].parse().map_err(|_| format!("日非法: {}", dparts[2]))?;
    if !(1..=12).contains(&m) {
        return Err(format!("日期超出范围: {}", spec));
    }
    // 2026-11-19 修：以前只查 1..=31，"2026-02-31" 会静默滚进 3 月。
    // 现在按当月实际天数校验（含闰年）。
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=dim[(m - 1) as usize]).contains(&d) {
        return Err(format!(
            "日期超出范围: {}（{} 月只有 {} 天）",
            spec, m, dim[(m - 1) as usize]
        ));
    }
    let (hh, mm, ss) = if time_part.is_empty() {
        (0i64, 0i64, 0i64)
    } else {
        let t: Vec<&str> = time_part.split(':').collect();
        if t.len() < 2 || t.len() > 3 {
            return Err(format!("时间格式应为 HH:MM[:SS]: {}", spec));
        }
        let h: i64 = t[0].parse().map_err(|_| format!("时非法: {}", t[0]))?;
        let mi: i64 = t[1].parse().map_err(|_| format!("分非法: {}", t[1]))?;
        let sec: i64 = if t.len() == 3 {
            t[2].parse().map_err(|_| format!("秒非法: {}", t[2]))?
        } else { 0 };
        if h > 23 || mi > 59 || sec > 59 {
            return Err(format!("时间超出范围: {}", spec));
        }
        (h, mi, sec)
    };
    let days = days_from_civil(y, m, d);
    let tz = TZ_OFFSET_SECS.load(Ordering::Relaxed) as i64;
    let unix = days * 86400 + hh * 3600 + mm * 60 + ss - tz;
    if unix < 0 {
        return Err(format!("时间早于 1970: {}", spec));
    }
    Ok(unix as u32)
}

