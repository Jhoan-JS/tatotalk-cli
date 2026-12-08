use std::fs;

use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 消息本地日志（防撤回/编辑对照的存储基础）
// ---------------------------------------------------------------------------
// 原理边界：服务器撤回就是真删，编辑历史服务器不留 —— 唯一来源是本地缓存。
// 日志 = <data_dir>/msglog/<peer>.jsonl，每行一条消息（只增不删）。

pub fn msglog_dir() -> Option<std::path::PathBuf> {
    crate::config::data_dir().map(|p| p.join("msglog"))
}

/// msglog 单文件轮转阈值（32MB）与保留代数（每会话 3 个归档）。
pub(super) const MSGLOG_MAX_BYTES: u64 = 32 * 1024 * 1024;
const MSGLOG_KEEP_ARCHIVES: usize = 3;

pub(super) fn msglog_should_rotate(len: u64) -> bool {
    len > MSGLOG_MAX_BYTES
}

/// 把超限 msglog 改名到 msglog/archive/<peer>.<毫秒>.jsonl，只保留最近 3 个。
/// 改名失败（其他进程正在读 / 共享冲突）直接放弃，下轮再试——绝不删原文件。
pub(super) fn rotate_msglog(dir: &std::path::Path, path: &std::path::Path) {
    let archive = dir.join("archive");
    if fs::create_dir_all(&archive).is_err() {
        return;
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("peer")
        .to_string();
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let target = archive.join(format!("{}.{}.jsonl", stem, ms));
    if fs::rename(path, &target).is_err() {
        return;
    }
    let prefix = format!("{}.", stem);
    let mut olds: Vec<std::path::PathBuf> = fs::read_dir(&archive)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.starts_with(&prefix))
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    olds.sort();
    while olds.len() > MSGLOG_KEEP_ARCHIVES {
        let old = olds.remove(0);
        let _ = fs::remove_file(old);
    }
}

/// 把一条消息追加进指定目录下的会话日志（JSONL）。
pub fn log_message_to(dir: &std::path::Path, peer_spec: &str, m: &types::MessageItem) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建日志目录失败: {}", e))?;
    let path = dir.join(format!("{}.jsonl", peer_spec));
    let line = format!(
        "{{\"real_id\":{},\"date\":{},\"from_id\":{},\"fwd_from\":{},\"reply_to\":{},\"text\":\"{}\",\"media\":\"{}\"}}\n",
        m.real_id,
        m.date_unix,
        m.from_id,
        m.fwd_from,
        m.reply_to.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string()),
        json_escape(&m.text),
        json_escape(&m.media)
    );
    if let Ok(md) = fs::metadata(&path) {
        if msglog_should_rotate(md.len()) {
            rotate_msglog(dir, &path);
        }
    }
    use std::io::Write as _;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("打开日志 {} 失败: {}", path.display(), e))?;
    f.write_all(line.as_bytes()).map_err(|e| format!("写日志失败: {}", e))?;
    Ok(())
}

/// 便捷版：写进默认日志目录。
pub fn log_message(peer_spec: &str, m: &types::MessageItem) -> Result<(), String> {
    let dir = msglog_dir().ok_or_else(|| "无法定位数据目录（请设置 TATOTALK_HOME）".to_string())?;
    log_message_to(&dir, peer_spec, m)
}

/// 本地日志条目（一个 real_id 可能有多行 = 多个版本，versions 即版本数）。
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub real_id: u32,
    pub date: u32,
    pub from_id: u32,
    pub text: String,
    pub versions: usize,
}

/// 从一行 JSONL 里按**固定字段顺序**取字符串字段值（含转义还原）。
fn json_line_str<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{}\":\"", key);
    let start = line.find(&pat)? + pat.len();
    let rest = &line[start..];
    let mut esc = false;
    for (i, c) in rest.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        match c {
            '\\' => esc = true,
            '"' => return Some(&rest[..i]),
            _ => {}
        }
    }
    None
}

fn json_line_num(line: &str, key: &str) -> Option<u32> {
    let pat = format!("\"{}\":", key);
    let start = line.find(&pat)? + pat.len();
    let rest = &line[start..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// 反转义 json_escape 产出的最常见转义序列（换行、回车、制表符、引号、反斜杠）。
/// 用字节值 cast 成 char，源码里不写反斜杠转义（此前两次被转义坑坏文件）。
pub(super) fn json_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push(0x0a as char), // 换行
            Some('r') => out.push(0x0d as char), // 回车
            Some('t') => out.push(0x09 as char), // 制表
            Some('"') => out.push('"'),
            Some(other) if other == 0x5c as char => out.push(0x5c as char),
            Some(other) => {
                out.push(0x5c as char);
                out.push(other);
            }
            None => out.push(0x5c as char),
        }
    }
    out
}

/// 读某会话的本地日志，按 real_id 聚合（后者覆盖前者，versions 计版本数）。
pub fn read_peer_log(spec: &str) -> Result<std::collections::HashMap<u32, LogEntry>, String> {
    let dir = msglog_dir().ok_or_else(|| "无法定位数据目录（请设置 TATOTALK_HOME）".to_string())?;
    read_peer_log_from(&dir, spec)
}

pub fn read_peer_log_from(
    dir: &std::path::Path,
    spec: &str,
) -> Result<std::collections::HashMap<u32, LogEntry>, String> {
    let path = dir.join(format!("{}.jsonl", spec));
    let mut out: std::collections::HashMap<u32, LogEntry> = std::collections::HashMap::new();
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return Ok(out), // 没有日志 = 空表，不算错
    };
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let real_id = match json_line_num(line, "real_id") {
            Some(v) => v,
            None => continue,
        };
        let text = json_line_str(line, "text").unwrap_or_default().to_string();
        let entry = out.entry(real_id).or_insert_with(|| LogEntry {
            real_id,
            date: json_line_num(line, "date").unwrap_or(0),
            from_id: json_line_num(line, "from_id").unwrap_or(0),
            text: json_unescape(&text),
            versions: 0,
        });
        // 后面的行是更新的版本
        entry.text = json_unescape(&text);
        entry.date = json_line_num(line, "date").unwrap_or(entry.date);
        entry.versions += 1;
    }
    Ok(out)
}

