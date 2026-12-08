use std::process;

use crate::commands;
use crate::config::{self, CliProfile};
use crate::transport::PotatoConnection;

use super::help::print_help;

pub(super) fn dispatch_command(
    mut conn: PotatoConnection,
    cmd: &str,
    sub_args: &[String],
    proxy: Option<&str>,
    as_json: bool,
    profile: &CliProfile,
) {
    let bin = &profile.bin_name;

    let res = match cmd {
        "status" => commands::cmd_status(&mut conn, as_json),
        "resolve" => {
            if sub_args.is_empty() {
                eprintln!("错误: resolve 需要指定名称，例如: {} resolve \"Demo Group\"", bin);
                process::exit(1);
            }
            commands::cmd_resolve(&mut conn, &sub_args[0], as_json)
        }
        "digest" | "boss" if cmd == "digest" || profile.allow_boss_alias => {
            let (mut from_id, mut days, mut per_chat, mut max_chats) = (0u32, 2i64, 30i32, 60i32);
            let (mut chat, mut since_last, mut since_ts) = (None, false, None);
            let mut i = 0;
            while i < sub_args.len() {
                if (sub_args[i] == "--from" || sub_args[i] == "--from-id") && i + 1 < sub_args.len() {
                    from_id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if sub_args[i] == "--since-last" {
                    since_last = true;
                    i += 1;
                } else if sub_args[i] == "--since-ts" && i + 1 < sub_args.len() {
                    since_ts = sub_args[i + 1].parse().ok();
                    i += 2;
                } else if sub_args[i] == "--days" && i + 1 < sub_args.len() {
                    days = sub_args[i + 1].parse().unwrap_or(2);
                    i += 2;
                } else if sub_args[i] == "--per-chat" && i + 1 < sub_args.len() {
                    per_chat = sub_args[i + 1].parse().unwrap_or(30);
                    i += 2;
                } else if sub_args[i] == "--chats" && i + 1 < sub_args.len() {
                    max_chats = sub_args[i + 1].parse().unwrap_or(60);
                    i += 2;
                } else if (sub_args[i] == "--chat" || sub_args[i] == "--peer") && i + 1 < sub_args.len() {
                    chat = Some(sub_args[i + 1].clone());
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（{} 支持 --from/--since-last/--since-ts/--days/--per-chat/--chats/--chat）", sub_args[i], cmd);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if !(1..=200).contains(&per_chat) {
                eprintln!("--per-chat 范围 1..=200，收到 {}", per_chat);
                process::exit(1);
            }
            commands::cmd_digest(&mut conn, from_id, days, per_chat, max_chats, chat.as_deref(), proxy, since_last, since_ts, as_json)
        }
        "history" => {
            let mut peer = "self".to_string();
            let (mut limit, mut offset_id) = (20i32, 0i32);
            let (mut from_id, mut since, mut until) = (None, None, None);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--limit" && i + 1 < sub_args.len() {
                    limit = sub_args[i + 1].parse().unwrap_or(20);
                    i += 2;
                } else if (sub_args[i] == "--offset-id" || sub_args[i] == "--offset") && i + 1 < sub_args.len() {
                    offset_id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if (sub_args[i] == "--from" || sub_args[i] == "--from-id") && i + 1 < sub_args.len() {
                    from_id = sub_args[i + 1].parse::<u32>().ok();
                    i += 2;
                } else if sub_args[i] == "--since" && i + 1 < sub_args.len() {
                    since = Some(commands::parse_datetime(&sub_args[i + 1]).unwrap_or_else(|e| {
                        eprintln!("--since 参数错误: {}", e);
                        process::exit(1);
                    }));
                    i += 2;
                } else if sub_args[i] == "--until" && i + 1 < sub_args.len() {
                    until = Some(commands::parse_datetime(&sub_args[i + 1]).unwrap_or_else(|e| {
                        eprintln!("--until 参数错误: {}", e);
                        process::exit(1);
                    }));
                    i += 2;
                } else if sub_args[i] == "--days" && i + 1 < sub_args.len() {
                    let d: i64 = sub_args[i + 1].parse().unwrap_or(1);
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
                    since = if d <= 0 { None } else { Some((now - d * 86400) as u32) };
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（用 --help 看本命令支持的参数）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if !(1..=1000).contains(&limit) {
                eprintln!("--limit 必须在 1..=1000，收到 {}", limit);
                process::exit(1);
            }
            commands::cmd_history(&mut conn, &peer, limit, offset_id, from_id, since, until, as_json)
        }
        "get" => {
            let (mut peer, mut id) = (String::new(), 0i32);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--id" && i + 1 < sub_args.len() {
                    id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（get 支持 --peer/--id）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || id == 0 {
                eprintln!("用法: {} get --peer <名称/ID> --id <real_id>", bin);
                process::exit(1);
            }
            commands::cmd_get(&mut conn, &peer, id, as_json)
        }
        "export" => {
            let (mut peer, mut out, mut fmt) = (String::new(), String::new(), "txt".to_string());
            let (mut max, mut since, mut until, mut from_id) = (2000i32, None, None, None);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if (sub_args[i] == "--out" || sub_args[i] == "--file") && i + 1 < sub_args.len() {
                    out = sub_args[i + 1].clone();
                    i += 2;
                } else if (sub_args[i] == "--format" || sub_args[i] == "--fmt") && i + 1 < sub_args.len() {
                    fmt = sub_args[i + 1].to_lowercase();
                    i += 2;
                } else if sub_args[i] == "--max" && i + 1 < sub_args.len() {
                    max = sub_args[i + 1].parse().unwrap_or(2000);
                    i += 2;
                } else if sub_args[i] == "--since" && i + 1 < sub_args.len() {
                    since = Some(commands::parse_datetime(&sub_args[i + 1]).unwrap_or_else(|e| {
                        eprintln!("--since 参数错误: {}", e);
                        process::exit(1);
                    }));
                    i += 2;
                } else if sub_args[i] == "--until" && i + 1 < sub_args.len() {
                    until = Some(commands::parse_datetime(&sub_args[i + 1]).unwrap_or_else(|e| {
                        eprintln!("--until 参数错误: {}", e);
                        process::exit(1);
                    }));
                    i += 2;
                } else if sub_args[i] == "--days" && i + 1 < sub_args.len() {
                    let d: i64 = sub_args[i + 1].parse().unwrap_or(1);
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
                    since = if d <= 0 { None } else { Some((now - d * 86400) as u32) };
                    i += 2;
                } else if (sub_args[i] == "--from" || sub_args[i] == "--from-id") && i + 1 < sub_args.len() {
                    from_id = sub_args[i + 1].parse::<u32>().ok();
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（export 支持 --peer/--out/--format/--max/--days/--since/--until/--from）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || out.is_empty() {
                eprintln!("用法: {} export --peer <名称/ID> --out <文件> [--format txt|md|json|jsonl] [--max N]", bin);
                process::exit(1);
            }
            if !matches!(fmt.as_str(), "txt" | "md" | "json" | "jsonl") {
                eprintln!("--format 只支持 txt / md / json / jsonl，收到 {}", fmt);
                process::exit(1);
            }
            if !(1..=100000).contains(&max) {
                eprintln!("--max 必须在 1..=100000，收到 {}", max);
                process::exit(1);
            }
            commands::cmd_export(&mut conn, &peer, &out, &fmt, max, since, until, from_id, as_json)
        }
        "forward" => {
            let (mut peer, mut ids, mut to) = (String::new(), Vec::new(), String::new());
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--id" && i + 1 < sub_args.len() {
                    for p in sub_args[i + 1].split(',') {
                        if let Ok(v) = p.trim().parse::<i32>() {
                            ids.push(v);
                        }
                    }
                    i += 2;
                } else if sub_args[i] == "--to" && i + 1 < sub_args.len() {
                    to = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（forward 支持 --peer/--id/--to）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || ids.is_empty() || to.is_empty() {
                eprintln!("用法: {} forward --peer <源会话> --id <real_id>[,<id2>...] --to <目标会话>", bin);
                process::exit(1);
            }
            commands::cmd_forward(&mut conn, &peer, &ids, &to, as_json)
        }
        "chatinfo" => {
            let mut peer = String::new();
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() {
                eprintln!("用法: {} chatinfo --peer <名称/ID>", bin);
                process::exit(1);
            }
            commands::cmd_chatinfo(&mut conn, &peer, as_json)
        }
        "readall" => commands::cmd_readall(&mut conn, as_json),
        "send" => {
            let (mut peer, mut text, mut text_file) = (String::new(), String::new(), String::new());
            let (mut use_stdin, mut reply_to) = (false, None);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--text" && i + 1 < sub_args.len() {
                    text = sub_args[i + 1].clone();
                    i += 2;
                } else if (sub_args[i] == "--text-file" || sub_args[i] == "--file-text") && i + 1 < sub_args.len() {
                    text_file = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--stdin" {
                    use_stdin = true;
                    i += 1;
                } else if (sub_args[i] == "--reply-to" || sub_args[i] == "--reply") && i + 1 < sub_args.len() {
                    reply_to = sub_args[i + 1].parse().ok();
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（send 支持 --peer/--text/--text-file/--stdin/--reply-to）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if use_stdin {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf).unwrap_or_else(|e| {
                    eprintln!("读取 stdin 失败: {}", e);
                    process::exit(1);
                });
                text = buf;
            } else if !text_file.is_empty() {
                text = std::fs::read_to_string(&text_file).unwrap_or_else(|e| {
                    eprintln!("读取文件 '{}' 失败: {}", text_file, e);
                    process::exit(1);
                });
            }
            if peer.is_empty() || text.trim().is_empty() {
                eprintln!("用法: {} send --peer <名称/ID> --text <内容> [--reply-to <real_id>] | --text-file <路径> | --stdin", bin);
                process::exit(1);
            }
            commands::cmd_send(&mut conn, &peer, &text, reply_to, as_json)
        }
        "edit" => {
            let (mut peer, mut id, mut text, mut text_file) = (String::new(), 0i32, String::new(), String::new());
            let mut use_stdin = false;
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--id" && i + 1 < sub_args.len() {
                    id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if sub_args[i] == "--text" && i + 1 < sub_args.len() {
                    text = sub_args[i + 1].clone();
                    i += 2;
                } else if (sub_args[i] == "--text-file" || sub_args[i] == "--file-text") && i + 1 < sub_args.len() {
                    text_file = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--stdin" {
                    use_stdin = true;
                    i += 1;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（edit 支持 --peer/--id/--text/--text-file/--stdin）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if use_stdin {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf).unwrap_or_else(|e| {
                    eprintln!("读取 stdin 失败: {}", e);
                    process::exit(1);
                });
                text = buf;
            } else if !text_file.is_empty() {
                text = std::fs::read_to_string(&text_file).unwrap_or_else(|e| {
                    eprintln!("读取文件 '{}' 失败: {}", text_file, e);
                    process::exit(1);
                });
            }
            if peer.is_empty() || id == 0 || text.trim().is_empty() {
                eprintln!("用法: {} edit --peer <名称/ID> --id <ID> (--text <新内容> | --text-file <路径> | --stdin)", bin);
                process::exit(1);
            }
            commands::cmd_edit(&mut conn, &peer, id, &text, as_json)
        }
        "set-photo" => {
            let (mut peer, mut file) = (String::new(), String::new());
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--file" && i + 1 < sub_args.len() {
                    file = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（set-photo 支持 --peer/--file）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || file.is_empty() {
                eprintln!("用法: {} set-photo --peer <频道名/channel_ID> --file <图片路径>", bin);
                process::exit(1);
            }
            commands::cmd_set_photo(&mut conn, &peer, &file, as_json)
        }
        "pin" => {
            let (mut peer, mut id, mut unpin, mut silent) = (String::new(), 0i32, false, false);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--id" && i + 1 < sub_args.len() {
                    id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if sub_args[i] == "--unpin" {
                    unpin = true;
                    i += 1;
                } else if sub_args[i] == "--silent" {
                    silent = true;
                    i += 1;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（pin 支持 --peer/--id/--unpin/--silent）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || (!unpin && id <= 0) {
                eprintln!("用法: {} pin --peer <群名/channel_ID> --id <real_id> [--unpin] [--silent]", bin);
                process::exit(1);
            }
            commands::cmd_pin(&mut conn, &peer, id, unpin, silent, as_json)
        }
        "delete" => {
            let (mut peer, mut ids) = (String::new(), Vec::new());
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--id" && i + 1 < sub_args.len() {
                    for p in sub_args[i + 1].split(',') {
                        if let Ok(v) = p.trim().parse::<i32>() {
                            ids.push(v);
                        }
                    }
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（delete 支持 --peer/--id）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || ids.is_empty() {
                eprintln!("用法: {} delete --peer <名称/ID> --id <ID>[,<ID2>...]", bin);
                process::exit(1);
            }
            commands::cmd_delete(&mut conn, &peer, &ids, as_json)
        }
        "send-photo" | "send-media" => {
            let as_photo_only = cmd == "send-photo";
            let (mut peer, mut file, mut caption) = (String::new(), String::new(), String::new());
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--file" && i + 1 < sub_args.len() {
                    file = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--caption" && i + 1 < sub_args.len() {
                    caption = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（{} 支持 --peer/--file/--caption）", sub_args[i], cmd);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || file.is_empty() {
                eprintln!("用法: {} {} --peer <名称/ID> --file <路径> [--caption <文本>]", bin, cmd);
                process::exit(1);
            }
            commands::cmd_send_media(&mut conn, &peer, &file, &caption, as_photo_only, as_json)
        }
        "search" => {
            let (mut peer, mut query, mut limit, mut from_id, mut offset_id) = (None, String::new(), 20i32, None, 0i32);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = Some(sub_args[i + 1].clone());
                    i += 2;
                } else if sub_args[i] == "--query" && i + 1 < sub_args.len() {
                    query = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--limit" && i + 1 < sub_args.len() {
                    limit = sub_args[i + 1].parse().unwrap_or(20);
                    i += 2;
                } else if sub_args[i] == "--offset-id" && i + 1 < sub_args.len() {
                    offset_id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if (sub_args[i] == "--from" || sub_args[i] == "--from-id") && i + 1 < sub_args.len() {
                    from_id = Some(sub_args[i + 1].clone());
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（search 支持 --query/--peer/--from/--limit/--offset-id）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if query.is_empty() {
                eprintln!("用法: {} search --query <关键字> [--peer <名称/ID>] [--from <名称/ID>] [--limit N] [--offset-id N]", bin);
                process::exit(1);
            }
            if !(1..=1000).contains(&limit) {
                eprintln!("--limit 必须在 1..=1000，收到 {}", limit);
                process::exit(1);
            }
            commands::cmd_search(&mut conn, peer.as_deref(), &query, limit, from_id.as_deref(), offset_id, as_json)
        }
        "cgm" => {
            let (mut cid, mut cah, mut ids) = (0u32, 0u64, Vec::new());
            let mut i = 0;
            while i < sub_args.len() {
                match sub_args[i].as_str() {
                    "--id" if i + 1 < sub_args.len() => {
                        cid = sub_args[i + 1].parse().unwrap_or(0);
                        i += 2;
                    }
                    "--ah" if i + 1 < sub_args.len() => {
                        cah = u64::from_str_radix(sub_args[i + 1].trim_start_matches("0x"), 16).unwrap_or(0);
                        i += 2;
                    }
                    "--ids" if i + 1 < sub_args.len() => {
                        for p in sub_args[i + 1].split(',') {
                            if let Ok(v) = p.trim().parse() {
                                ids.push(v);
                            }
                        }
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            commands::cmd_cgm(&mut conn, cid, cah, &ids)
        }
        "save" => {
            if sub_args.len() < 2 {
                eprintln!("用法: {} save --peer <会话> [--id N ...] [--limit 20] [--since 2026-12-01] [--dir <目录>]", bin);
                process::exit(1);
            }
            let mut peer = String::new();
            let mut ids: Vec<i32> = Vec::new();
            let mut base_dir = config::default_save_dir();
            let mut limit: i32 = 20;
            let mut since: Option<i64> = None;
            let mut by_msg_date = false;
            let mut i = 0;
            while i < sub_args.len() {
                match sub_args[i].as_str() {
                    "--peer" if i + 1 < sub_args.len() => { peer = sub_args[i + 1].clone(); i += 2; }
                    "--id" if i + 1 < sub_args.len() => { if let Ok(v) = sub_args[i + 1].parse() { ids.push(v); } i += 2; }
                    "--dir" if i + 1 < sub_args.len() => { base_dir = sub_args[i + 1].clone(); i += 2; }
                    "--limit" if i + 1 < sub_args.len() => { limit = sub_args[i + 1].parse().unwrap_or(20); i += 2; }
                    "--since" if i + 1 < sub_args.len() => { since = commands::parse_datetime(&sub_args[i + 1]).ok().map(|v| v as i64); i += 2; }
                    "--dated" => { by_msg_date = true; i += 1; }
                    a if a.starts_with("--") => {
                        eprintln!("未知参数: {}（save 支持 --peer/--id/--dir/--limit/--since/--dated）", a);
                        process::exit(1);
                    }
                    _ => i += 1,
                }
            }
            commands::cmd_save(&mut conn, &peer, &ids, &base_dir, limit, since, by_msg_date, as_json)
        }
        "raw-getfile" => {
            if sub_args.len() < 2 {
                eprintln!("用法: {} raw-getfile --loc-hex <hex> [--out <路径>] [--limit 1024] [--offset <int32>]", bin);
                process::exit(1);
            }
            let (mut loc_hex, mut out, mut limit, mut start_off, mut once) = (String::new(), String::new(), 1024i32, 0i32, false);
            let mut i = 0;
            while i < sub_args.len() {
                match sub_args[i].as_str() {
                    "--offset" if i + 1 < sub_args.len() => { start_off = sub_args[i + 1].parse().unwrap_or(0); i += 2; }
                    "--once" => { once = true; i += 1; }
                    "--loc-hex" if i + 1 < sub_args.len() => { loc_hex = sub_args[i + 1].clone(); i += 2; }
                    "--out" if i + 1 < sub_args.len() => { out = sub_args[i + 1].clone(); i += 2; }
                    "--limit" if i + 1 < sub_args.len() => { limit = sub_args[i + 1].parse().unwrap_or(1024); i += 2; }
                    _ => i += 1,
                }
            }
            commands::cmd_raw_getfile(&mut conn, &loc_hex, &out, limit, 200 * 1024 * 1024, start_off, once)
        }
        "download" | "download-takeout" => {
            let is_takeout = cmd == "download-takeout";
            let (mut peer, mut id, mut out) = (String::new(), 0i32, String::new());
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--id" && i + 1 < sub_args.len() {
                    id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if (sub_args[i] == "--out" || sub_args[i] == "--file") && i + 1 < sub_args.len() {
                    out = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（{} 支持 --peer/--id/--out）", sub_args[i], cmd);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() || id == 0 {
                eprintln!("用法: {} {} --peer <名称/ID> --id <real_id> [--out <保存路径>]", bin, cmd);
                process::exit(1);
            }
            if is_takeout {
                commands::cmd_download_takeout(&mut conn, &peer, id, &out, as_json)
            } else {
                commands::cmd_download(&mut conn, &peer, id, &out, as_json)
            }
        }
        "download-self" => {
            let mut peer = String::new();
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（download-self 支持 --peer）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() {
                eprintln!("用法: {} download-self --peer <名称/ID>", bin);
                process::exit(1);
            }
            commands::cmd_download_self(&mut conn, &peer, as_json)
        }
        "members" => {
            let (mut peer, mut limit) = (String::new(), 50i32);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--limit" && i + 1 < sub_args.len() {
                    limit = sub_args[i + 1].parse().unwrap_or(50);
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（members 支持 --peer/--limit）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() {
                eprintln!("用法: {} members --peer \"群名\" [--limit N]", bin);
                process::exit(1);
            }
            if !(1..=200).contains(&limit) {
                eprintln!("--limit 必须在 1..=200，收到 {}", limit);
                process::exit(1);
            }
            commands::cmd_members(&mut conn, &peer, limit, as_json)
        }
        "pinned" => commands::cmd_pinned(&mut conn, as_json),
        "unread" => commands::cmd_unread(&mut conn, as_json),
        "mentions" => {
            let (mut peer, mut limit) = (String::new(), 20i32);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--limit" && i + 1 < sub_args.len() {
                    limit = sub_args[i + 1].parse().unwrap_or(20);
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（mentions 支持 --peer/--limit）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() {
                eprintln!("用法: {} mentions --peer \"群名\" [--limit N]", bin);
                process::exit(1);
            }
            if !(1..=1000).contains(&limit) {
                eprintln!("--limit 必须在 1..=1000，收到 {}", limit);
                process::exit(1);
            }
            commands::cmd_mentions(&mut conn, &peer, limit, as_json)
        }
        "read" => {
            let (mut peer, mut max_id) = (String::new(), 0i32);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--max-id" && i + 1 < sub_args.len() {
                    max_id = sub_args[i + 1].parse().unwrap_or(0);
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（read 支持 --peer/--max-id）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if peer.is_empty() {
                eprintln!("用法: {} read --peer \"群名\" [--max-id N]", bin);
                process::exit(1);
            }
            commands::cmd_read(&mut conn, &peer, max_id, as_json)
        }
        "groups" => commands::cmd_groups(&mut conn, as_json),
        "draft" => {
            let (mut peer, mut text) = (None, None);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = Some(sub_args[i + 1].clone());
                    i += 2;
                } else if sub_args[i] == "--text" && i + 1 < sub_args.len() {
                    text = Some(sub_args[i + 1].clone());
                    i += 2;
                } else {
                    eprintln!("未知参数: {}（draft 只接受 --peer/--text）", sub_args[i]);
                    process::exit(1);
                }
            }
            commands::cmd_draft(&mut conn, peer.as_deref(), text.as_deref(), as_json)
        }
        "watch" => {
            let mut peer = "self".to_string();
            let (mut limit, mut interval, mut timeout) = (20i32, 2.0f64, 60.0f64);
            let (mut from_id, mut watch_all, mut log_enabled) = (None, false, false);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--all" {
                    watch_all = true;
                    i += 1;
                } else if sub_args[i] == "--log" {
                    log_enabled = true;
                    i += 1;
                } else if (sub_args[i] == "--from" || sub_args[i] == "--from-id") && i + 1 < sub_args.len() {
                    from_id = sub_args[i + 1].parse::<u32>().ok();
                    i += 2;
                } else if sub_args[i] == "--limit" && i + 1 < sub_args.len() {
                    limit = sub_args[i + 1].parse().unwrap_or(20);
                    i += 2;
                } else if sub_args[i] == "--interval" && i + 1 < sub_args.len() {
                    interval = sub_args[i + 1].parse().unwrap_or(2.0);
                    i += 2;
                } else if sub_args[i] == "--timeout" && i + 1 < sub_args.len() {
                    timeout = sub_args[i + 1].parse().unwrap_or(60.0);
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（watch 支持 --peer/--all/--log/--from/--limit/--interval/--timeout）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            let interval = interval.max(0.5);
            let timeout = if timeout <= 0.0 { 0.5 } else { timeout };
            if !(1..=1000).contains(&limit) {
                eprintln!("--limit 必须在 1..=1000，收到 {}", limit);
                process::exit(1);
            }
            if !watch_all && peer == "self" && !sub_args.iter().any(|a| a == "--peer") {
                eprintln!("用法: {} watch --peer <名称/ID> [--from <user_id>] [--interval S] [--timeout S] | --all [--log]", bin);
                process::exit(1);
            }
            commands::cmd_watch(&mut conn, &peer, limit, interval, timeout, from_id, watch_all, log_enabled, as_json)
        }
        "revoke" => {
            let (mut peer, mut limit, mut all_peers) = (String::new(), 200i32, false);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--all" {
                    all_peers = true;
                    i += 1;
                } else if sub_args[i] == "--limit" && i + 1 < sub_args.len() {
                    limit = sub_args[i + 1].parse().unwrap_or_else(|_| {
                        eprintln!("--limit 必须是数字，收到 {}", sub_args[i + 1]);
                        process::exit(1);
                    });
                    i += 2;
                } else {
                    eprintln!("未知参数: {}（revoke 只接受 --peer/--all/--limit）", sub_args[i]);
                    process::exit(1);
                }
            }
            if peer.is_empty() && !all_peers {
                eprintln!("用法: {} revoke (--peer <会话> | --all) [--limit N]", bin);
                process::exit(1);
            }
            if !(1..=1000).contains(&limit) {
                eprintln!("--limit 必须在 1..=1000，收到 {}", limit);
                process::exit(1);
            }
            commands::cmd_revoke(&mut conn, &peer, limit, all_peers, as_json)
        }
        "diff" => {
            let (mut seconds, mut pts_arg) = (None, None);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--seconds" && i + 1 < sub_args.len() {
                    seconds = sub_args[i + 1].parse().ok();
                    i += 2;
                } else if sub_args[i] == "--pts" && i + 1 < sub_args.len() {
                    pts_arg = sub_args[i + 1].parse().ok();
                    i += 2;
                } else {
                    eprintln!("未知参数: {}（diff 只接受 --seconds/--pts）", sub_args[i]);
                    process::exit(1);
                }
            }
            commands::cmd_diff(&mut conn, seconds, pts_arg, as_json)
        }
        "typing" => {
            let (mut peer, mut upload) = (String::new(), false);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = sub_args[i + 1].clone();
                    i += 2;
                } else if sub_args[i] == "--upload" {
                    upload = true;
                    i += 1;
                } else {
                    eprintln!("未知参数: {}（typing 只接受 --peer/--upload）", sub_args[i]);
                    process::exit(1);
                }
            }
            if peer.is_empty() {
                eprintln!("用法: {} typing --peer <名称/ID> [--upload]", bin);
                process::exit(1);
            }
            commands::cmd_typing(&mut conn, &peer, upload, as_json)
        }
        "live" => {
            let (mut seconds, mut direct) = (None, false);
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--seconds" && i + 1 < sub_args.len() {
                    seconds = sub_args[i + 1].parse().ok();
                    i += 2;
                } else if sub_args[i] == "--direct" {
                    direct = true;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            let conn_opt = if direct { Some(&mut conn) } else { None };
            commands::cmd_live(conn_opt, seconds, as_json)
        }
        "daemon" => {
            let (mut interval, mut sweep) = (20.0f64, 12u32);
            let mut watch_ids = profile.default_watch_ids.clone();
            let mut i = 0;
            while i < sub_args.len() {
                if (sub_args[i] == "--watch-ids" || (profile.allow_boss_alias && sub_args[i] == "--boss-id"))
                    && i + 1 < sub_args.len()
                {
                    watch_ids = sub_args[i + 1]
                        .split(',')
                        .filter_map(|s| s.trim().parse::<u32>().ok())
                        .collect();
                    i += 2;
                } else if sub_args[i] == "--interval" && i + 1 < sub_args.len() {
                    interval = sub_args[i + 1].parse().unwrap_or_else(|_| {
                        eprintln!("--interval 必须是秒数，收到 {}", sub_args[i + 1]);
                        process::exit(1);
                    });
                    i += 2;
                } else if sub_args[i] == "--sweep" && i + 1 < sub_args.len() {
                    sweep = sub_args[i + 1].parse().unwrap_or_else(|_| {
                        eprintln!("--sweep 必须是轮数，收到 {}", sub_args[i + 1]);
                        process::exit(1);
                    });
                    i += 2;
                } else {
                    eprintln!("未知参数: {}（daemon 接受 --interval/--sweep/--watch-ids/--autostart/--autostart-remove）", sub_args[i]);
                    process::exit(1);
                }
            }
            if !(5.0..=600.0).contains(&interval) {
                eprintln!("--interval 必须在 5..=600 秒，收到 {}", interval);
                process::exit(1);
            }
            if sweep > 1000 {
                eprintln!("--sweep 必须在 0..=1000 轮，收到 {}", sweep);
                process::exit(1);
            }
            commands::cmd_daemon(&mut conn, interval, sweep, &watch_ids)
        }
        "rpc" => {
            if sub_args.is_empty() {
                eprintln!("用法: {} rpc <METHOD> [--peer <名称/ID>] [--arg name=value]...", bin);
                process::exit(1);
            }
            let method = sub_args[0].clone();
            let (mut peer, mut rpc_args) = (None, Vec::new());
            let mut i = 1;
            while i < sub_args.len() {
                if sub_args[i] == "--peer" && i + 1 < sub_args.len() {
                    peer = Some(sub_args[i + 1].clone());
                    i += 2;
                } else if sub_args[i] == "--arg" && i + 1 < sub_args.len() {
                    let spec = sub_args[i + 1].clone();
                    let (k, v) = spec.split_once('=').unwrap_or_else(|| {
                        eprintln!("--arg 必须是 name=value");
                        process::exit(1);
                    });
                    rpc_args.push((k.to_string(), v.to_string()));
                    i += 2;
                } else {
                    i += 1;
                }
            }
            commands::cmd_rpc(&mut conn, &method, peer.as_deref(), &rpc_args, as_json)
        }
        "dialogs" => {
            let mut limit = 20i32;
            let mut i = 0;
            while i < sub_args.len() {
                if sub_args[i] == "--limit" && i + 1 < sub_args.len() {
                    limit = sub_args[i + 1].parse().unwrap_or(20);
                    i += 2;
                } else if sub_args[i].starts_with("--") {
                    eprintln!("未知参数: {}（dialogs 支持 --limit）", sub_args[i]);
                    process::exit(1);
                } else {
                    i += 1;
                }
            }
            if !(1..=1000).contains(&limit) {
                eprintln!("--limit 必须在 1..=1000，收到 {}", limit);
                process::exit(1);
            }
            commands::cmd_dialogs(&mut conn, limit, as_json)
        }
        other => {
            eprintln!("未知子命令: {}", other);
            print_help(&profile);
            process::exit(1);
        }
    };

    if let Err(e) = res {
        eprintln!("执行失败: {}", e);
        process::exit(1);
    }
}
