
use crate::schema;
use crate::tl::TLWriter;
use crate::transport::PotatoConnection;
use crate::types;

#[allow(unused_imports)]
use super::*;

// 12. rpc — 通用调用任意 1280 个方法
// ---------------------------------------------------------------------------
pub fn cmd_rpc(
    conn: &mut PotatoConnection,
    method: &str,
    peer_arg: Option<&str>,
    args: &[(String, String)],
    as_json: bool,
) -> Result<(), String> {
    let cid = match schema::find_ctor(method) {
        Some(c) => c,
        None => {
            return Err(format!(
                "未知方法 '{}' —— 点号与下划线皆可，也可用 `potato schema` 查全部 1280 个",
                method
            ))
        }
    };

    let mut w = TLWriter::new();
    w.ctor(cid);

    // peer 的写入位置（原第 7 项缺陷）：
    //
    // 旧实现无脑把 --peer 写在 ctor 之后、所有 --arg 之前。但很多方法的
    // peer 在**第 2、第 3 个参数位**，而且 TL 里 `flags:int` 必须是第一个字段。
    // 旧写法会把 flags 挤到 peer 后面 → 参数错位 → 400。
    //
    // 现在两种写法都支持：
    //   a) 内联占位（推荐，能精确控制位置）：
    //      --arg peer=@DemoGroup   或   --arg channel=@MyChannel
    //      写在 --arg 序列的任意位置，就插在那一格。
    //   b) 旧用法 --peer <x>：仅当 --arg 里没有 peer 占位符时生效，
    //      仍然前置（对 getHistory 这类 peer 本就在首位的方法是对的）。
    let has_inline_peer = args.iter().any(|(n, _)| {
        matches!(n.as_str(), "peer" | "channel" | "user" | "from_id" | "to_peer")
    });
    if let Some(p) = peer_arg {
        let (spec, resolved_ah) = resolve_or_name(conn, p)?;
        if !has_inline_peer {
            write_input_peer(&mut w, &spec, resolved_ah)?;
        }
    }

    // 参数编码支持显式类型前缀，解决「flags 要 int32、vector 要带 count」这类
    // 扁平编码表达不了的问题（以前只能一律 int64/string，经常错位）：
    //   --arg name=int:5         → int32
    //   --arg name=long:123      → int64
    //   --arg name=0x1CB5C415:0  → 原样写构造器+int（用于空 vector 等）
    //   --arg name=vec:1,2,3     → vector<int32>{1,2,3}
    //   --arg name=str:hello     → TL string（显式）
    //   --arg name=hello         → 自动：纯数字当 int32，其余当 string
    for (name, val) in args {
        // 内联 peer 占位符：`--arg peer=@DemoGroup` / `--arg from_id=@Alice`
        // 直接写成对应的 inputPeer 结构，位置就是它在 --arg 序列里的位置。
        if matches!(name.as_str(), "peer" | "channel" | "user" | "from_id" | "to_peer") {
            let p = val.trim();
            if p.is_empty() {
                return Err(format!("--arg {} 的值不能为空", name));
            }
            let (spec, pah) = resolve_or_name(conn, p)?;
            // 2026-11-19：原来这里 to_peer 分支与普通分支代码完全一样，纯死代码
            write_input_peer(&mut w, &spec, pah)?;
            continue;
        }

        let raw = val.trim();
        if let Some((ty, body)) = raw.split_once(':') {
            match ty {
                "int" => {
                    let n: i32 = body.trim().parse()
                        .map_err(|_| format!("int 参数必须能解析成 i32: {}", body))?;
                    w.int(n);
                }
                "uint" => {
                    let n: u32 = body.trim().parse()
                        .map_err(|_| format!("uint 参数必须能解析成 u32: {}", body))?;
                    w.uint(n);
                }
                "long" | "i64" => {
                    let n: i64 = body.trim().parse()
                        .map_err(|_| format!("long 参数必须能解析成 i64: {}", body))?;
                    w.long(n);
                }
                "ulong" | "u64" => {
                    let n: u64 = body.trim().parse()
                        .map_err(|_| format!("ulong 参数必须能解析成 u64: {}", body))?;
                    w.ulong(n);
                }
                "str" | "string" => {
                    w.string(body);
                }
                "vec" => {
                    // vec:1,2,3 → vector<int32>
                    let parts: Vec<i32> = body
                        .split(',')
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim().parse::<i32>())
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| format!("vec 元素必须是 i32: {}", body))?;
                    w.ctor(types::C_VECTOR).int(parts.len() as i32);
                    for v in parts {
                        w.int(v);
                    }
                }
                "ctor" => {
                    // ctor:0x1CB5C415 → 直接写 4 字节构造器
                    let s = body.trim().trim_start_matches("0x").trim_start_matches("0X");
                    let c = u32::from_str_radix(s, 16)
                        .map_err(|_| format!("ctor 必须是十六进制: {}", body))?;
                    w.ctor(c);
                }
                "raw" => {
                    // raw:deadbeef → 原样写入任意二进制（试探复杂子结构用）
                    let s = body.trim();
                    if s.len() % 2 != 0 {
                        return Err(format!("raw 十六进制长度必须是偶数: {}", s));
                    }
                    let mut bytes = Vec::with_capacity(s.len() / 2);
                    let cs: Vec<char> = s.chars().collect();
                    for i in (0..cs.len()).step_by(2) {
                        let hi = cs[i].to_digit(16)
                            .ok_or_else(|| format!("非法十六进制字符: {}", cs[i]))?;
                        let lo = cs[i + 1].to_digit(16)
                            .ok_or_else(|| format!("非法十六进制字符: {}", cs[i + 1]))?;
                        bytes.push(((hi << 4) | lo) as u8);
                    }
                    w.buf.extend_from_slice(&bytes);
                }
                "bool" => {
                    // 按 Potato 的 boolTrue/boolFalse 构造器写
                    let t = body.trim().to_lowercase();
                    let c = if t == "true" || t == "1" { types::C_BOOL_TRUE } else { types::C_BOOL_FALSE };
                    w.ctor(c);
                }
                _ => {
                    // 没识别的前缀 —— 当成整段字符串，保持向后兼容
                    w.string(raw);
                }
            }
            continue;
        }

        // 无前缀：纯数字 -> int32（大多数 flags 都是 int32），其余 -> TL string
        if let Ok(n) = raw.parse::<i32>() {
            w.int(n);
        } else if let Ok(n) = raw.parse::<i64>() {
            w.long(n);
        } else {
            w.string(raw);
        }
    }

    let raw = conn.invoke(&w.build())?;
    let resp_ctor = if raw.len() >= 4 {
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
    } else {
        0
    };

    if as_json {
        println!(
            "{{\"method\":\"{}\",\"ctor\":\"0x{:08X}\",\"response_ctor\":\"0x{:08X}\",\"length\":{},\"hex\":\"{}\"}}",
            method, cid, resp_ctor, raw.len(), hex_string(&raw)
        );
    } else {
        println!("0x{:08X} -> 0x{:08X} ({} bytes)", cid, resp_ctor, raw.len());
        println!("raw ({} bytes)", raw.len());
        for (i, chunk) in raw.chunks(32).enumerate() {
            let hex: String = chunk.iter().map(|b| format!("{:02x} ", b)).collect();
            let asc: String = chunk.iter()
                .map(|&b| if (32..127).contains(&b) { b as char } else { '.' })
                .collect();
            println!("  {:04x}  {:<95}  {}", i * 32, hex.trim_end(), asc);
        }
    }
    Ok(())
}

fn hex_string(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

