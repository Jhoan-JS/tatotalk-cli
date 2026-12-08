use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// 11. watch — 实时轮询监听新消息
// ---------------------------------------------------------------------------
pub fn cmd_watch(
    conn: &mut PotatoConnection,
    peer_arg: &str,
    limit: i32,
    interval_secs: f64,
    timeout_secs: f64,
    from_filter: Option<u32>,
    watch_all: bool,
    log_enabled: bool,
    as_json: bool,
) -> Result<(), String> {
    if watch_all {
        return cmd_watch_all(conn, limit, interval_secs, timeout_secs, from_filter, log_enabled, as_json);
    }
    let (spec, access_hash) = resolve_or_name(conn, peer_arg)?;

    fn fetch(
        conn: &mut PotatoConnection,
        spec: &str,
        ah: u64,
        limit: i32,
    ) -> Result<(Vec<types::MessageItem>, NameMap), String> {
        let mut w = TLWriter::new();
        w.ctor(schema::find_ctor("messages.getHistory").unwrap());
        write_input_peer(&mut w, spec, ah)?;
        w.int(0); w.int(0); w.int(0); w.int(limit);
        w.int(0); w.int(0); w.int(0);
        let raw = conn.invoke(&w.build())?;
        let names = name_map_from_container(&raw);
        let msgs = types::parse_messages_container(&raw)?;
        Ok((msgs, names))
    }

    // 防撤回/编辑对照，设计见 docs/06-msglog-antirevoke.md：
    // 以前用 (id,date,text64,len) 复合键去重 —— 编辑过的消息被当「新消息」刷出且看不出原文。
    // 现在按 real_id 聚合：新 id = 新消息；同 id 文本变 = 编辑事件（旧→新）；
    // 上轮窗口有、本轮窗口内缺 = 疑似撤回（带最后已知内容）。
    // --log：新消息落日志第一版、编辑落新版本（append-only 版本史）。
    let mut known_ids: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let mut prev_window: Option<(
        std::collections::HashSet<u32>,
        std::collections::HashMap<u32, types::MessageItem>,
    )> = None;
    let mut seeded = false;
    let mut first_seed = true;
    match fetch(conn, &spec, access_hash, limit) {
        Ok((msgs, _)) => {
            for m in &msgs {
                known_ids.insert(m.real_id, m.text.clone());
                if log_enabled && first_seed {
                    let _ = log_message(&spec, m);
                }
            }
            first_seed = false;
            seeded = true;
        }
        Err(e) => {
            if !as_json {
                eprintln!("seed failed: {}（循环内会重试）", e);
            }
        }
    }

    // JSON 模式也要有启动头 —— 否则 AI 无法确认「已经开始监听」，
    // 只会看到一段空白然后以为命令没跑起来。
    if as_json {
        println!(
            "{{\"event\":\"watching\",\"peer\":\"{}\",\"seeded\":{},\"interval\":{},\"timeout\":{},\"from\":{}}}",
            spec,
            known_ids.len(),
            interval_secs,
            timeout_secs,
            from_filter.map(|v| v.to_string()).unwrap_or_else(|| "null".into())
        );
    } else {
        println!(
            "=== watching {} (seen {}, interval {}s, timeout {}s) ===",
            spec,
            known_ids.len(),
            interval_secs,
            timeout_secs
        );
    }

    let start = SystemTime::now();
    while SystemTime::now().duration_since(start).unwrap().as_secs_f64() < timeout_secs {
        std::thread::sleep(std::time::Duration::from_millis((interval_secs * 1000.0) as u64));
        // 播种失败时先补播种，成功前不把历史当新消息
        if !seeded {
            match fetch(conn, &spec, access_hash, limit) {
                Ok((msgs, _)) => {
                    for m in &msgs {
                        known_ids.insert(m.real_id, m.text.clone());
                        if log_enabled && first_seed {
                            let _ = log_message(&spec, m);
                        }
                    }
                    first_seed = false;
                    seeded = true;
                }
                Err(_) => continue,
            }
        }
        match fetch(conn, &spec, access_hash, limit) {
            Ok((msgs, names)) => {
                let cur_ids: std::collections::HashSet<u32> =
                    msgs.iter().map(|m| m.real_id).collect();
                let cur_floor = msgs.iter().map(|m| m.real_id).min().unwrap_or(0);

                // 分类：新消息 / 编辑（编辑 = 同 id 文本变化）；--log 顺带落盘
                let mut fresh: Vec<&types::MessageItem> = Vec::new();
                let mut edited: Vec<(String, &types::MessageItem)> = Vec::new();
                for m in &msgs {
                    match known_ids.get(&m.real_id) {
                        Some(old) if old.trim() != m.text.trim() => {
                            if log_enabled {
                                let _ = log_message(&spec, m); // 编辑落新版本
                            }
                            edited.push((old.clone(), m));
                        }
                        Some(_) => {}
                        None => {
                            if log_enabled {
                                let _ = log_message(&spec, m); // 新消息落第一版
                            }
                            fresh.push(m);
                        }
                    }
                }
                // 撤回推断：上轮窗口有、本轮窗口内缺（首轮无基线不判）
                let mut deleted: Vec<types::MessageItem> = Vec::new();
                if let Some((prev_ids, prev_msgs)) = &prev_window {
                    for id in prev_ids {
                        if *id >= cur_floor && !cur_ids.contains(id) {
                            if let Some(pm) = prev_msgs.get(id) {
                                deleted.push(pm.clone());
                            }
                        }
                    }
                }
                deleted.sort_by_key(|m| std::cmp::Reverse(m.real_id));
                // 更新基线
                for m in &msgs {
                    known_ids.insert(m.real_id, m.text.clone());
                }
                prev_window = Some((
                    cur_ids,
                    msgs.iter().map(|m| (m.real_id, m.clone())).collect(),
                ));

                // --from 过滤：只报指定发送者的事件
                if let Some(f) = from_filter {
                    fresh.retain(|m| m.from_id == f);
                    edited.retain(|(_, m)| m.from_id == f);
                    deleted.retain(|m| m.from_id == f);
                }
                if !fresh.is_empty() {
                    if as_json {
                        for m in &fresh {
                            let media_json = if m.media.is_empty() {
                                "null".to_string()
                            } else {
                                format!("\"{}\"", json_escape(&m.media))
                            };
                            let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
                            println!(
                                "{{\"event\":\"new_message\",\"real_id\":{},\"date\":\"{}\",\"peer\":\"{}_{}\",\"from_id\":{},\"from_name\":\"{}\",\"reply_to\":{},\"text\":\"{}\",\"media\":{}}}",
                                m.real_id, format_ts(m.date_unix), m.peer.ptype, m.peer.id,
                                m.from_id, json_escape(from_name), reply_json(m),
                                json_escape(&m.text), media_json
                            );
                        }
                    } else {
                        println!("=== {} new message(s) ===", fresh.len());
                        for m in &fresh {
                            println!(
                                "[{}] {}  {}_{}  from:{}{}",
                                m.real_id,
                                format_ts(m.date_unix),
                                m.peer.ptype,
                                m.peer.id,
                                human_from_id(&names, m.from_id),
                                reply_disp(m)
                            );
                            println!("    {}", display_text(m).replace('\n', "\n    "));
                            println!();
                        }
                        println!(
                            "(new at {})",
                            format_ts(
                                SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .unwrap()
                                    .as_secs() as u32
                            )
                        );
                    }
                }
                if !edited.is_empty() {
                    if as_json {
                        for (old, m) in &edited {
                            println!(
                                "{{\"event\":\"edited\",\"real_id\":{},\"from_id\":{},\"old_text\":\"{}\",\"new_text\":\"{}\"}}",
                                m.real_id,
                                m.from_id,
                                json_escape(old),
                                json_escape(&m.text)
                            );
                        }
                    } else {
                        println!("=== {} edited ===", edited.len());
                        for (old, m) in &edited {
                            println!("[{}] 已编辑 from:{}", m.real_id, human_from_id(&names, m.from_id));
                            println!("    旧: {}", old.replace('\n', " / "));
                            println!("    新: {}", m.text.replace('\n', " / "));
                        }
                    }
                }
                if !deleted.is_empty() {
                    if as_json {
                        for m in &deleted {
                            println!(
                                "{{\"event\":\"deleted\",\"real_id\":{},\"from_id\":{},\"date\":\"{}\",\"text\":\"{}\"}}",
                                m.real_id,
                                m.from_id,
                                format_ts(m.date_unix),
                                json_escape(&m.text)
                            );
                        }
                    } else {
                        println!("=== {} deleted（疑似撤回，内容为最后已知版本）===", deleted.len());
                        for m in &deleted {
                            println!(
                                "[{}] 疑似撤回 from:{} {}",
                                m.real_id,
                                human_from_id(&names, m.from_id),
                                format_ts(m.date_unix)
                            );
                            println!("    {}", display_text(m).replace('\n', " / "));
                        }
                    }
                }
            }
            Err(e) => {
                if !as_json {
                    eprintln!("poll error: {}", e);
                }
            }
        }
    }
    Ok(())
}


