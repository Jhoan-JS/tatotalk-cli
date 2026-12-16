// MTProto 2.0 传输层：Obfuscated2, Abridged, SOCKS5, 状态机与 RPC 调用

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, SocketAddr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::crypto;
use crate::tl::TLReader;

pub const DEFAULT_HOST: &str = "13.248.205.64";
pub const DEFAULT_PORT: u16 = 20334;
pub const DEFAULT_SALT: u64 = 0;
/// DC 端点候选（2026-11-20：默认 IP 被 RST，GUI 正连的 13.248.181.102 可用）。
/// 顺序：上次成功端点 > GUI 实测端点 > 静态候选，全部握手失败才报错。
pub const ENDPOINT_CANDIDATES: &[&str] = &[
    "99.83.190.138:20334",
    "166.117.108.78:20334",
    "13.248.181.102:20334",
    "15.197.85.156:20335",
    "13.248.205.64:20334",
    "99.83.238.191:20335",
];

/// 从 netstat 输出里找「别的进程正 ESTABLISHED 到 :20334/:20335」的对端，作为候选端点。
/// 用途：DC 会换 IP，GUI 实时连着的那个就是当前可用的。
fn gui_endpoint_candidates(netstat_out: &str) -> Vec<String> {
    let mut out = vec![];
    for line in netstat_out.lines() {
        if !(line.contains("ESTABLISHED")) {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 {
            continue;
        }
        let remote = f[2];
        let (ip, port) = match remote.rsplit_once(':') {
            Some(v) => v,
            None => continue,
        };
        if port != "20334" && port != "20335" {
            continue;
        }
        if ip == DEFAULT_HOST || ip.starts_with("127.") || ip.starts_with("0.") {
            continue;
        }
        let ep = format!("{}:{}", ip, port);
        if !out.contains(&ep) {
            out.push(ep);
        }
    }
    out
}

/// 连接路径候选：显式/环境变量给了代理时，代理失败后**自动回退直连**；
/// 没给代理就只走直连（绝不猜本地端口 —— "端口有人在听"≠可用代理，归属不可判定）。
fn proxy_variants(explicit: Option<&str>) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = Vec::new();
    if let Some(p) = explicit {
        let t = p.trim();
        if !t.is_empty() && !t.eq_ignore_ascii_case("none") && !t.eq_ignore_ascii_case("direct") {
            out.push(Some(t.to_string()));
        }
    }
    out.push(None); // 直连兜底（永远保留）
    out
}

/// 端点候选顺序：last_good 最先（命中概率最高），GUI 实测次之，静态列表兜底。
fn endpoint_candidates(last_good: Option<&str>, netstat_out: Option<&str>) -> Vec<String> {
    let mut eps: Vec<String> = vec![];
    if let Some(l) = last_good {
        if !l.trim().is_empty() {
            eps.push(l.trim().to_string());
        }
    }
    if let Some(o) = netstat_out {
        for ep in gui_endpoint_candidates(o) {
            if !eps.contains(&ep) {
                eps.push(ep);
            }
        }
    }
    for c in ENDPOINT_CANDIDATES {
        let ep = c.to_string();
        if !eps.contains(&ep) {
            eps.push(ep);
        }
    }
    eps
}

fn endpoint_state_path() -> Option<std::path::PathBuf> {
    crate::config::data_dir().map(|mut p| {
        let _ = std::fs::create_dir_all(&p);
        p.push("endpoint.json");
        p
    })
}

fn load_last_good_endpoint() -> Option<String> {
    let p = endpoint_state_path()?;
    let t = std::fs::read_to_string(p).ok()?;
    let pos = t.find("\"endpoint\":\"")?;
    let rest = &t[pos + 12..];
    let end = rest.find('"')?;
    let v = &rest[..end];
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

fn save_last_good_endpoint(ep: &str) {
    let Some(p) = endpoint_state_path() else { return };
    let _ = std::fs::write(p, format!("{{\"endpoint\":\"{}\"}}\n", ep));
}

/// netstat 探测 GUI 正用的端点（隐藏窗口）。
#[allow(dead_code)]
fn probe_gui_endpoint() -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("netstat")
            .arg("-ano")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).to_string();
        gui_endpoint_candidates(&s).into_iter().next()
    }
    #[cfg(not(windows))]
    {
        None
    }
}
// auth_key_id is computed dynamically from authkey.bin via calc_key_id().

// 常用 MTProto 构造器
pub const CTOR_PING: u32 = 0x7ABE77EC;
pub const CTOR_PONG: u32 = 0x347773C5;
pub const CTOR_NEW_SESSION_CREATED: u32 = 0x9EC20908;
pub const CTOR_BAD_SERVER_SALT: u32 = 0xEDAB447B;
pub const CTOR_MSGS_ACK: u32 = 0x62D6B459;
pub const CTOR_VECTOR: u32 = 0x1CB5C415;
pub const CTOR_BAD_MSG_NOTIFICATION: u32 = 0xA7EFF811;
pub const CTOR_MSG_CONTAINER: u32 = 0x73F1F8DC;

/// 构造合法的 `msgs_ack#62d6b459 msg_ids:Vector<long>`（必须带 Vector 构造器 0x1CB5C415）。
/// 旧版漏写 Vector 构造器，2026-11-28 起服务端严审 TL 后收到畸形 ack 直接回未加密 -404 并断连，
/// 导致同连接第 2 个 RPC（status 的 getUsers、history 的 getHistory 等）全部失败。
fn build_msgs_ack(msg_id: i64) -> Vec<u8> {
    let mut ack = Vec::with_capacity(20);
    ack.extend_from_slice(&CTOR_MSGS_ACK.to_le_bytes());
    ack.extend_from_slice(&CTOR_VECTOR.to_le_bytes());
    ack.extend_from_slice(&1u32.to_le_bytes());
    ack.extend_from_slice(&msg_id.to_le_bytes());
    ack
}
pub const CTOR_RPC_RESULT: u32 = 0xF35C6D01;
pub const CTOR_RPC_ERROR: u32 = 0x2144CA19;
pub const CTOR_GZIP_PACKED: u32 = 0x3072C41E;
pub const CTOR_GZIP_PACKED_ALT: u32 = 0x3072CFA1;

