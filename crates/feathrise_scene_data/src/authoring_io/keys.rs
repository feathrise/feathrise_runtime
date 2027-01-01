//! 为字节和流式入口统一检查 UTF-8 和对象键。数值与 JSON 语法仍由 serde_json 解析。
use std::collections::HashSet;
use std::io::{self, Read};

/// serde 对未知字段直接跳过，对 Value 的重名键则取最后一个。两种读法都必须在丢失信息前拒绝歧义。
/// 只保留未闭合对象的键和跨块的键名，不为流式读取的整个工程再造一份 Value 或字节副本。
#[derive(Default)]
pub(super) struct Keys {
    scopes: Vec<Option<HashSet<String>>>,
    expecting_key: bool,
    in_string: bool,
    escaped: bool,
    key: Vec<u8>,
    line: usize,
    column: usize,
    incomplete: Vec<u8>, // 只保留跨块 UTF-8 字符的前缀。
}

impl Keys {
    fn utf8(&mut self, mut bytes: &[u8]) -> serde_json::Result<()> {
        use serde::de::Error;
        // 与整片 from_utf8 一致，坏字符定位到首字节。续字节仍计入本块后续错误的列号。
        let chunk = bytes;
        // 同一块的结构检查可能提前失败，解析器收尾时列号还没走到这个残缺字符。
        let start = self.column.saturating_sub(self.incomplete.len()) + 1;
        let error = || serde_json::Error::custom(format!("JSON 不是有效 UTF-8 at line {} column {start}", self.line + 1));
        while !self.incomplete.is_empty() {
            let (first, rest) = bytes.split_first().ok_or_else(error)?;
            self.incomplete.push(*first);
            bytes = rest;
            match std::str::from_utf8(&self.incomplete) {
                Ok(_) => self.incomplete.clear(),
                Err(e) if e.error_len().is_none() && bytes.is_empty() => return Ok(()),
                Err(e) if e.error_len().is_none() => continue,
                Err(_) => return Err(error()),
            }
        }
        if let Err(e) = std::str::from_utf8(bytes) {
            if e.error_len().is_some() {
                let valid = &chunk[..chunk.len() - bytes.len() + e.valid_up_to()];
                let line = self.line + valid.iter().filter(|&&b| b == b'\n').count();
                let col = valid.iter().rposition(|&b| b == b'\n').map_or(self.column + valid.len(), |i| valid.len() - i - 1);
                return Err(serde_json::Error::custom(format!("JSON 不是有效 UTF-8 at line {} column {}", line + 1, col + 1)));
            }
            self.incomplete.extend_from_slice(&bytes[e.valid_up_to()..]);
        }
        Ok(())
    }

    pub(super) fn check(&mut self, bytes: &[u8]) -> serde_json::Result<()> {
        self.utf8(bytes)?;
        use serde::de::Error;
        for &b in bytes {
            if b == b'\n' {
                self.line += 1;
                self.column = 0;
            } else {
                self.column += 1;
            }
            if self.in_string {
                if !self.key.is_empty() {
                    self.key.push(b);
                }
                if self.escaped {
                    self.escaped = false;
                } else if b == b'\\' {
                    self.escaped = true;
                } else if b == b'"' {
                    self.in_string = false;
                    if !self.key.is_empty() {
                        // 让 JSON 解码器处理转义和代理对，"\u0061" 与 "a" 是同一个字段。
                        let name: String = serde_json::from_slice(&self.key).map_err(|e| {
                            serde_json::Error::custom(format!("字段名无效：{e} at line {} column {}", self.line + 1, self.column))
                        })?;
                        self.key.clear();
                        // raw_value 功能将此内部键当成原文令牌。作者扩展不能借它绕过类型与重复键校验。
                        if name == "$serde_json::private::RawValue" {
                            return Err(serde_json::Error::custom(format!(
                                "保留字段 {name} at line {} column {}", self.line + 1, self.column
                            )));
                        }
                        if let Some(Some(names)) = self.scopes.last_mut() {
                            if names.contains(&name) {
                                return Err(serde_json::Error::custom(format!(
                                    "重复字段 {name:?} at line {} column {}", self.line + 1, self.column
                                )));
                            }
                            names.insert(name);
                        }
                    }
                }
                continue;
            }
            match b {
                b'{' | b'[' => {
                    // serde_json 默认递归预算 128，进入容器先扣一次。预检也要在同一层停下，
                    // 避免未闭合输入在真正解码前就按每个左括号分配作用域。
                    if self.scopes.len() + 1 >= 128 {
                        return Err(serde_json::Error::custom(format!(
                            "JSON 嵌套超出解析器深度限制 at line {} column {}", self.line + 1, self.column
                        )));
                    }
                    self.expecting_key = b == b'{';
                    self.scopes.push(self.expecting_key.then(HashSet::new));
                }
                b']' | b'}' => {
                    self.scopes.pop();
                    self.expecting_key = false;
                }
                b',' => self.expecting_key = matches!(self.scopes.last(), Some(Some(_))),
                b'"' => {
                    self.in_string = true;
                    if self.expecting_key {
                        self.key.push(b);
                        self.expecting_key = false;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Checked<R>(pub R, pub Keys);

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        if !buf.is_empty() {
            self.1.check(&buf[..n]).map_err(io::Error::other)?;
        }
        Ok(n)
    }
}