/// daemon 主循环进度（unix 秒）。看门线程据此判定卡死并自退。
pub static DAEMON_PROGRESS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// daemon 启动阶段日志：启动期卡死时能看出卡在哪一步。
/// 每次 daemon 启动截断重写，正常进入主循环后只剩 4~5 行，不会膨胀。
fn phase_path() -> Option<std::path::PathBuf> {
    let p = crate::config::data_dir()?;
    std::fs::create_dir_all(&p).ok()?;
    Some(p.join("daemon-phase.log"))
}

pub fn daemon_phase_start() {
    if let Some(p) = phase_path() {
        let _ = std::fs::write(&p, "");
    }
}

pub fn daemon_phase(msg: &str) {
    let Some(p) = phase_path() else { return };
    use std::io::Write;
    let line = format!("{} pid={} {}
", format_ts(epoch_now() as u32), std::process::id(), msg);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.write_all(line.as_bytes());
    }
}

pub(super) fn epoch_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// daemon 看门线程：主循环 180 秒无进展就自退（退出码 2），由外部守护进程重启。
#[allow(dead_code)]
pub fn arm_daemon_watchdog() {
    spawn_daemon_watchdog();
}

fn spawn_daemon_watchdog() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ARMED: AtomicBool = AtomicBool::new(false);
    if ARMED.swap(true, Ordering::SeqCst) {
        return; // 已武装过，避免重复线程
    }
    DAEMON_PROGRESS.store(epoch_now(), Ordering::Relaxed);
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
        let last = DAEMON_PROGRESS.load(Ordering::Relaxed);
        if epoch_now().saturating_sub(last) > 180 {
            eprintln!("[daemon] 主循环 180 秒无进展（疑似卡死），主动退出以便自愈");
            std::process::exit(2);
        }
    });
}