pub struct PotatoConnection {
    pub host: String,
    pub port: u16,
    pub proxy_str: Option<String>,
    pub auth_key: [u8; 256],
    pub key_id: u64,
    pub server_salt: u64,
    pub session_id: u64,
    pub msg_id: i64,
    pub seq_no: i32,
    pub time_offset: i64,
    stream: TcpStream,
    enc: crypto::Aes256Ctr,
    dec: crypto::Aes256Ctr,
    /// 服务端主动推送的 updates 包（invoke/poll 期间顺带收集，供上层解析 typing/上传状态）
    pub pending_updates: Vec<Vec<u8>>,
}

fn parse_bad_msg_notification(body: &[u8]) -> Option<(i64, i32, i32)> {
    if body.len() < 20 {
        return None;
    }
    let ctor = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    if ctor != CTOR_BAD_MSG_NOTIFICATION {
        return None;
    }
    let bad_msg_id = i64::from_le_bytes([
        body[4], body[5], body[6], body[7], body[8], body[9], body[10], body[11],
    ]);
    let bad_msg_seqno = i32::from_le_bytes([body[12], body[13], body[14], body[15]]);
    let error_code = i32::from_le_bytes([body[16], body[17], body[18], body[19]]);
    Some((bad_msg_id, bad_msg_seqno, error_code))
}

fn calc_time_offset(server_msg_id: i64, local_now_sec: i64) -> i64 {
    (server_msg_id >> 32) - local_now_sec
}

fn compute_msg_id(local_now_sec: i64, time_offset: i64, prev_msg_id: i64) -> i64 {
    let adj = local_now_sec.saturating_add(time_offset).max(1);
    let mut mid = (adj << 32) & !3;
    if mid <= prev_msg_id {
        mid = prev_msg_id + 4;
    }
    mid
}

fn unpack_msg_container(body: &[u8]) -> Option<Vec<(i64, Vec<u8>)>> {
    if body.len() < 8 {
        return None;
    }
    let ctor = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    if ctor != CTOR_MSG_CONTAINER {
        return None;
    }
    let count = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
    if count > 256 {
        return None;
    }
    let mut pos = 8usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 16 > body.len() {
            return None;
        }
        let msg_id = i64::from_le_bytes([
            body[pos],
            body[pos + 1],
            body[pos + 2],
            body[pos + 3],
            body[pos + 4],
            body[pos + 5],
            body[pos + 6],
            body[pos + 7],
        ]);
        let _seqno = i32::from_le_bytes([body[pos + 8], body[pos + 9], body[pos + 10], body[pos + 11]]);
        let len = u32::from_le_bytes([body[pos + 12], body[pos + 13], body[pos + 14], body[pos + 15]]) as usize;
        pos += 16;
        if pos.checked_add(len).map_or(true, |end| end > body.len()) {
            return None;
        }
        out.push((msg_id, body[pos..pos + len].to_vec()));
        pos += len;
    }
    Some(out)
}

