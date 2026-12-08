// TL (Type Language) 序列化与反序列化原语

pub struct TLWriter {
    pub buf: Vec<u8>,
    /// 一旦写入超长的 bytes，这里记下原因；`build()` 会拒绝返回损坏的包。
    pub overflowed: Option<String>,
}

impl TLWriter {
    pub fn new() -> Self {
        TLWriter { buf: Vec::with_capacity(256), overflowed: None }
    }

    pub fn ctor(&mut self, c: u32) -> &mut Self {
        self.buf.extend_from_slice(&c.to_le_bytes());
        self
    }

    pub fn int(&mut self, v: i32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn uint(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn long(&mut self, v: i64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn ulong(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn string(&mut self, s: &str) -> &mut Self {
        self.bytes(s.as_bytes())
    }

    /// TL 的 bytes/string 长度前缀最多 3 字节（0xFE + 24 位），
    /// 上限 0xFFFFFF = 16,777,215 字节。
    /// **超过这个长度必须拒绝**，否则高位被丢弃、长度字段写错、
    /// 整个 TL 包从该处开始错位（不是报错，是静默写坏）。
    pub const MAX_BYTES_LEN: usize = 0xFF_FF_FF;

    /// 写入 TL bytes/string。
    /// 返回 Result —— 超长时返回错误，调用方必须处理。
    pub fn bytes_checked(&mut self, b: &[u8]) -> Result<&mut Self, String> {
        let n = b.len();
        if n > Self::MAX_BYTES_LEN {
            return Err(format!(
                "TL bytes 长度 {} 超过上限 {}（24 位长度字段），拒绝写入以免整包错位",
                n,
                Self::MAX_BYTES_LEN
            ));
        }
        if n < 254 {
            self.buf.push(n as u8);
        } else {
            self.buf.push(0xfe);
            self.buf.push((n & 0xff) as u8);
            self.buf.push(((n >> 8) & 0xff) as u8);
            self.buf.push(((n >> 16) & 0xff) as u8);
        }
        self.buf.extend_from_slice(b);
        while (self.buf.len() % 4) != 0 {
            self.buf.push(0);
        }
        Ok(self)
    }

    /// 向后兼容的写入：超长时 panic 前先截断保护不了，所以这里改为
    /// 「超长直接用 checked 的错误语义」—— 但我们不能在 &mut Self 链式调用里返回 Err。
    /// 折中：超长时写一个空 bytes 并标记 overflow，由 finalize 检查。
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        let n = b.len();
        if n > Self::MAX_BYTES_LEN {
            // 记录溢出，finalize 会拒绝 build
            self.overflowed = Some(format!(
                "TL bytes 长度 {} 超过 24 位上限 {}",
                n,
                Self::MAX_BYTES_LEN
            ));
            return self;
        }
        if n < 254 {
            self.buf.push(n as u8);
        } else {
            self.buf.push(0xfe);
            self.buf.push((n & 0xff) as u8);
            self.buf.push(((n >> 8) & 0xff) as u8);
            self.buf.push(((n >> 16) & 0xff) as u8);
        }
        self.buf.extend_from_slice(b);
        while (self.buf.len() % 4) != 0 {
            self.buf.push(0);
        }
        self
    }

    /// 取出序列化结果。若中途写过超长 bytes，这里 panic 是**故意的**——
    /// 但更好的是提供 try_build 让调用方失败。
    pub fn build(self) -> Vec<u8> {
        if let Some(reason) = self.overflowed {
            panic!("TL 包已损坏，拒绝构建: {}", reason);
        }
        self.buf
    }

    /// 安全版本：损坏时返回 Err 而不是 panic。
    pub fn try_build(self) -> Result<Vec<u8>, String> {
        if let Some(reason) = self.overflowed {
            return Err(reason);
        }
        Ok(self.buf)
    }

    /// 是否有写入过的超长字段
    pub fn is_overflowed(&self) -> bool {
        self.overflowed.is_some()
    }
}

pub struct TLReader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> TLReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        TLReader { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn ctor(&mut self) -> Result<u32, &'static str> {
        self.uint()
    }

    pub fn peek_uint(&self) -> Option<u32> {
        if self.remaining() < 4 { None } else {
            let b = [self.data[self.pos], self.data[self.pos+1], self.data[self.pos+2], self.data[self.pos+3]];
            Some(u32::from_le_bytes(b))
        }
    }

    pub fn uint(&mut self) -> Result<u32, &'static str> {
        if self.remaining() < 4 { return Err("EOF reading uint"); }
        let b = [self.data[self.pos], self.data[self.pos+1], self.data[self.pos+2], self.data[self.pos+3]];
        self.pos += 4;
        Ok(u32::from_le_bytes(b))
    }

    pub fn int(&mut self) -> Result<i32, &'static str> {
        self.uint().map(|u| u as i32)
    }

    pub fn ulong(&mut self) -> Result<u64, &'static str> {
        if self.remaining() < 8 { return Err("EOF reading ulong"); }
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.data[self.pos..self.pos+8]);
        self.pos += 8;
        Ok(u64::from_le_bytes(b))
    }

    pub fn long(&mut self) -> Result<i64, &'static str> {
        self.ulong().map(|u| u as i64)
    }

    pub fn bytes(&mut self) -> Result<Vec<u8>, &'static str> {
        if self.remaining() < 1 { return Err("EOF reading bytes length"); }
        let first = self.data[self.pos];
        let (n, header_len) = if first < 254 {
            (first as usize, 1)
        } else {
            if self.remaining() < 4 { return Err("EOF reading 24-bit bytes length"); }
            let b0 = self.data[self.pos+1] as usize;
            let b1 = self.data[self.pos+2] as usize;
            let b2 = self.data[self.pos+3] as usize;
            ((b2 << 16) | (b1 << 8) | b0, 4)
        };
        self.pos += header_len;
        if self.remaining() < n { return Err("EOF reading bytes payload"); }
        let res = self.data[self.pos..self.pos+n].to_vec();
        self.pos += n;
        // 4 字节绝对对齐
        self.pos = (self.pos + 3) & !3;
        Ok(res)
    }

    pub fn string(&mut self) -> Result<String, &'static str> {
        let b = self.bytes()?;
        Ok(String::from_utf8_lossy(&b).to_string())
    }
}