fn drain_daemon_rpc(
    conn: &mut PotatoConnection,
    rpc_rx: Option<&std::sync::mpsc::Receiver<crate::daemon_rpc::PendingRpc>>,
) {
    let Some(rx) = rpc_rx else { return };
    while let Ok(job) = rx.try_recv() {
        DAEMON_PROGRESS.store(epoch_now(), std::sync::atomic::Ordering::Relaxed);
        let op = job.req.get("op").and_then(|v| v.as_str()).unwrap_or("");
        let resp = match op {
            "send" => {
                let peer = job.req.get("peer").and_then(|v| v.as_str()).unwrap_or("");
                let text = job.req.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let reply_to = job
                    .req
                    .get("reply_to")
                    .and_then(|v| v.as_i64())
                    .map(|v| v as i32);
                match send_message_inner(conn, peer, text, reply_to) {
                    Ok((spec, real_id, verdict)) => serde_json::json!({
                        "ok": true,
                        "status": "sent",
                        "target": spec,
                        "real_id": real_id,
                        "reply_to": reply_to,
                        "response": verdict,
                    }),
                    Err(e) => serde_json::json!({"ok": false, "error": e}),
                }
            }
            "edit" => {
                let peer = job.req.get("peer").and_then(|v| v.as_str()).unwrap_or("");
                let msg_id = job.req.get("msg_id").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let text = job.req.get("text").and_then(|v| v.as_str()).unwrap_or("");
                match edit_message_inner(conn, peer, msg_id, text) {
                    Ok((spec, verdict)) => serde_json::json!({
                        "ok": true,
                        "status": "edited",
                        "target": spec,
                        "msg_id": msg_id,
                        "response": verdict,
                    }),
                    Err(e) => serde_json::json!({"ok": false, "error": e}),
                }
            }
            "history" => {
                let peer = job.req.get("peer").and_then(|v| v.as_str()).unwrap_or("self");
                let limit = job.req.get("limit").and_then(|v| v.as_i64()).unwrap_or(20) as i32;
                let offset_id = job.req.get("offset_id").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let from_id = job.req.get("from_id").and_then(|v| v.as_u64()).map(|v| v as u32);
                let since = job.req.get("since").and_then(|v| v.as_u64()).map(|v| v as u32);
                let until = job.req.get("until").and_then(|v| v.as_u64()).map(|v| v as u32);
                match fetch_history_json(conn, peer, limit, offset_id, from_id, since, until) {
                    Ok(s) => serde_json::json!({"ok": true, "json": s}),
                    Err(e) => serde_json::json!({"ok": false, "error": e}),
                }
            }
            _ => serde_json::json!({"ok": false, "error": format!("unknown op: {}", op)}),
        };
        let _ = job.reply.send(resp);
    }
}