fn debug_enabled() -> bool {
    std::env::var("TATOTALK_DEBUG")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

impl PotatoConnection {
    pub fn new(proxy: Option<&str>, timeout_secs: u64) -> Result<Self, String> {
        Self::new_at(proxy, timeout_secs, None)
    }

    /// 允许指定端点`endpoint = Some("99.83.238.191:20335")`。
    /// 用途：把文件从别的 DC 拉回来时必须连到**那个 DC**，
    /// 否则服务端对 upload.getFile 静默不回包。
    pub fn new_at(
        proxy: Option<&str>,
        timeout_secs: u64,
        endpoint: Option<&str>,
    ) -> Result<Self, String> {
        // 显式指定端点时不做 failover（上传跨 DC 文件等场景必须用指定端点）
        if let Some(ep) = endpoint {
            return Self::new_endpoint(proxy, timeout_secs, ep);
        }
        let dbg = debug_enabled();
        if dbg {
            eprintln!("[endpoint] new_at 进入，开始探测端点");
        }
        let netstat_out = {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                std::process::Command::new("netstat")
                    .arg("-ano")
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            }
            #[cfg(not(windows))]
            {
                None
            }
        };
        let eps = endpoint_candidates(load_last_good_endpoint().as_deref(), netstat_out.as_deref());
        let paths = proxy_variants(proxy);
        if dbg {
            eprintln!(
                "[endpoint] 候选: {}（路径: {}）",
                eps.join(" -> "),
                paths
                    .iter()
                    .map(|p| p.clone().unwrap_or_else(|| "直连".to_string()))
                    .collect::<Vec<_>>()
                    .join(" -> ")
            );
        }
        let mut errors: Vec<String> = vec![];
        let sel_timeout = timeout_secs.min(12).max(5);
        for path in &paths {
            for ep in &eps {
                let label = path.clone().unwrap_or_else(|| "直连".to_string());
                if dbg {
                    eprintln!(
                        "[endpoint] 尝试 {} via {}（握手超时 {}s）",
                        ep, label, sel_timeout
                    );
                }
                match Self::new_endpoint(path.as_deref(), sel_timeout, ep) {
                    Ok(c) => {
                        save_last_good_endpoint(ep);
                        return Ok(c);
                    }
                    Err(e) => {
                        eprintln!("[endpoint] {} via {} 失败: {}", ep, label, e);
                        errors.push(format!("{} via {}: {}", ep, label, e));
                    }
                }
            }
            // 代理路径整轮失败 → 提示并换直连
            if path.is_some() {
                eprintln!("[endpoint] 代理路径全部失败，自动回退直连重试");
            }
        }
        Err(format!(
            "所有端点和路径均握手失败（{} 端点 × {} 路径）: {}",
            eps.len(),
            paths.len(),
            errors.join(" | ")
        ))
    }

    /// 单端点连接（原 new_at 主体）。
    fn new_endpoint(
        proxy: Option<&str>,
        timeout_secs: u64,
        endpoint: &str,
    ) -> Result<Self, String> {
        let auth_key = load_or_extract_auth_key()?;
        let key_id = calc_key_id(&auth_key);
        if key_id == 0 {
            return Err("AuthKey 无效：计算得到的 key_id 为 0".to_string());
        }
        if debug_enabled() {
            eprintln!(
                "[auth] AuthKey cargada, key_id=0x{:016X}",
                key_id
            );
        }
        if let Ok(expect_hex) = std::env::var("TATOTALK_EXPECT_KEY_ID") {
            let trimmed = expect_hex.trim().trim_start_matches("0x").trim_start_matches("0X");
            if !trimmed.is_empty() {
                let expect = u64::from_str_radix(trimmed, 16)
                    .map_err(|_| format!("TATOTALK_EXPECT_KEY_ID 格式非法: {}", expect_hex))?;
                if key_id != expect {
                    return Err(format!("AuthKey ID 0x{:016X} 不匹配预期 0x{:016X}", key_id, expect));
                }
            }
        }

        let (h, p) = endpoint
            .rsplit_once(':')
            .ok_or_else(|| format!("端点格式应为 host:port，收到 '{}'", endpoint))?;
        let port_num: u16 = p
            .parse()
            .map_err(|_| format!("端口非法: {}", p))?;
        let (host_owned, port_v) = (h.to_string(), port_num);
        let host: &str = &host_owned;
        let port = port_v;
        let timeout = Duration::from_secs(timeout_secs);

        // 建立 TCP (直连或 SOCKS5)
        let (mut stream, effective_proxy) = connect_stream(host, port, proxy, timeout)?;
        stream.set_read_timeout(Some(timeout)).ok();
        stream.set_write_timeout(Some(timeout)).ok();

        // 构造 Obfuscated2 64 字节头部
        let mut hdr = [0u8; 64];
        loop {
            fill_random(&mut hdr);
            if hdr[0] != 0xEF && &hdr[0..4] != b"GET " && &hdr[0..4] != b"POST" && &hdr[0..4] != b"PVrG" {
                break;
            }
        }

        let mut enc_key = [0u8; 32];
        let mut enc_iv = [0u8; 16];
        enc_key.copy_from_slice(&hdr[8..40]);
        enc_iv.copy_from_slice(&hdr[40..56]);

        // 权威解密密钥派生：整体反转 hdr[8..56] 的 48 字节
        let mut rev48 = [0u8; 48];
        rev48.copy_from_slice(&hdr[8..56]);
        rev48.reverse();
        let mut dec_key = [0u8; 32];
        let mut dec_iv = [0u8; 16];
        dec_key.copy_from_slice(&rev48[0..32]);
        dec_iv.copy_from_slice(&rev48[32..48]);

        let mut enc = crypto::Aes256Ctr::new(&enc_key, &enc_iv);
        let dec = crypto::Aes256Ctr::new(&dec_key, &dec_iv);

        // 加密最后 8 字节并替换，绝不写任何 0xEF 覆写标记
        let mut keystream_hdr = hdr;
        enc.apply(&mut keystream_hdr);
        hdr[56..64].copy_from_slice(&keystream_hdr[56..64]);

        stream.write_all(&hdr).map_err(|e| format!("发送 Obfuscated2 头失败: {}", e))?;

        if debug_enabled() {
            eprintln!(
                "[obfuscated2] cabecera 64 bytes enviada a {}:{} | key_id=0x{:016X}",
                host, port, key_id
            );
        }

        let mut sess_bytes = [0u8; 8];
        fill_random(&mut sess_bytes);
        let session_id = u64::from_le_bytes(sess_bytes);

        let mut conn = PotatoConnection {
            host: host.to_string(),
            port,
            proxy_str: effective_proxy,
            auth_key,
            key_id,
            server_salt: DEFAULT_SALT,
            session_id,
            msg_id: 0,
            seq_no: 0,
            time_offset: 0,
            stream,
            enc,
            dec,
            pending_updates: Vec::new(),
        };

        // 握手状态机
        conn.handshake()?;

        Ok(conn)
    }

    /// 复用已有 auth_key 重新建立 TCP + obfuscated2 握手（新 session_id）。
    /// 全端点发现重连：不同于 `reconnect`（只重试当前 host），这里重新走
    /// last_good → GUI 实测对端 → 静态候选 的完整 failover（daemon 快照连续失败时用）。
    /// DC 换 IP / GUI 重新上线都能自动跟上；显式 --endpoint 的连接不走本方法。
    pub fn reconnect_full(&mut self, timeout_secs: u64) -> Result<(), String> {
        let nc = Self::new_at(self.proxy_str.as_deref(), timeout_secs, None)?;
        *self = nc;
        Ok(())
    }

    /// 用途：upload.getFile 静默超时会把该连接的 socket 弄成不可用，
    /// 连续探测多个 location 变体时必须「一条请求一条新连接」。
    pub fn reconnect(&mut self, timeout_secs: u64) -> Result<(), String> {
        let timeout = Duration::from_secs(timeout_secs);
        let (mut stream, effective_proxy) =
            connect_stream(&self.host, self.port, self.proxy_str.as_deref(), timeout)?;
        stream.set_read_timeout(Some(timeout)).ok();
        stream.set_write_timeout(Some(timeout)).ok();

        let mut hdr = [0u8; 64];
        loop {
            fill_random(&mut hdr);
            if hdr[0] != 0xEF && &hdr[0..4] != b"GET " && &hdr[0..4] != b"POST" && &hdr[0..4] != b"PVrG" {
                break;
            }
        }
        let mut enc_key = [0u8; 32];
        let mut enc_iv = [0u8; 16];
        enc_key.copy_from_slice(&hdr[8..40]);
        enc_iv.copy_from_slice(&hdr[40..56]);
        let mut rev48 = [0u8; 48];
        rev48.copy_from_slice(&hdr[8..56]);
        rev48.reverse();
        let mut dec_key = [0u8; 32];
        let mut dec_iv = [0u8; 16];
        dec_key.copy_from_slice(&rev48[0..32]);
        dec_iv.copy_from_slice(&rev48[32..48]);
        let mut enc = crypto::Aes256Ctr::new(&enc_key, &enc_iv);
        let dec = crypto::Aes256Ctr::new(&dec_key, &dec_iv);
        let mut keystream_hdr = hdr;
        enc.apply(&mut keystream_hdr);
        hdr[56..64].copy_from_slice(&keystream_hdr[56..64]);
        stream
            .write_all(&hdr)
            .map_err(|e| format!("reconnect 发送 Obfuscated2 头失败: {}", e))?;

        if debug_enabled() {
            eprintln!(
                "[reconnect] Obfuscated2 header enviado a {}:{}",
                self.host, self.port
            );
        }

        let mut sess_bytes = [0u8; 8];
        fill_random(&mut sess_bytes);
        self.session_id = u64::from_le_bytes(sess_bytes);
        let now_sec = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        self.msg_id = (((now_sec as i64).saturating_add(self.time_offset).max(1) << 32) & !3) + 262144;
        self.seq_no = 0;
        self.server_salt = DEFAULT_SALT;
        self.stream = stream;
        self.enc = enc;
        self.dec = dec;
        self.proxy_str = effective_proxy;
        self.handshake()
    }

    fn handshake(&mut self) -> Result<(), String> {
        if debug_enabled() {
            eprintln!(
                "[handshake] inicio | salt=0x{:016X} session=0x{:016X} time_offset={}s key_id=0x{:016X}",
                self.server_salt, self.session_id, self.time_offset, self.key_id
            );
        }

        let mut ping_payload = Vec::with_capacity(12);
        ping_payload.extend_from_slice(&CTOR_PING.to_le_bytes());
        ping_payload.extend_from_slice(&0x12345678u64.to_le_bytes());

        let mut last_ctor: Option<u32> = None;
        let mut last_err: Option<String> = None;

        for attempt in 0..10 {
            if debug_enabled() {
                eprintln!("[handshake] intento {}/10 → envío ping", attempt + 1);
            }
            let _mid = self.send_raw(&ping_payload)?;
            let (rmid, body) = match self.recv_raw() {
                Ok(res) => res,
                Err(e) => {
                    if debug_enabled() {
                        eprintln!("[handshake] recv_raw falló en intento {}: {}", attempt + 1, e);
                    }
                    last_err = Some(e);
                    continue;
                }
            };
            let items = unpack_msg_container(&body).unwrap_or_else(|| vec![(rmid, body)]);
            for (item_mid, item_body) in items {
                if item_body.len() < 4 {
                    continue;
                }
                let ctor = u32::from_le_bytes([item_body[0], item_body[1], item_body[2], item_body[3]]);
                last_ctor = Some(ctor);
                if debug_enabled() {
                    eprintln!(
                        "[handshake] recibido ctor=0x{:08X} len={} mid={}",
                        ctor, item_body.len(), item_mid
                    );
                }
                if ctor == CTOR_PONG {
                    if debug_enabled() {
                        eprintln!("[handshake] ✅ PONG recibido — handshake OK");
                    }
                    return Ok(());
                }
                if ctor == CTOR_NEW_SESSION_CREATED && item_body.len() >= 28 {
                    let salt = u64::from_le_bytes([
                        item_body[20], item_body[21], item_body[22], item_body[23],
                        item_body[24], item_body[25], item_body[26], item_body[27],
                    ]);
                    self.server_salt = salt;
                    if debug_enabled() {
                        eprintln!("[handshake] NEW_SESSION_CREATED, nuevo salt=0x{:016X}", salt);
                    }
                    let ack = build_msgs_ack(item_mid);
                    self.send_raw_seq(&ack, Some(0)).ok();
                    continue;
                }
                if ctor == CTOR_BAD_SERVER_SALT && item_body.len() >= 28 {
                    let salt = u64::from_le_bytes([
                        item_body[20], item_body[21], item_body[22], item_body[23],
                        item_body[24], item_body[25], item_body[26], item_body[27],
                    ]);
                    self.server_salt = salt;
                    if debug_enabled() {
                        eprintln!("[handshake] BAD_SERVER_SALT, nuevo salt=0x{:016X}", salt);
                    }
                    continue;
                }
                if let Some((_bad_id, _bad_seq, err_code)) = parse_bad_msg_notification(&item_body) {
                    if debug_enabled() {
                        eprintln!("[handshake] BAD_MSG_NOTIFICATION error_code={}", err_code);
                    }
                    if err_code == 16 || err_code == 17 {
                        let local_now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
                        self.time_offset = calc_time_offset(item_mid, local_now);
                        self.msg_id = 0;
                        self.seq_no = 0;
                        let mut sess_bytes = [0u8; 8];
                        fill_random(&mut sess_bytes);
                        self.session_id = u64::from_le_bytes(sess_bytes);
                    } else if err_code == 32 || err_code == 33 {
                        self.seq_no = 0;
                        let mut sess_bytes = [0u8; 8];
                        fill_random(&mut sess_bytes);
                        self.session_id = u64::from_le_bytes(sess_bytes);
                    }
                }
            }
        }

        Err(format!(
            "握手未在规定轮数内完成, salt=0x{:016X}, time_offset={}s, last_ctor={}, last_err={}",
            self.server_salt,
            self.time_offset,
            last_ctor.map(|c| format!("0x{:08X}", c)).unwrap_or_else(|| "none".to_string()),
            last_err.as_deref().unwrap_or("none")
        ))
    }

    pub fn send_raw(&mut self, payload: &[u8]) -> Result<i64, String> {
        self.send_raw_seq(payload, None)
    }

    /// `seq_override = Some(0)` 用于**非内容消息**（msgs_ack 等）：
    /// MTProto 规范要求非内容消息 seq_no = 0；以前 ack 也走递增奇数，属违规报文。
    pub fn send_raw_seq(&mut self, payload: &[u8], seq_override: Option<u32>) -> Result<i64, String> {
        let now_sec = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        let mid = compute_msg_id(now_sec, self.time_offset, self.msg_id);
        self.msg_id = mid;

        let seq = match seq_override {
            Some(s) => s,
            None => {
                let s = (self.seq_no * 2 + 1) as u32;
                self.seq_no += 1;
                s
            }
        };

        let mut inner = Vec::with_capacity(32 + payload.len() + 32);
        inner.extend_from_slice(&self.server_salt.to_le_bytes());
        inner.extend_from_slice(&self.session_id.to_le_bytes());
        inner.extend_from_slice(&mid.to_le_bytes());
        inner.extend_from_slice(&seq.to_le_bytes());
        inner.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        inner.extend_from_slice(payload);

        // 填充至 16 字节整数倍且至少 12 字节 (真随机填充，与 Python os.urandom 一致)
        let mut pad = 16 - (inner.len() % 16);
        if pad < 12 { pad += 16; }
        let mut pad_bytes = vec![0u8; pad];
        fill_random(&mut pad_bytes);
        inner.extend_from_slice(&pad_bytes);

        // 计算 msg_key = sha256(auth_key[88..120] + inner)[0..16]
        let mut to_hash = Vec::with_capacity(32 + inner.len());
        to_hash.extend_from_slice(&self.auth_key[88..120]);
        to_hash.extend_from_slice(&inner);
        let full_hash = crypto::sha256(&to_hash);
        let mut msg_key = [0u8; 16];
        msg_key.copy_from_slice(&full_hash[0..16]);

        let (ak, aiv) = crypto::prepare_aes(&self.auth_key, &msg_key, false);
        let encrypted = crypto::aes_ige_encrypt(&inner, &ak, &aiv);

        let mut enc_body = Vec::with_capacity(8 + 16 + encrypted.len());
        enc_body.extend_from_slice(&self.key_id.to_le_bytes());
        enc_body.extend_from_slice(&msg_key);
        enc_body.extend_from_slice(&encrypted);

        let n = enc_body.len() / 4;
        let mut frame = Vec::with_capacity(4 + enc_body.len());
        if n < 0x7F {
            frame.push(n as u8);
        } else {
            frame.push(0x7F);
            frame.push((n & 0xFF) as u8);
            frame.push(((n >> 8) & 0xFF) as u8);
            frame.push(((n >> 16) & 0xFF) as u8);
        }
        frame.extend_from_slice(&enc_body);

        self.enc.apply(&mut frame);
        self.stream.write_all(&frame).map_err(|e| format!("发送数据失败: {}", e))?;

        if debug_enabled() {
            eprintln!(
                "[send_raw] mid={} seq={} payload_len={} frame_len={}",
                mid, seq, payload.len(), frame.len()
            );
        }

        Ok(mid)
    }

    pub fn recv_raw(&mut self) -> Result<(i64, Vec<u8>), String> {
        if debug_enabled() {
            eprintln!("[recv_raw] esperando primer byte del frame...");
        }
        let mut first = [0u8; 1];
        self.stream.read_exact(&mut first).map_err(|e| {
            if debug_enabled() {
                eprintln!(
                    "[recv_raw] ERROR leyendo primer byte: {} (kind={:?})",
                    e,
                    e.kind()
                );
            }
            format!("读取帧长首字节失败: {}", e)
        })?;
        let first_raw = first[0];
        self.dec.apply(&mut first);

        if debug_enabled() {
            eprintln!(
                "[recv_raw] primer byte ok: raw=0x{:02X} → len_code=0x{:02X}",
                first_raw, first[0]
            );
        }

        let n = if first[0] < 0x7F {
            (first[0] as usize) * 4
        } else {
            let mut ext = [0u8; 3];
            self.stream.read_exact(&mut ext).map_err(|e| format!("读取扩展帧长失败: {}", e))?;
            if [first_raw, ext[0], ext[1], ext[2]] == [0x6C, 0xFE, 0xFF, 0xFF] {
                return Err("服务端返回未加密传输错误 -404（请求 TL 格式或会话被拒）".to_string());
            }
            self.dec.apply(&mut ext);
            let b0 = ext[0] as usize;
            let b1 = ext[1] as usize;
            let b2 = ext[2] as usize;
            ((b2 << 16) | (b1 << 8) | b0) * 4
        };

        if n > 16 * 1024 * 1024 {
            return Err(format!("帧长异常过大（{} 字节），可能收到未加密错误或连接错位", n));
        }

        if debug_enabled() {
            eprintln!("[recv_raw] frame length = {} bytes", n);
        }

        let mut buf = vec![0u8; n];
        self.stream.read_exact(&mut buf).map_err(|e| format!("读取报文体失败: {}", e))?;
        self.dec.apply(&mut buf);

        if buf.len() < 24 {
            return Err("报文太短".to_string());
        }
        if (buf.len() - 24) % 16 != 0 {
            return Err(format!("密文长度非 16 字节对齐（{} 字节），可能收到未加密传输错误", buf.len() - 24));
        }

        let mut msg_key = [0u8; 16];
        msg_key.copy_from_slice(&buf[8..24]);

        let (dk, div) = crypto::prepare_aes(&self.auth_key, &msg_key, true);
        let plain = crypto::aes_ige_decrypt(&buf[24..], &dk, &div);

        if plain.len() < 32 {
            return Err("解密明文太短".to_string());
        }

        let mid = i64::from_le_bytes([plain[16], plain[17], plain[18], plain[19], plain[20], plain[21], plain[22], plain[23]]);
        let mlen = u32::from_le_bytes([plain[28], plain[29], plain[30], plain[31]]) as usize;

        if plain.len() < 32 + mlen {
            return Err("明文长度不足".to_string());
        }

        if debug_enabled() {
            eprintln!(
                "[recv_raw] OK mid={} body_len={} (total_plain={})",
                mid, mlen, plain.len()
            );
        }

        Ok((mid, plain[32..32 + mlen].to_vec()))
    }

    /// 空闲收包：等最多 timeout_ms，把服务端主动推的 updates 收集到 `pending_updates`。
    /// 返回 Ok(true)=收到包，Ok(false)=超时（正常空闲）；Err=连接错误。
    /// 2026-11-19：用于实时状态（对方正在输入 / 正在上传文件），见 types::parse_activities。
    pub fn poll_updates(&mut self, timeout_ms: u64) -> Result<bool, String> {
        self.stream
            .set_read_timeout(Some(Duration::from_millis(timeout_ms)))
            .ok();
        let res = self.recv_raw();
        self.stream.set_read_timeout(Some(Duration::from_secs(25))).ok();
        let (rmid, body) = match res {
            Ok(v) => v,
            Err(e) => {
                let low = e.to_lowercase();
                if low.contains("timed out") || low.contains("10060") || low.contains("would block") {
                    return Ok(false);
                }
                return Err(e);
            }
        };
        if body.len() < 4 {
            return Ok(true);
        }
        let ctor = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
        if ctor == CTOR_PONG || ctor == CTOR_MSGS_ACK {
            return Ok(true);
        }
        if ctor == CTOR_NEW_SESSION_CREATED && body.len() >= 28 {
            self.server_salt =
                u64::from_le_bytes([body[20], body[21], body[22], body[23], body[24], body[25], body[26], body[27]]);
        }
        if ctor != CTOR_RPC_RESULT && ctor != CTOR_RPC_ERROR {
            let ack = build_msgs_ack(rmid);
            self.send_raw_seq(&ack, Some(0)).ok();
            self.pending_updates.push(body);
        }
        Ok(true)
    }

    /// 取走已收集的 updates 包。
    pub fn drain_updates(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_updates)
    }

    pub fn invoke(&mut self, payload: &[u8]) -> Result<Vec<u8>, String> {
        let mut sent_mid = self.send_raw(payload)?;
        let start = SystemTime::now();

        let mut seen_ctors: Vec<u32> = Vec::new();
        let mut recv_errors = 0usize;
        let mut last_err: String = String::new();
        while SystemTime::now().duration_since(start).unwrap().as_secs() < 25 {
            let (rmid, body) = match self.recv_raw() {
                Ok(b) => b,
                Err(e) => {
                    recv_errors += 1;
                    if last_err.is_empty() {
                        last_err = e;
                    }
                    // 2026-11-19 修：连接被服务端关闭时 read 立刻报错，
                    // 以前 continue 会以 0 间隔空转烧满 25 秒 CPU。
                    // 现在连续快速失败 8 次就判定连接已坏，提前退出。
                    if recv_errors >= 8 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
            };
            let items = unpack_msg_container(&body).unwrap_or_else(|| vec![(rmid, body)]);
            for (item_mid, item_body) in items {
                if item_body.len() < 4 { continue; }
                let ctor = u32::from_le_bytes([item_body[0], item_body[1], item_body[2], item_body[3]]);
                // 2026-11-18 修：以前只对 new_session_created 回 ack，普通 update / pong 之外
                // 一律不回 → 服务端认为没收到、反复重推（表现为「收到 N 个包」与莫名延迟）。
                // 规范要求除 msgs_ack / pong 之外都要确认。
                // 只确认**服务端主动发起**的消息（updates 之类）。
                // rpc_result 是对本地请求的直接响应，按 MTProto 规范不需要确认；
                // 而且如果服务端也回 ack，就会形成 ack 互相确认的循环（ack 风暴）。
                if ctor != CTOR_MSGS_ACK
                    && ctor != CTOR_PONG
                    && ctor != CTOR_RPC_RESULT
                    && ctor != CTOR_RPC_ERROR
                    && ctor != CTOR_BAD_MSG_NOTIFICATION
                    && ctor != CTOR_BAD_SERVER_SALT
                {
                    let ack = build_msgs_ack(item_mid);
                    self.send_raw_seq(&ack, Some(0)).ok();
                    // 2026-11-19：服务端主动推的 updates 以前直接丢弃，现在收集起来
                    // 供上层解析「正在输入 / 正在上传文件」等实时状态（见 poll_updates）。
                    self.pending_updates.push(item_body.clone());
                }
                if seen_ctors.len() < 20 && !seen_ctors.contains(&ctor) {
                    seen_ctors.push(ctor);
                }
                if ctor == CTOR_RPC_RESULT && item_body.len() >= 12 {
                    let req_mid = i64::from_le_bytes([
                        item_body[4], item_body[5], item_body[6], item_body[7],
                        item_body[8], item_body[9], item_body[10], item_body[11],
                    ]);
                    if req_mid == sent_mid {
                        let inner = &item_body[12..];

                        // ① 先处理 gzip 压缩包装
                        let payload: Vec<u8> = if inner.len() >= 4 {
                            let ic = u32::from_le_bytes([inner[0], inner[1], inner[2], inner[3]]);
                            if ic == CTOR_GZIP_PACKED || ic == CTOR_GZIP_PACKED_ALT {
                                let mut r = TLReader::new(&inner[4..]);
                                let gz_bytes = r.bytes().map_err(|e| e.to_string())?;
                                use flate2::read::GzDecoder;
                                let mut decoder = GzDecoder::new(&gz_bytes[..]);
                                let mut decompressed = Vec::new();
                                decoder.read_to_end(&mut decompressed)
                                    .map_err(|e| format!("gzip 解压失败: {}", e))?;
                                decompressed
                            } else {
                                inner.to_vec()
                            }
                        } else {
                            inner.to_vec()
                        };

                        // ② 关键：rpc_result 的载荷本身可能就是 rpc_error#2144CA19。
                        //    以前这里直接 return Ok(...)，导致 delete 之类把「服务器拒绝」
                        //    当成「操作成功」向用户汇报（2026-11-13 实测踩到）。
                        if payload.len() >= 8 {
                            let pc = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                            if pc == CTOR_RPC_ERROR {
                                let code = i32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                                // 2026-11-19 修：message 是 TL string（带长度前缀），
                                // 以前直接 lossy 整段，开头多一个长度字节。
                                let msg = crate::types::rpc_error_message(&payload);
                                return Err(format!("RPC 错误 {}: {}", code, msg));
                            }
                        }

                        return Ok(payload);
                    }
                } else if ctor == CTOR_RPC_ERROR {
                    let code = i32::from_le_bytes([item_body[4], item_body[5], item_body[6], item_body[7]]);
                    let msg = crate::types::rpc_error_message(&item_body);
                    return Err(format!("RPC 错误 {}: {}", code, msg));
                } else if ctor == CTOR_NEW_SESSION_CREATED && item_body.len() >= 28 {
                    let salt = u64::from_le_bytes([
                        item_body[20], item_body[21], item_body[22], item_body[23],
                        item_body[24], item_body[25], item_body[26], item_body[27],
                    ]);
                    self.server_salt = salt;
                } else if ctor == CTOR_BAD_SERVER_SALT && item_body.len() >= 28 {
                    let salt = u64::from_le_bytes([
                        item_body[20], item_body[21], item_body[22], item_body[23],
                        item_body[24], item_body[25], item_body[26], item_body[27],
                    ]);
                    self.server_salt = salt;
                    // 2026-11-19 修：重发后服务端回的是**新 msg_id** 的 rpc_result，
                    // 以前 sent_mid 不更新 → 永远匹配不上 → 明明有响应还等满 25 秒超时。
                    if let Ok(nm) = self.send_raw(payload) {
                        sent_mid = nm;
                    }
                } else if let Some((_bad_id, _bad_seq, err_code)) = parse_bad_msg_notification(&item_body) {
                    if err_code == 16 || err_code == 17 {
                        let local_now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
                        self.time_offset = calc_time_offset(item_mid, local_now);
                        self.msg_id = 0;
                        self.seq_no = self.seq_no.saturating_sub(1);
                        if let Ok(nm) = self.send_raw(payload) {
                            sent_mid = nm;
                        }
                    }
                }
            }
        }

        // 超时时把「到底收到了什么」带出来，避免笼统的"超时"掩盖真相。
        let ctors: Vec<String> = seen_ctors.iter().map(|c| format!("0x{:08X}", c)).collect();
        Err(format!(
            "RPC 响应超时（25s）：收到 {} 个包 [{}]；recv_raw 出错 {} 次，首次错误：{}",
            seen_ctors.len(),
            if ctors.is_empty() { "无".to_string() } else { ctors.join(", ") },
            recv_errors,
            if last_err.is_empty() { "无".to_string() } else { last_err }
        ))
    }
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn SystemFunction036(pbBuffer: *mut u8, dwLen: u32) -> u8;
}

