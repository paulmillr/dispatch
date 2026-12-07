//! JSON for definitions and external harness text; objects keep their key order.

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(i64),
    /// A valid JSON number outside the integer API, retained exactly without a float conversion.
    Decimal(String),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// JSON text for external reports; binary protocol records never pass through this representation.
    pub fn write(&self) -> String {
        match self {
            Self::Null => "null".into(),
            Self::Bool(value) => value.to_string(),
            Self::Number(value) => value.to_string(),
            Self::Decimal(value) => value.clone(),
            Self::Text(value) => {
                let mut text = String::from("\"");
                for c in value.chars() {
                    match c {
                        '"' => text.push_str("\\\""),
                        '\\' => text.push_str("\\\\"),
                        c if c < ' ' => text.push_str(&format!("\\u{:04x}", c as u32)),
                        c => text.push(c),
                    }
                }
                text.push('"'); text
            },
            Self::List(values) => format!("[{}]", values.iter().map(Self::write).collect::<Vec<_>>().join(",")),
            Self::Object(fields) => format!("{{{}}}", fields.iter().map(|(key,value)| format!("{}:{}", Self::Text(key.clone()).write(), value.write())).collect::<Vec<_>>().join(",")),
        }
    }
    /// Foundation layout used by agent settings: sorted keys, two-space indentation capped at sixteen levels.
    pub fn write_pretty(&self, slash: bool) -> String {
        fn write(value: &Json, depth: usize, slash: bool) -> String {
            let indent = |level: usize| "  ".repeat(level.min(16));
            let children: Option<Vec<String>> = match value {
                Json::List(values) => Some(values.iter().map(|v| write(v, depth+1, slash)).collect()),
                Json::Object(fields) => {
                    let mut fields: Vec<_> = fields.iter().collect();
                    fields.sort_by(|a,b| a.0.cmp(&b.0));
                    Some(fields.into_iter().map(|(k,v)| format!("{} : {}", write(&Json::Text(k.clone()), depth+1, slash), write(v, depth+1, slash))).collect())
                }
                _ => None,
            };
            if let Some(children) = children {
                let (open,close) = if matches!(value,Json::List(_)) { ('[',']') } else { ('{','}') };
                let body = children.iter().map(|v| format!("{}{v}",indent(depth+1))).collect::<Vec<_>>().join(",\n");
                return if children.is_empty() { format!("{open}\n\n{}{close}",indent(depth)) } else { format!("{open}\n{body}\n{}{close}",indent(depth)) };
            }
            let text=value.write();
            if slash && matches!(value,Json::Text(_)) { text.replace('/',"\\/") } else { text }
        }
        write(self, 0, slash)
    }
    pub fn parse(text: &str) -> Result<Json, String> {
        let mut parser = Parser { bytes: text.as_bytes(), at: 0 };
        let value = parser.value()?;
        parser.space();
        if parser.at != parser.bytes.len() {
            return Err(format!("text after the value at byte {}", parser.at));
        }
        Ok(value)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        if let Json::Text(t) = self { Some(t) } else { None }
    }

    pub fn number(&self) -> Option<i64> {
        if let Json::Number(n) = self { Some(*n) } else { None }
    }

    pub fn list(&self) -> Option<&[Json]> {
        if let Json::List(l) = self { Some(l) } else { None }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        for _ in self.bytes[self.at..].iter().take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> Result<(), String> {
        self.space();
        if self.bytes.get(self.at) != Some(&byte) {
            return Err(format!("expected '{}' at byte {}", byte as char, self.at));
        }
        self.at += 1;
        Ok(())
    }

    fn value(&mut self) -> Result<Json, String> {
        self.space();
        let rest = &self.bytes[self.at..];
        for (word, value) in [("null", Json::Null), ("true", Json::Bool(true)), ("false", Json::Bool(false))] {
            if rest.starts_with(word.as_bytes()) {
                self.at += word.len();
                return Ok(value);
            }
        }
        match rest.first() {
            Some(b'"') => self.string().map(Json::Text),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.bytes.get(self.at) == Some(&b']') {
                    self.at += 1;
                    return Ok(Json::List(items));
                }
                loop {
                    items.push(self.value()?);
                    self.space();
                    match self.bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        _ => return self.eat(b']').map(|()| Json::List(items)),
                    }
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut pairs = Vec::new();
                self.space();
                if self.bytes.get(self.at) == Some(&b'}') {
                    self.at += 1;
                    return Ok(Json::Object(pairs));
                }
                loop {
                    self.space();
                    let key = self.string()?;
                    self.eat(b':')?;
                    pairs.push((key, self.value()?));
                    self.space();
                    match self.bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        _ => return self.eat(b'}').map(|()| Json::Object(pairs)),
                    }
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let start = self.at;
                if self.bytes[self.at] == b'-' { self.at += 1; }
                match self.bytes.get(self.at) {
                    Some(b'0') => self.at += 1,
                    Some(b'1'..=b'9') => { self.digits(); },
                    _ => return Err(format!("expected a number at byte {start}")),
                }
                if self.bytes.get(self.at) == Some(&b'.') {
                    self.at += 1;
                    if self.digits() == 0 { return Err(format!("expected fraction digits at byte {}", self.at)); }
                }
                if matches!(self.bytes.get(self.at), Some(b'e' | b'E')) {
                    self.at += 1;
                    if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) { self.at += 1; }
                    if self.digits() == 0 { return Err(format!("expected exponent digits at byte {}", self.at)); }
                }
                let text = std::str::from_utf8(&self.bytes[start..self.at]).unwrap();
                Ok(if text == "-0" { Json::Decimal(text.into()) }
                    else { text.parse().map(Json::Number).unwrap_or_else(|_| Json::Decimal(text.into())) })
            }
            _ => Err(format!("unexpected input at byte {}", self.at)),
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        for _ in self.bytes[self.at..].iter().take_while(|b| b.is_ascii_digit()) { self.at += 1; }
        self.at - start
    }

    fn hex(&mut self) -> Result<u16, String> {
        let end = self.at.checked_add(4).ok_or("unicode escape overflow")?;
        let bytes = self.bytes.get(self.at..end).ok_or("incomplete unicode escape")?;
        let value = bytes.iter().try_fold(0u16, |value, byte| {
            char::from(*byte).to_digit(16).map(|digit| (value << 4) | digit as u16)
        }).ok_or_else(|| format!("invalid unicode escape at byte {}", self.at))?;
        self.at = end;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, String> {
        self.eat(b'"')?;
        let mut out = Vec::new();
        loop {
            // Copy ordinary UTF-8 bytes together; only quotes, escapes and controls need a branch.
            let rest = &self.bytes[self.at..];
            let end = rest.iter().position(|&b| b < 0x20 || matches!(b, b'"' | b'\\'))
                .ok_or("unterminated string")?;
            out.extend_from_slice(&rest[..end]);
            self.at += end + 1;
            match rest[end] {
                b'"' => return String::from_utf8(out).map_err(|_| "string is not UTF-8".into()),
                b'\\' => {
                    let escape = *self.bytes.get(self.at).ok_or("unterminated string")?;
                    self.at += 1;
                    let plain = match escape {
                        b'"' | b'\\' | b'/' => escape,
                        b'n' => b'\n',
                        b't' => b'\t',
                        b'r' => b'\r',
                        b'b' => 8,
                        b'f' => 12,
                        b'u' => {
                            let first = self.hex()?;
                            let code = if (0xd800..=0xdbff).contains(&first) {
                                if self.bytes.get(self.at..self.at + 2) != Some(b"\\u") {
                                    return Err("missing low unicode surrogate".into());
                                }
                                self.at += 2;
                                let second = self.hex()?;
                                if !(0xdc00..=0xdfff).contains(&second) { return Err("invalid low unicode surrogate".into()); }
                                0x10000 + ((u32::from(first) - 0xd800) << 10) + u32::from(second) - 0xdc00
                            } else { u32::from(first) };
                            let value = char::from_u32(code).ok_or("invalid unicode scalar")?;
                            let mut bytes = [0; 4];
                            out.extend_from_slice(value.encode_utf8(&mut bytes).as_bytes());
                            continue;
                        }
                        _ => return Err(format!("invalid escape at byte {}", self.at)),
                    };
                    out.push(plain);
                }
                0..=31 => return Err("unescaped control byte in string".into()),
                _ => unreachable!(),
            }
        }
    }
}