/// 墙钟计时的等待循环：
/// 1) 用 `Instant::now()` 严格按墙钟计量剩余等待时间；`poll_updates` 在断连（10053/10054）
///    微秒级返错时补睡剩余时间片，彻底杜绝 100% CPU 热循环；
/// 2) 期间每 ~150ms 检查一次本机 `daemon_rpc` 队列，让短命令复用 daemon 单连接执行（<100ms 零互踢）。
fn sleep_with_activities(
    conn: &mut PotatoConnection,
    secs: f64,
    rpc_rx: Option<&std::sync::mpsc::Receiver<crate::daemon_rpc::PendingRpc>>,
) {
    let total = std::time::Duration::from_secs_f64(secs.max(0.0));
    let start = std::time::Instant::now();
    while start.elapsed() < total {
        drain_daemon_rpc(conn, rpc_rx);
        let rem = total.saturating_sub(start.elapsed());
        if rem.is_zero() {
            break;
        }
        let slice = rem.min(std::time::Duration::from_millis(200));
        let t0 = std::time::Instant::now();
        let poll_res = conn.poll_updates(slice.as_millis().max(1) as u64);
        let raws = conn.drain_updates();
        if !raws.is_empty() {
            record_update_raws(&raws);
            let mut acts = Vec::new();
            for raw in &raws {
                acts.extend(types::parse_activities(raw));
                if let Some(d) = types::parse_draft(raw) {
                    let spec = types::peer_spec(d.ptype, d.peer_id);
                    let _ = record_draft(&spec, d.peer_id, &d.text);
                }
            }
            if !acts.is_empty() {
                let _ = record_activities(&acts);
            }
        }
        // 关键：socket 异常导致 poll_updates 瞬间返回 Err 时，必须补睡剩余时间片防 100% CPU 空转
        if poll_res.is_err() {
            let spent = t0.elapsed();
            if spent < slice {
                std::thread::sleep(slice - spent);
            }
        }
    }
    drain_daemon_rpc(conn, rpc_rx);
}