#[cfg(windows)]
fn fill_random(buf: &mut [u8]) {
    unsafe {
        SystemFunction036(buf.as_mut_ptr(), buf.len() as u32);
    }
}

#[cfg(not(windows))]
fn fill_random(buf: &mut [u8]) {
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        let _ = f.read_exact(buf);
    }
}

fn calc_key_id(key: &[u8; 256]) -> u64 {
    let hash = crypto::sha1(key);
    let mut b = [0u8; 8];
    b.copy_from_slice(&hash[12..20]);
    u64::from_le_bytes(b)
}

fn load_or_extract_auth_key() -> Result<[u8; 256], String> {
    if let Some(dir) = crate::config::data_dir() {
        let path = dir.join("authkey.bin");
        if let Ok(bytes) = fs::read(&path) {
            if bytes.len() == 256 {
                let mut key = [0u8; 256];
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
        return Err(format!(
            "未找到缓存的 AuthKey（{} 缺失或长度不为 256 字节）。请先在 Tato Talk / Potato Desktop 客户端登录一次，再运行 python scripts/extract-authkey.py --save 提取密钥。",
            path.display()
        ));
    }

    Err("无法定位数据目录，请设置 TATOTALK_HOME 环境变量并确保 authkey.bin 存在。".to_string())
}

fn connect_stream(host: &str, port: u16, explicit_proxy: Option<&str>, timeout: Duration) -> Result<(TcpStream, Option<String>), String> {
    // 要走代理必须显式 `--proxy` 或设 `TATOTALK_PROXY` / `POTATO_PROXY`；
    // 显式代理握手失败会自动回退直连，直连 DC 是默认路径。
    let proxy = if let Some(p) = explicit_proxy {
        if p.eq_ignore_ascii_case("none") || p.eq_ignore_ascii_case("direct") {
            None
        } else {
            Some(p.to_string())
        }
    } else {
        std::env::var("TATOTALK_PROXY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| std::env::var("POTATO_PROXY").ok().filter(|v| !v.trim().is_empty()))
    };

    if let Some(ref p_str) = proxy {
        // 2026-11-19 增强：以前只认 IP:port`--proxy myproxy.local:1080` 直接报
        // 「非法代理地址」。现在解析失败时回落到 DNS 解析。
        let proxy_addr: SocketAddr = match p_str.parse::<SocketAddr>() {
            Ok(a) => a,
            Err(_) => {
                use std::net::ToSocketAddrs;
                p_str
                    .to_socket_addrs()
                    .map_err(|e| format!("代理地址解析失败: {} ({})", p_str, e))?
                    .next()
                    .ok_or_else(|| format!("代理地址解析不到 IP: {}", p_str))?
            }
        };
        let mut s = TcpStream::connect_timeout(&proxy_addr, timeout).map_err(|e| format!("连接代理失败: {}", e))?;
        s.set_read_timeout(Some(timeout)).ok();
        s.set_write_timeout(Some(timeout)).ok();

        // SOCKS5 握手 (No Auth)
        s.write_all(b"\x05\x01\x00").map_err(|e| format!("SOCKS5 greeting 失败: {}", e))?;
        let mut resp = [0u8; 2];
        s.read_exact(&mut resp).map_err(|e| format!("读取 SOCKS5 greeting 失败: {}", e))?;
        if resp != [0x05, 0x00] {
            return Err("SOCKS5 握手被拒绝".to_string());
        }

        // SOCKS5 CONNECT
        let host_bytes = host.as_bytes();
        let mut req = Vec::with_capacity(7 + host_bytes.len());
        req.extend_from_slice(b"\x05\x01\x00\x03");
        req.push(host_bytes.len() as u8);
        req.extend_from_slice(host_bytes);
        req.extend_from_slice(&port.to_be_bytes());
        s.write_all(&req).map_err(|e| format!("SOCKS5 connect 失败: {}", e))?;

        let mut rep = [0u8; 4];
        s.read_exact(&mut rep).map_err(|e| format!("读取 SOCKS5 connect 响应失败: {}", e))?;
        if rep[1] != 0 {
            return Err(format!("SOCKS5 CONNECT 失败，错误码 {}", rep[1]));
        }

        // 吃掉绑定地址
        match rep[3] {
            1 => { let mut buf = [0u8; 6]; s.read_exact(&mut buf).ok(); }
            4 => { let mut buf = [0u8; 18]; s.read_exact(&mut buf).ok(); }
            3 => {
                let mut len = [0u8; 1];
                s.read_exact(&mut len).ok();
                let mut buf = vec![0u8; len[0] as usize + 2];
                s.read_exact(&mut buf).ok();
            }
            _ => {}
        }

        if debug_enabled() {
            eprintln!(
                "[connect] TCP OK vía proxy {} → {}:{}",
                p_str, host, port
            );
        }

        Ok((s, proxy))
    } else {
        let target = format!("{}:{}", host, port);
        let s = TcpStream::connect_timeout(&target.parse().map_err(|e| format!("地址解析失败: {}", e))?, timeout)
            .map_err(|e| format!("直连失败: {}", e))?;

        if debug_enabled() {
            eprintln!(
                "[connect] TCP OK → {}:{} (directo)",
                host, port
            );
        }

        Ok((s, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_endpoint_candidates_parses_netstat() {
        let out = concat!(
            "  TCP    10.20.0.1:61094        13.248.181.102:20334   ESTABLISHED     14828\n",
            "  TCP    10.20.0.1:60001        13.248.205.64:20334    ESTABLISHED     99\n",
            "  TCP    10.20.0.1:60002        198.20.0.31:443        ESTABLISHED     14828\n",
            "  TCP    10.20.0.1:60003        127.0.0.1:20334        ESTABLISHED     5\n"
        );
        let v = gui_endpoint_candidates(out);
        assert_eq!(v, vec!["13.248.181.102:20334".to_string()]);
    }

    #[test]
    fn proxy_variants_falls_back_to_direct() {
        assert_eq!(proxy_variants(Some("127.0.0.1:1080")), vec![
            Some("127.0.0.1:1080".to_string()),
            None
        ]);
        assert_eq!(proxy_variants(Some("none")), vec![None]);
        assert_eq!(proxy_variants(Some("  ")), vec![None]);
        assert_eq!(proxy_variants(None), vec![None]);
    }

    #[test]
    fn endpoint_candidates_order_and_dedupe() {
        let v = endpoint_candidates(
            Some("13.248.181.102:20334"),
            Some("  TCP    1.2.3.4:1  13.248.181.102:20334  ESTABLISHED  1\n"),
        );
        assert_eq!(v.first().unwrap(), "13.248.181.102:20334");
        assert_eq!(v.iter().filter(|e| *e == "13.248.181.102:20334").count(), 1);
        assert!(v.contains(&"13.248.205.64:20334".to_string()));
    }

    #[test]
    fn parse_bad_msg_notification_decodes_error_16() {
        let raw: [u8; 20] = [
            0x11, 0xf8, 0xef, 0xa7, // ctor 0xA7EFF811
            0x00, 0x00, 0x00, 0x00, 0x5f, 0x5b, 0x1f, 0x6b, // bad_msg_id
            0x01, 0x00, 0x00, 0x00, // bad_msg_seqno = 1
            0x10, 0x00, 0x00, 0x00, // error_code = 16
        ];
        let parsed = parse_bad_msg_notification(&raw).expect("should parse");
        assert_eq!(parsed.1, 1);
        assert_eq!(parsed.2, 16);
        assert_eq!(parsed.0 >> 32, 0x6b1f5b5f);
        assert!(parse_bad_msg_notification(&raw[..19]).is_none());
    }

    #[test]
    fn calc_time_offset_and_compute_msg_id_handle_skew() {
        let local_now: i64 = 1_797_217_119;
        let server_mid: i64 = 1_797_217_192i64 << 32;
        let off = calc_time_offset(server_mid, local_now);
        assert_eq!(off, 73);
        let m1 = compute_msg_id(local_now, off, 0);
        assert_eq!(m1 >> 32, 1_797_217_192);
        assert_eq!(m1 & 3, 0);
        let m2 = compute_msg_id(local_now, off, m1);
        assert_eq!(m2, m1 + 4);

        let neg_off = calc_time_offset(1_797_217_000i64 << 32, local_now);
        assert_eq!(neg_off, -119);
        let m3 = compute_msg_id(local_now, neg_off, 0);
        assert_eq!(m3 >> 32, 1_797_217_000);
    }

    #[test]
    fn unpack_msg_container_extracts_nested_messages() {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&CTOR_MSG_CONTAINER.to_le_bytes());
        pkt.extend_from_slice(&2u32.to_le_bytes());
        // item 1: pong (12 bytes)
        pkt.extend_from_slice(&(100i64 << 32).to_le_bytes());
        pkt.extend_from_slice(&1i32.to_le_bytes());
        pkt.extend_from_slice(&12u32.to_le_bytes());
        pkt.extend_from_slice(&CTOR_PONG.to_le_bytes());
        pkt.extend_from_slice(&0x12345678u64.to_le_bytes());
        // item 2: bad_msg_notification (20 bytes)
        pkt.extend_from_slice(&(200i64 << 32).to_le_bytes());
        pkt.extend_from_slice(&3i32.to_le_bytes());
        pkt.extend_from_slice(&20u32.to_le_bytes());
        pkt.extend_from_slice(&CTOR_BAD_MSG_NOTIFICATION.to_le_bytes());
        pkt.extend_from_slice(&0i64.to_le_bytes());
        pkt.extend_from_slice(&1i32.to_le_bytes());
        pkt.extend_from_slice(&16i32.to_le_bytes());

        let items = unpack_msg_container(&pkt).expect("container should unpack");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0, 100i64 << 32);
        assert_eq!(items[0].1.len(), 12);
        assert_eq!(items[1].0, 200i64 << 32);
        assert_eq!(items[1].1.len(), 20);
        assert!(unpack_msg_container(&items[0].1).is_none());
    }
}