/// 有变化的会话再拉最近几条，去重后输出（支持 --from 过滤）。
/// watch --all 与 daemon 共用的轮询核心（防屎山：单一实现，两种入口）。
/// deadline=None 表示常驻不退出；daemon_mode=true 时不打印消息、每轮写 daemon.json 状态。
fn watch_all_core(
    conn: &mut PotatoConnection,
    limit: i32,
    interval_secs: f64,
    from_filter: Option<u32>,
    log_enabled: bool,
    deadline: Option<f64>,
    as_json: bool,
    daemon_mode: bool,
    sweep_every: u32,
    boss_ids: &[u32],
) -> Result<(), String> {
    // 顶层 dialog_snapshot（revoke --all / daemon 巡检 / watch --all 共用同一实现）

    // 去重键必须带 peer —— real_id 在不同会话里会撞
    fn key_all(ptype: &str, id: u32, m: &types::MessageItem) -> (String, u32, u32, u32, usize) {
        (ptype.to_string(), id, m.real_id, m.date_unix, m.text.len())
    }

    let mut seen: std::collections::HashSet<(String, u32, u32, u32, usize)> =
        std::collections::HashSet::new();
    // 每会话消息水位：daemon/watch 重启后首轮把整个窗口当新消息刷出
    // → feed 误报新发言、msglog 版本数虚增。u32::MAX = 尚未初始化。
    // 水位 = (date, real_id)：同一秒连发多条时只按 date 比较会吞掉第二条（实测踩过）
    let mut watermarks: std::collections::HashMap<String, (u32, u32)> = std::collections::HashMap::new();
    let mut ah_map: std::collections::HashMap<(&'static str, u32), u64> =
        std::collections::HashMap::new();
    let mut nm_map: std::collections::HashMap<(&'static str, u32), String> =
        std::collections::HashMap::new();
    let mut tops: std::collections::HashMap<(String, u32), u32> = std::collections::HashMap::new();
    // 2026-11-19 修：播种失败时 tops 为空 → 第一次轮询所有会话的 top 都「变了」，
    // 整个会话列表的历史全被当新消息刷出。失败后循环内重试播种。
    let mut seeded = false;

    // 启动播种：若启用了 --log 且本地已有 msglog，按 msglog 最大 real_id 播种 tops，
    // 而不是盲目塞进服务端当前 top_message —— 否则停机期间到达的消息在重启后会因
    // `d.top_message == old_top` 被永久跳过，直到该群再发下一条消息才被顺带补采（2026-11-27 事故）。
    let seed_top_for = |d: &types::DialogItem| -> u32 {
        if log_enabled {
            let spec = format!("{}_{}", d.ptype, d.peer_id);
            if let Ok(l) = read_peer_log(&spec) {
                if let Some(max_rid) = l.values().map(|e| e.real_id).max() {
                    return max_rid;
                }
            }
        }
        d.top_message
    };

    match dialog_snapshot(conn) {
        Ok((items, ah, nm)) => {
            ah_map = ah;
            nm_map = nm;
            for d in &items {
                tops.insert((d.ptype.to_string(), d.peer_id), seed_top_for(d));
            }
            seeded = true;
        }
        Err(e) => {
            if !as_json {
                eprintln!("seed failed: {}（循环内会重试）", e);
            }
        }
    }

    if daemon_mode {
        // daemon 静默启动：状态看 daemon.json，不往 stdout 喷（隐藏窗口里没人看）
    } else if as_json {
        println!(
            "{{\"event\":\"watching_all\",\"dialogs\":{},\"interval\":{},\"timeout\":{},\"from\":{}}}",
            tops.len(),
            interval_secs,
            deadline.unwrap_or(0.0),
            from_filter.map(|v| v.to_string()).unwrap_or_else(|| "null".into())
        );
    } else {
        println!(
            "=== watching all dialogs ({} 个会话, interval {}s, timeout {}s) ===",
            tops.len(),
            interval_secs,
            deadline.unwrap_or(0.0)
        );
    }

    let start = SystemTime::now();
    let mut logged_total = 0usize;
    let mut sweep_counter = 0u32;
    // peers.json（会话名映射）周期刷新：daemon 启动时写一次，此后每 30 分钟补一次，
    // 新建群/新好友可即时显示可读会话名
    let mut last_peers_write = if daemon_mode { epoch_now() } else { 0 };
    const PEERS_REFRESH_SECS: u64 = 1800;
    // 连接自愈：快照连续失败 N 次 → 重连（旧连接可能已被服务端/代理半关，
    // 表现为 CPU 空转 + daemon.json 停更）
    let mut snap_fails: u32 = 0;
    const SNAP_FAIL_RECONNECT: u32 = 4;
    let status_path = crate::config::data_dir().map(|p| p.join("daemon.json"));
    // daemon 模式启用本机 127.0.0.1 单连接复用 RPC，让 send/history 复用常驻连接、零互踢
    let rpc_rx = if daemon_mode {
        crate::daemon_rpc::start_server()
    } else {
        None
    };

    while match deadline {
        Some(t) => SystemTime::now().duration_since(start).unwrap().as_secs_f64() < t,
        None => true,
    } {
        DAEMON_PROGRESS.store(epoch_now(), std::sync::atomic::Ordering::Relaxed);
        drain_daemon_rpc(conn, rpc_rx.as_ref());
        if daemon_mode && epoch_now().saturating_sub(last_peers_write) >= PEERS_REFRESH_SECS {
            last_peers_write = epoch_now();
            match write_peers_json(conn) {
                Ok(n) => println!("[daemon] peers.json 周期刷新：{} 个会话", n),
                Err(e) => eprintln!("[daemon] peers.json 刷新失败: {}", e),
            }
        }
        // 等下一轮；期间顺带收服务端推送的 typing/upload 并服务本机单连接 RPC
        sleep_with_activities(conn, interval_secs, rpc_rx.as_ref());
        // 播种失败时先补播种（拿各会话 top 基线），成功前不报新消息
        if !seeded {
            match dialog_snapshot(conn) {
                Ok((items, ah, nm)) => {
                    ah_map = ah;
                    nm_map = nm;
                    for d in &items {
                        tops.insert((d.ptype.to_string(), d.peer_id), seed_top_for(d));
                    }
                    seeded = true;
                }
                Err(_) => continue,
            }
        }
        let (items, ah, nm) = match dialog_snapshot(conn) {
            Ok(v) => {
                snap_fails = 0;
                v
            }
            Err(e) => {
                snap_fails += 1;
                if !as_json || daemon_mode {
                    eprintln!(
                        "[daemon] 快照失败 {}/{}: {}",
                        snap_fails, SNAP_FAIL_RECONNECT, e
                    );
                }
                if snap_fails >= SNAP_FAIL_RECONNECT {
                    snap_fails = 0;
                    eprintln!("[daemon] 连续快照失败，重连 DC 后重试");
                    if let Err(re) = conn.reconnect_full(15) {
                        eprintln!("[daemon] 重连失败（下轮再试）: {}", re);
                        std::thread::sleep(std::time::Duration::from_secs(5));
                    }
                }
                continue;
            }
        };
        for (k, v) in ah {
            ah_map.insert(k, v);
        }
        for (k, v) in nm {
            nm_map.insert(k, v);
        }

        for d in &items {
            let ktop = (d.ptype.to_string(), d.peer_id);
            let old_top = tops.get(&ktop).copied().unwrap_or(0);
            if d.top_message == old_top {
                continue;
            }
            tops.insert(ktop.clone(), d.top_message);
            let spec = format!("{}_{}", d.ptype, d.peer_id);
            let a = ah_map.get(&(d.ptype, d.peer_id)).copied().unwrap_or(0);
            let chat_name = nm_map.get(&(d.ptype, d.peer_id)).cloned().unwrap_or_default();
            let mut fresh: Vec<types::MessageItem> = Vec::new();
            let mut names: std::collections::HashMap<(&str, u32), String> = std::collections::HashMap::new();
            // 首次见到该会话：水位取自 msglog 最新 (date, real_id)（跨进程重启保留）；
            // 无日志 = 首跑 → 水位取当前窗口最大（历史全算基线，不报）。
            let wm = watermarks.entry(spec.clone()).or_insert((u32::MAX, 0));
            let first_run = *wm == (u32::MAX, 0);
            if first_run {
                // 先用 msglog 恢复；恢复不到就置 (0,0)，由第一页最大值兜底（历史全算基线，见循环内）
                *wm = read_peer_log(&spec)
                    .ok()
                    .and_then(|l| l.values().map(|e| (e.date, e.real_id)).max())
                    .unwrap_or((0, 0));
            }
            let mut wm_date = wm.0;
            let mut wm_rid = wm.1;
            // 回读水位之后的全部消息（分页，到水位为止，上限 100 页=2000 条）：停机积压不再丢历史
            {
                let mut page_offset = 0i32;
                let mut pages = 0u32;
                loop {
                    // 每页报一次进展：极端积压（36 会话×10 页）单轮可能逼近 180s 看门阈值，
                    // 不刷新会被误判"无进展"而自退，形成反复重启
                    DAEMON_PROGRESS.store(epoch_now(), std::sync::atomic::Ordering::Relaxed);
                    let mut w2 = TLWriter::new();
                    w2.ctor(schema::find_ctor("messages.getHistory").unwrap());
                    if write_input_peer(&mut w2, &spec, a).is_err() {
                        break;
                    }
                    w2.int(page_offset);
                    w2.int(0); // offset_date
                    w2.int(0); // add_offset
                    w2.int(limit.max(5));
                    w2.int(0);
                    w2.int(0);
                    w2.int(0);
                    let raw2 = match conn.invoke(&w2.build()) {
                        Ok(v) => v,
                        Err(_) => break,
                    };
                    let page = match types::parse_messages_container(&raw2) {
                        Ok(v) => v,
                        Err(_) => break,
                    };
                    if page.is_empty() {
                        // 首跑且没日志：恢复哨兵 (MAX,0)，下轮重新判定首跑
                        if first_run && *wm == (0, 0) {
                            *wm = (u32::MAX, 0);
                        }
                        break;
                    }
                    for (k, v) in name_map_from_container(&raw2) {
                        names.insert(k, v);
                    }
                    if first_run && *wm == (0, 0) {
                        // 无 msglog 的首跑：以第一页最大 (date, real_id) 为基线（历史不报）
                        if let Some(mx) = page.iter().map(|m| (m.date_unix, m.real_id)).max() {
                            *wm = mx;
                            wm_date = mx.0;
                            wm_rid = mx.1;
                        }
                    }
                    let mut oldest_date = u32::MAX;
                    for m in &page {
                        if !seen.insert(key_all(d.ptype, d.peer_id, m)) {
                            continue;
                        }
                        if (m.date_unix, m.real_id) <= (wm_date, wm_rid) {
                            continue; // 历史/基线：不报、不入日志、不进 feed
                        }
                        fresh.push(m.clone());
                    }
                    if let Some(oldest) = page.iter().min_by_key(|m| m.real_id) {
                        oldest_date = oldest.date_unix;
                        page_offset = oldest.real_id as i32;
                    }
                    pages += 1;
                    if pages >= 100 || oldest_date <= wm_date || page_offset <= 0 {
                        break;
                    }
                }
            }
            // 按时间序消费：分页从新到旧拉回，排序后 msglog/feed 恢复自然时序
            fresh.sort_by_key(|m| (m.date_unix, m.real_id));
            // 推进水位（报过的最大 (date, real_id)）
            if let Some(mx) = fresh.iter().map(|m| (m.date_unix, m.real_id)).max() {
                if mx > *wm {
                    *wm = mx;
                }
            }
            // --log：新消息落日志（watch --all 不做事件检测，设计见 docs/06-msglog-antirevoke.md）
            if log_enabled {
                for m in &fresh {
                    if log_message(&spec, m).is_ok() {
                        logged_total += 1;
                    }
                    // 关注发送者实时流：daemon 采集时顺带追加（本地秒读，零网络）
                    if boss_ids.contains(&m.from_id) {
                        let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
                        let _ = append_feed(&spec, &chat_name, from_name, m);
                    }
                }
            }
            if let Some(f) = from_filter {
                fresh.retain(|m| m.from_id == f);
            }
            if fresh.is_empty() {
                continue;
            }
            if daemon_mode {
                continue; // daemon 不打印，只落日志
            }
            if as_json {
                for m in &fresh {
                    let media_json = if m.media.is_empty() {
                        "null".to_string()
                    } else {
                        format!("\"{}\"", json_escape(&m.media))
                    };
                    let from_name = name_of(&names, "user", m.from_id).unwrap_or("");
                    println!(
                        "{{\"event\":\"new_message\",\"chat\":\"{}\",\"peer\":\"{}\",\"from_id\":{},\"from_name\":\"{}\",\"real_id\":{},\"date\":\"{}\",\"text\":\"{}\",\"media\":{}}}",
                        json_escape(&chat_name), spec, m.from_id, json_escape(from_name),
                        m.real_id, format_ts(m.date_unix), json_escape(&m.text), media_json
                    );
                }
            } else {
                println!("=== 【{}】{} new message(s) ===", chat_name, fresh.len());
                for m in &fresh {
                    println!(
                        "[{}] {}  {}  from:{}",
                        m.real_id,
                        format_ts(m.date_unix),
                        spec,
                        human_from_id(&names, m.from_id)
                    );
                    println!("    {}", display_text(m).replace('\n', "\n    "));
                    println!();
                }
            }
        }
        // daemon 模式：每轮写状态文件（证明进程活着、采集在推进）
        if daemon_mode {
            if let Some(p) = &status_path {
                let status = format!(
                    "{{\"pid\":{},\"last_run\":\"{}\",\"dialogs\":{},\"logged_total\":{},\"interval\":{}}}",
                    std::process::id(),
                    format_ts(
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap()
                            .as_secs() as u32
                    ),
                    items.len(),
                    logged_total,
                    interval_secs
                );
                let _ = std::fs::write(p, status);
            }
            // 定期巡检：自动发现撤回/编辑 → events.jsonl（被动发现的最后一环）
            // 窗口 100 条：日志有而窗口外的更早撤回探不到，窗口越大覆盖越久
            sweep_counter += 1;
            if sweep_every > 0 && sweep_counter >= sweep_every {
                sweep_counter = 0;
                match sweep_revoke_events(conn, 100) {
                    Ok(n) if n > 0 => {
                        eprintln!("sweep: 发现 {} 个新的撤回/编辑事件（见 events.jsonl）", n)
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("sweep error: {}", e),
                }
            }
        }
    }
    Ok(())
}

/// watch --all：轮询 getDialogs，监视所有会话的 top_message 变化（临时人工监听）。
pub fn cmd_watch_all(
    conn: &mut PotatoConnection,
    limit: i32,
    interval_secs: f64,
    timeout_secs: f64,
    from_filter: Option<u32>,
    log_enabled: bool,
    as_json: bool,
) -> Result<(), String> {
    watch_all_core(
        conn,
        limit,
        interval_secs,
        from_filter,
        log_enabled,
        Some(timeout_secs),
        as_json,
        false,
        0,
        &[],
    )
}

/// daemon —— 被动防撤回的常驻采集进程（设计见 docs/06-msglog-antirevoke.md）：
/// 无限轮询所有会话，新消息全部落本地日志（防撤回基线）；不打印消息，
/// 每轮把状态写进 <data_dir>/daemon.json；
/// 每 sweep_every 轮自动巡检一次撤回/编辑，发现即写 events.jsonl。
/// 进程被杀随时安全（append-only 日志崩溃无损）；重启即恢复采集。
/// 防双实例：daemon.json 里的 pid 还活着就直接退出（MTProto 双实例抢同一
/// authkey 会互踢导致轮询报错，开机自启+手动启动并存必须挡掉）。
pub fn cmd_daemon(
    conn: &mut PotatoConnection,
    interval_secs: f64,
    sweep_every: u32,
    watch_ids: &[u32],
) -> Result<(), String> {
    let status_path = crate::config::data_dir().map(|p| p.join("daemon.json"));
    if let Some(p) = &status_path {
        if let Ok(content) = std::fs::read_to_string(p) {
            // 极简提取 "pid":N
            if let Some(pos) = content.find("\"pid\":") {
                let rest = &content[pos + 6..];
                let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                if let Ok(old_pid) = rest[..end].parse::<u32>() {
                    if old_pid != std::process::id() && process_alive(old_pid) {
                        return Err(format!(
                            "已有 daemon 在运行（pid {}，见 daemon.json）。请先停止旧进程再启动。",
                            old_pid
                        ));
                    }
                }
            }
        }
    }
    daemon_phase("cmd_daemon: 实例守卫通过");
    spawn_daemon_watchdog();
    // 会话名映射：daemon 启动时写一次 peers.json，供外部工具显示可读会话名
    match write_peers_json(conn) {
        Ok(n) => println!("[daemon] 会话名映射已刷新：{} 个会话 → peers.json", n),
        Err(e) => eprintln!("[daemon] 写 peers.json 失败（不影响采集）: {}", e),
    }
    daemon_phase("cmd_daemon: peers.json 已写，进入主循环");
    watch_all_core(conn, 20, interval_secs, None, true, None, false, true, sweep_every, watch_ids)
}

/// 跨平台检查进程是否存活。
fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {}", pid), "/FO", "CSV", "/NH"])
            .output();
        match out {
            // 必须同时匹配镜像名与 pid：只看 pid 会被系统复用的无关进程骗过
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stdout).to_lowercase();
                let exe_name = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
                    .unwrap_or_default();
                let matched_name = text.contains("tatotalk.exe")
                    || text.contains("potato.exe")
                    || (!exe_name.is_empty() && text.contains(&exe_name));
                matched_name && text.contains(&format!("\",\"{}\"", pid))
            }
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        if std::path::Path::new(&format!("/proc/{}", pid)).exists() {
            return true;
        }
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

