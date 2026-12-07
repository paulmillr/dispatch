//! Codex native tool fields and external output presentation; no helper wire or runtime values.
use codegen::json::Json;
use messages::api::{self,ChatContent as Block,ChatTool as Tool};
use std::path::Path;
use super::records::decode;
use crate::parts::chat::tool;

#[derive(PartialEq)]
enum Kind {Object,Null,Other}
trait Native {
    fn array(&self)->Option<std::slice::Iter<'_,Json>>;
    fn object(&self)->Option<impl Iterator<Item=(&str,&Json)>>;
    fn boolean(&self)->Option<bool>;
    fn kind(&self)->Kind;
}
impl Native for Json {
    fn array(&self)->Option<std::slice::Iter<'_,Json>> {self.list().map(|values|values.iter())}
    fn object(&self)->Option<impl Iterator<Item=(&str,&Json)>> {if let Json::Object(fields)=self {Some(fields.iter().map(|(key,value)|(key.as_str(),value)))}else{None}}
    fn boolean(&self)->Option<bool> {if let Json::Bool(value)=self{Some(*value)}else{None}}
    fn kind(&self)->Kind {match self{Json::Object(_)=>Kind::Object,Json::Null=>Kind::Null,_=>Kind::Other}}
}
fn boolean(value:&Json)->Option<bool>{value.boolean()}
fn array(value:&Json)->Option<std::slice::Iter<'_,Json>>{value.array()}
fn real(value:&Json)->Option<f64>{match value{Json::Number(value)=>Some(*value as f64),Json::Decimal(value)=>value.parse().ok(),_=>None}}
fn attachment(text:String)->Block {Block::Attachment(api::ChatContentAttachment{path:text.into_bytes()})}
fn text(block:&Block)->&str {match block{Block::Code(code)=>&code.text,Block::Markdown(text)=>&text.text,Block::Attachment(value)=>std::str::from_utf8(&value.path).unwrap_or_default(),Block::File(file)=>file.name.as_deref().unwrap_or_default(),_=>""}}
pub fn status(value:&str,started:bool)->api::ChatPatch {
    match value {"generating"=>api::ChatPatch::GENERATING,"applying"=>api::ChatPatch::APPLYING,"completed"=>api::ChatPatch::COMPLETED,"failed"=>api::ChatPatch::FAILED,"declined"=>api::ChatPatch::DECLINED,"interrupted"=>api::ChatPatch::INTERRUPTED,_ if started=>api::ChatPatch::APPLYING,_=>api::ChatPatch::COMPLETED}
}
pub(crate) fn command(value: &Json) -> Option<String> {
    // Decode native shell argv for display; read-command classification keeps its literal grammar.
    let words = |text: &str| -> Option<Vec<String>> {
        let (mut words, mut word, mut quoted) = (Vec::new(), None::<String>, None::<char>);
        let mut characters = text.chars();
        for _ in 0..=text.len() {
            let Some(character) = characters.next() else {
                break;
            };
            match (quoted, character) {
                (Some('\''), '\'') | (Some('"'), '"') => quoted = None,
                (Some('\''), _) => word.get_or_insert_default().push(character),
                (Some(_), '\\') | (None, '\\') => {
                    let next = characters.next()?;
                    let word = word.get_or_insert_default();
                    if quoted.is_some() && !matches!(next, '\\' | '"' | '$' | '`' | '\n') {
                        word.push('\\');
                    }
                    word.push(next);
                }
                (Some(_), _) => word.get_or_insert_default().push(character),
                (None, '\'' | '"') => {
                    quoted = Some(character);
                    word.get_or_insert_default();
                }
                (None, _) if character.is_whitespace() => words.extend(word.take()),
                (None, _) => word.get_or_insert_default().push(character),
            }
        }
        quoted
            .is_none()
            .then(|| words.into_iter().chain(word).collect())
    };
    let words = value.text().and_then(words);
    let arguments = if let Some(words) = &words {
        words.iter().map(String::as_str).collect()
    } else if let Some(command) = value.text() {
        return Some(command.into());
    } else {
        value.array()?.map(Json::text).collect::<Option<Vec<_>>>()?
    };
    match arguments[..] {
        [] => value.text().map(str::to_owned),
        [shell, "-c" | "-lc", command]
            if matches!(
                shell.rsplit('/').next(),
                Some("sh" | "bash" | "zsh" | "dash" | "fish")
            ) =>
        {
            Some(command.into())
        }
        _ if value.text().is_some() => value.text().map(str::to_owned),
        _ => Some(
            arguments
                .iter()
                .map(|argument| {
                    if !argument.is_empty()
                        && argument.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric() || b"_./:@%+=,-".contains(&byte)
                        })
                    {
                        (*argument).to_owned()
                    } else {
                        format!("'{}'", argument.replace('\'', "'\\''"))
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

/// Foundation printable: strings stay raw, other values are pretty sorted JSON; upstream TranscriptReader.swift:203-208.
pub fn printable(value: &Json) -> String {
    value.text().map(str::to_owned).unwrap_or_else(|| {
        value.write_pretty(true)
    })
}

/// Display-only decoding of native function output; upstream ToolOutput.swift:5-131.
#[derive(Default)]
struct Output {
    blocks: Vec<Block>,
    code: Option<i64>,
    failed: bool,
    running: bool,
}

impl Output {
    fn append(&mut self, other: Output) {
        self.blocks.extend(other.blocks);
        if self.code.is_none_or(|code| code == 0) {
            self.code = other.code.or(self.code);
        }
        self.failed |= other.failed;
        self.running |= other.running;
    }

    /// Exact observed transport header: `<status>\nWall time <n> seconds\nOutput:\n` or `Wall time: <n> seconds\nOutput:`.
    fn header(raw: &str) -> Option<(&str, &str)> {
        fn seconds(rest: &str) -> Option<&str> {
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
            let (whole, fraction) = rest[..end].split_once('.').unwrap_or((&rest[..end], "0"));
            if whole.is_empty() || fraction.is_empty() || fraction.contains('.') {
                return None;
            }
            rest[end..].strip_prefix(" seconds\nOutput:")
        }
        if let Some(rest) = raw.strip_prefix("Wall time: ") {
            let rest = seconds(rest)?;
            return (rest.is_empty() || rest.starts_with('\n'))
                .then(|| ("", rest.get(1..).unwrap_or("")));
        }
        let (status, rest) = raw.split_once('\n')?;
        if !matches!(
            status,
            "Script completed" | "Script failed" | "Script terminated"
        ) && status
            .strip_prefix("Script running with cell ID ")
            .is_none_or(str::is_empty)
        {
            return None;
        }
        Some((
            status,
            seconds(rest.strip_prefix("Wall time ")?)?.strip_prefix('\n')?,
        ))
    }

    fn decode(raw: &str, depth: usize, prose: bool) -> Output {
        let document = decode(raw.as_bytes()).ok();
        let value = document.as_ref();
        let fallback = || Output {
            blocks: if raw.is_empty() {
                Vec::new()
            } else if value.is_some() {
                vec![Block::Code(api::ChatContentCode{
                    language: "json".into(),
                    text: raw.into(),
                })]
            } else if prose {
                vec![Block::Markdown(api::ChatContentMarkdown{text:raw.into()})]
            } else {
                vec![Block::Code(api::ChatContentCode{
                    language: "text".into(),
                    text: raw.into(),
                })]
            },
            ..Output::default()
        };
        if depth >= 6 {
            return fallback();
        }
        if let Some(object) = value.filter(|value| value.object().is_some()) {
            if let Some(output) = object.get("output").and_then(Json::text)
                && (object.get("exit_code").is_some()
                    || object.get("chunk_id").is_some()
                    || object.get("wall_time_seconds").is_some()
                    || object.get("session_id").and_then(Json::number).is_some())
            {
                let mut result = Output::decode(output, depth + 1, false);
                let exit = object.get("exit_code").and_then(Json::number);
                result.code = exit.or(result.code);
                result.failed |= result.code.is_some_and(|code| code != 0);
                result.running |=
                    object.get("session_id").and_then(Json::number).is_some() && exit.is_none();
                return result;
            }
            if let Some(content) = object.get("content").and_then(objects)
                && (content.iter().any(|item| Content::read(*item).is_some())
                    || object.get("structuredContent").is_some()
                    || object.get("isError").and_then(boolean).is_some())
            {
                let mut result = Output::items(&content, depth);
                result.failed |= object.get("isError").and_then(boolean) == Some(true);
                // Structured data can add information absent from the text.
                if let Some(structured) = object
                    .get("structuredContent")
                    .filter(|value| value.kind() != Kind::Null)
                {
                    result.blocks.push(Block::Code(api::ChatContentCode{
                        language: "json".into(),
                        text: printable(structured),
                    }));
                }
                return result;
            }
        }
        if let Some(items) = value.and_then(objects).filter(|items| !items.is_empty()) {
            if items
                .iter()
                .all(|item| item.get("type").and_then(Json::text).is_some())
                && items.iter().any(|item| Content::read(*item).is_some())
            {
                return Output::items(&items, depth);
            }
            fn status(item: &Json) -> Option<&str> {
                item.get("status").and_then(Json::text)
            }
            if items.iter().all(|item| {
                status(*item) == Some("fulfilled") && item.get("value").is_some()
                    || status(*item) == Some("rejected") && item.get("reason").is_some()
            }) {
                let mut result = Output::default();
                for item in items {
                    if let Some(reason) = item
                        .get("reason")
                        .filter(|_| status(item) == Some("rejected"))
                    {
                        result.failed = true;
                        result.blocks.push(Block::Code(api::ChatContentCode{
                            language: "text".into(),
                            text: "Request failed: ".to_owned() + &printable(reason),
                        }));
                    } else {
                        result.append(Output::decode(
                            &printable(item.get("value").unwrap()),
                            depth + 1,
                            false,
                        ));
                    }
                }
                return result;
            }
        }
        // Exact observed transport headers only; a program's own Output: line is not an envelope.
        if raw.starts_with("Chunk ID:")
            && let Some((header, rest)) = raw.split_once("\nOutput:\n")
        {
            let code = header
                .split('\n')
                .find_map(|line| line.strip_prefix("Process exited with code "))
                .and_then(|code| code.parse::<i64>().ok());
            let mut result = Output::decode(rest, depth + 1, false);
            result.code = code.or(result.code);
            result.failed |= code.is_some_and(|code| code != 0);
            result.running |=
                code.is_none() && header.contains("\nProcess running with session ID ");
            return result;
        }
        if let Some((status, rest)) = Output::header(raw) {
            let mut result = Output::decode(rest, depth + 1, prose);
            result.failed |= status == "Script failed";
            let notice = if status.starts_with("Script running ") {
                result.running = true;
                "Tools are still running\u{2026}"
            } else if status == "Script terminated" {
                "Tool activity stopped"
            } else {
                ""
            };
            if !notice.is_empty() {
                result.blocks.insert(0, attachment(notice.into()));
            }
            return result;
        }
        fallback()
    }

    fn items(items: &[&Json], depth: usize) -> Output {
        let mut result = Output::default();
        for item in items {
            match Content::read(*item) {
                Some(Content::Text(text)) => result.append(Output::decode(text, depth + 1, true)),
                Some(Content::Attachment(text)) => {
                    result.blocks.push(attachment(text.into()))
                }
                // Future or malformed items stay visible.
                None => result.blocks.push(Block::Code(api::ChatContentCode{
                    language: "json".into(),
                    text: printable(*item),
                })),
            }
        }
        result
    }
}

/// Foundation `as? [[String: Any]]`: every element must be an object.
fn objects(value: &Json) -> Option<Vec<&Json>> {
    value
        .array()?
        .map(|item| item.object().map(|_| item))
        .collect()
}

/// Recognition and rendering share one validation; upstream ToolOutput.swift:95-117.
enum Content<'a> {
    Text(&'a str),
    Attachment(&'static str),
}

impl<'a> Content<'a> {
    fn read(item: &'a Json) -> Option<Self> {
        let has = |key| item.get(key).and_then(Json::text).is_some();
        Some(match item.get("type")?.text()? {
            "input_text" | "output_text" | "text" => Content::Text(item.get("text")?.text()?),
            "input_image" if has("image_url") => {
                Content::Attachment("Image \u{b7} available in Tool details")
            }
            "image" if has("data") => Content::Attachment("Image \u{b7} available in Tool details"),
            "input_audio" if has("audio_url") => {
                Content::Attachment("Audio \u{b7} available in Tool details")
            }
            "audio" if has("data") => Content::Attachment("Audio \u{b7} available in Tool details"),
            "encrypted_content" if has("encrypted_content") => {
                Content::Attachment("Encrypted content")
            }
            _ => return None,
        })
    }
}

fn json5(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let next = |from: usize| {
        chars[from.min(chars.len())..]
            .iter()
            .find(|c| !c.is_whitespace())
            .copied()
    };
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    for _ in 0..=chars.len() {
        let Some(&c) = chars.get(index) else {
            return Some(out);
        };
        let word: String = chars[index..]
            .iter()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '+' | '-'))
            .collect();
        match c {
            '/' if chars.get(index + 1) == Some(&'/') => {
                index += chars[index..]
                    .iter()
                    .position(|c| *c == '\n')
                    .unwrap_or(chars.len() - index);
            }
            '/' if chars.get(index + 1) == Some(&'*') => {
                let end = chars[index + 2..]
                    .windows(2)
                    .position(|pair| pair == ['*', '/'])?;
                index += end + 4;
            }
            '"' | '\'' => {
                out.push('"');
                index += 1;
                for _ in 0..chars.len() {
                    let ch = *chars.get(index)?;
                    index += 1;
                    match ch {
                        _ if ch == c => break,
                        '"' => out.push_str("\\\""),
                        '\\' => {
                            let escaped = *chars.get(index)?;
                            index += 1;
                            match escaped {
                                '\n' => {}
                                '\r' => index += usize::from(chars.get(index) == Some(&'\n')),
                                '\'' => out.push('\''),
                                'x' => {
                                    let hex: String = chars.get(index..index + 2)?.iter().collect();
                                    out.push_str(&format!("\\u00{}", hex));
                                    index += 2;
                                }
                                _ => {
                                    out.push('\\');
                                    out.push(escaped);
                                }
                            }
                        }
                        _ => out.push(ch),
                    }
                }
                out.push('"');
            }
            ',' if matches!(next(index + 1), Some('}' | ']')) => index += 1,
            _ if c == '_' || c == '$' || c.is_alphabetic() => {
                let name: String = word
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
                    .collect();
                index += name.chars().count();
                if next(index) == Some(':') {
                    out.push_str(&format!("\"{name}\""));
                } else if matches!(name.as_str(), "true" | "false" | "null") {
                    out.push_str(&name);
                } else {
                    return None;
                }
            }
            '+' | '-' | '.' | '0'..='9' => {
                index += word.chars().count();
                let (sign, body) = match word.strip_prefix('-') {
                    Some(body) => ("-", body),
                    None => ("", word.strip_prefix('+').unwrap_or(&word)),
                };
                let number = match body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
                    Some(hex) => u64::from_str_radix(hex, 16).ok()?.to_string(),
                    None => {
                        let body = if body.starts_with('.') {
                            format!("0{body}")
                        } else {
                            body.to_owned()
                        };
                        let body = body
                            .strip_suffix('.')
                            .map_or(body.clone(), |body| format!("{body}.0"));
                        body.parse::<f64>().ok().filter(|value| value.is_finite())?;
                        body
                    }
                };
                out.push_str(sign);
                out.push_str(&number);
            }
            _ => {
                out.push(c);
                index += 1;
            }
        }
    }
    Some(out)
}

/// Literal `tools.<name>(<object or string>)` calls in Code Mode source with their char ranges
/// (`tools` through `)`), for display only: no evaluation; templates and regex literals give up;
/// at most 32; upstream ToolOrchestration.swift:42-118. Arguments are JSON5 like the old parser.
pub(crate) fn extract(source: &str) -> Vec<(chat::Item, std::ops::Range<usize>)> {
    if source.len() > 131_072 {
        return Vec::new();
    }
    let chars: Vec<char> = source.chars().collect();
    let identifier = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let whitespace = |index: &mut usize| {
        let skipped = chars[(*index).min(chars.len())..]
            .iter()
            .take_while(|c| c.is_whitespace())
            .count();
        *index += skipped;
    };
    // Past a quoted string starting at `index`; false if it never closes.
    let quoted = |index: &mut usize| {
        let quote = chars[*index];
        *index += 1;
        for _ in 0..=chars.len() {
            match chars.get(*index) {
                None => return false,
                Some('\\') => *index += 2,
                Some(&c) if c == quote => {
                    *index += 1;
                    return true;
                }
                Some(_) => *index += 1,
            }
        }
        false
    };
    let mut requests = Vec::new();
    let mut index = 0;
    for _ in 0..=chars.len() {
        let Some(&c) = chars.get(index) else {
            break;
        };
        match c {
            '`' => return Vec::new(),
            '"' | '\'' => {
                if !quoted(&mut index) {
                    return Vec::new();
                }
                continue;
            }
            '/' if chars.get(index + 1) == Some(&'/') => {
                index += chars[index..].iter().take_while(|c| **c != '\n').count();
                continue;
            }
            '/' if chars.get(index + 1) == Some(&'*') => {
                let Some(end) = (index + 2..chars.len().saturating_sub(1))
                    .find(|at| chars[*at] == '*' && chars[*at + 1] == '/')
                else {
                    return Vec::new();
                };
                index = end + 2;
                continue;
            }
            '/' => return Vec::new(),
            _ if !identifier(c) => {
                index += 1;
                continue;
            }
            _ => {}
        }
        let start = index;
        index += chars[index..]
            .iter()
            .take_while(|c| identifier(**c))
            .count();
        if chars[start..index].iter().collect::<String>() != "tools" {
            continue;
        }
        // Reject other.tools and other?.tools.
        let before = chars[..start].iter().rev().find(|c| !c.is_whitespace());
        if before == Some(&'.') {
            continue;
        }
        whitespace(&mut index);
        if chars.get(index) != Some(&'.') {
            continue;
        }
        index += 1;
        whitespace(&mut index);
        let name_start = index;
        index += chars[index..]
            .iter()
            .take_while(|c| identifier(**c))
            .count();
        let name: String = chars[name_start..index].iter().collect();
        if name.is_empty() {
            continue;
        }
        whitespace(&mut index);
        if chars.get(index) != Some(&'(') {
            continue;
        }
        index += 1;
        whitespace(&mut index);
        let argument_start = index;
        match chars.get(index) {
            None => return Vec::new(),
            Some('{') => {
                let mut depth = 0;
                for _ in 0..=chars.len() {
                    match chars.get(index) {
                        Some('"' | '\'') => {
                            if !quoted(&mut index) {
                                return Vec::new();
                            }
                        }
                        Some(c) => {
                            depth += match c {
                                '{' => 1,
                                '}' => -1,
                                _ => 0,
                            };
                            index += 1;
                        }
                        None => break,
                    }
                    if depth == 0 || index >= chars.len() {
                        break;
                    }
                }
                if depth != 0 {
                    return Vec::new();
                }
            }
            Some('"' | '\'') => {
                if !quoted(&mut index) {
                    return Vec::new();
                }
            }
            Some(_) => continue,
        }
        let argument: String = chars[argument_start..index].iter().collect();
        whitespace(&mut index);
        if chars.get(index) != Some(&')') {
            continue;
        }
        let Some(value) = json5(&argument).and_then(|text| decode(text.as_bytes()).ok())
        else {
            continue;
        };
        let root = &value;
        let text = match root.text() {
            Some(patch) if name == "apply_patch" => patch.to_owned(),
            _ if root.object().is_some() => printable(root),
            _ => continue,
        };
        let mut record=chat::Item{record:api::ChatRecord{id:format!("request-{start}"),kind:api::ChatKind::TOOL,title:name,text,..Default::default()},..Default::default()};
        decorate(&mut record);
        requests.push((record, start..index + 1));
        if requests.len() >= 32 {
            break;
        }
    }
    requests
}

fn web(title: &str, root: Option<&Json>) -> Option<Tool> {
    let name = title.to_lowercase();
    if name != "web.run" && name != "web__run" && !name.ends_with(".web__run") {
        return None;
    }
    // NSNumber.stringValue for numbers and booleans.
    let value = |row: &Json, key: &str| match row.get(key) {
        Some(value) if value.text().is_some() => value.text().unwrap().to_owned(),
        Some(value) if value.boolean().is_some() => u8::from(value.boolean().unwrap()).to_string(),
        Some(value) => value
            .number()
            .map(|number| number.to_string())
            .or_else(|| real(value).map(|number| number.to_string()))
            .unwrap_or_default(),
        None => String::new(),
    };
    // URL(string:) with an http(s) scheme; anything else is a search result identifier.
    let page = |row: &Json| {
        let reference = value(row, "ref_id");
        let scheme = reference
            .split_once(':')
            .map(|(scheme, _)| scheme.to_lowercase());
        match scheme.as_deref() {
            Some("https" | "http") => reference,
            _ => "Search result".to_owned(),
        }
    };
    let kinds = [
        "search_query",
        "image_query",
        "open",
        "find",
        "click",
        "screenshot",
        "weather",
        "finance",
        "sports",
        "time",
    ];
    let mut actions: Vec<(&str, String, bool)> = Vec::new();
    for kind in kinds {
        // `as? [[String: Any]]`: every row must be an object.
        let rows = root.and_then(|root| root.get(kind)).and_then(array);
        let rows: Vec<&Json> = rows.map(Iterator::collect).unwrap_or_default();
        if rows.iter().any(|row| row.kind() != Kind::Object) {
            continue;
        }
        for row in rows {
            let has = |key| row.get(key).is_some();
            let (title, detail) = match kind {
                "search_query" => ("Search web", value(row, "q")),
                "image_query" => ("Search images", value(row, "q")),
                "open" => {
                    let line = if has("lineno") {
                        format!(" · line {}", value(row, "lineno"))
                    } else {
                        String::new()
                    };
                    ("Open page", page(row) + &line)
                }
                "find" => (
                    "Find on page",
                    format!("“{}” · {}", value(row, "pattern"), page(row)),
                ),
                "click" => {
                    let link = if has("id") {
                        format!(" · link {}", value(row, "id"))
                    } else {
                        String::new()
                    };
                    ("Follow link", page(row) + &link)
                }
                "screenshot" => {
                    let number = row.get("pageno").and_then(Json::number);
                    let suffix = number
                        .map(|number| format!(" · page {}", number + 1))
                        .unwrap_or_default();
                    ("View screenshot", page(row) + &suffix)
                }
                "weather" => ("Check weather", value(row, "location")),
                "finance" => ("Look up prices", value(row, "ticker")),
                "sports" => {
                    let parts = [
                        value(row, "league").to_uppercase(),
                        value(row, "team"),
                        value(row, "fn"),
                    ];
                    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
                    ("Look up sports", parts.join(" · "))
                }
                _ => ("Check time", format!("UTC{}", value(row, "utc_offset"))),
            };
            actions.push((
                title,
                detail,
                matches!(kind, "search_query" | "image_query"),
            ));
        }
    }
    let search = !actions.is_empty() && actions.iter().all(|action| action.2);
    let titles: std::collections::BTreeSet<_> = actions.iter().map(|action| action.0).collect();
    let same = titles.len() == 1;
    let descriptions: Vec<String> = actions
        .iter()
        .take(3)
        .map(|(title, detail, _)| {
            let detail = detail.split_whitespace().collect::<Vec<_>>().join(" ");
            match (same, detail.is_empty()) {
                (true, _) => detail,
                (false, true) => title.to_string(),
                (false, false) => format!("{title}: {detail}"),
            }
        })
        .collect();
    let more = if actions.len() > 3 {
        format!(" · +{} more", actions.len() - 3)
    } else {
        String::new()
    };
    Some(Tool {
        kind: "tool".into(),
        title: if same && actions[0].0 != "Search web" {
            actions[0].0
        } else {
            "Web"
        }
        .into(),
        symbol: if search { "magnifyingglass" } else { "globe" }.into(),
        summary: if actions.is_empty() {
            "Web request".into()
        } else {
            descriptions.join(" · ") + &more
        },
        ..Tool::default()
    })
}

/// ToolPresentation.swift:59-69,76-81: request_user_input shows its questions and, once its
/// output answers them, each question with its answer as the output.
fn questions(root: Option<&Json>, output: &mut Output) -> Option<Tool> {
    // `as? [[String: Any]]`: every element an object.
    let objects = |value: &Json| {
        value
            .array()
            .is_some_and(|mut values| values.all(|value| value.kind() == Kind::Object))
    };
    let questions: Vec<&Json> = root?
        .get("questions")
        .filter(|value| objects(*value))?
        .array()?
        .collect();
    let joined = output
        .blocks
        .iter()
        .map(text)
        .collect::<Vec<_>>()
        .join("\n\n");
    let document = decode(joined.as_bytes()).ok();
    let answers = document
        .as_ref()
        .and_then(|document| document.get("answers"))
        .filter(|answers| {
            answers
                .object()
                .is_some_and(|mut fields| fields.all(|(_, answer)| answer.kind() == Kind::Object))
        });
    let field =
        |question: &&Json, key| question.get(key).and_then(Json::text).map(str::to_owned);
    if let Some(answers) = answers {
        let rows = questions.iter().filter_map(|question| {
            let (id, title) = (field(question, "id")?, field(question, "question")?);
            let given = answers.get(&id).and_then(|answer| answer.get("answers"));
            let given: Vec<&str> = given
                .and_then(array)
                .and_then(|values| values.map(Json::text).collect::<Option<_>>())
                .unwrap_or_default();
            let secret = question.get("isSecret").and_then(boolean) == Some(true);
            let answer = match (given.is_empty(), secret) {
                (true, _) => "Skipped".to_owned(),
                (false, true) => "Private answer sent".to_owned(),
                (false, false) => given.join(", "),
            };
            Some(format!("{title}\n{answer}"))
        });
        let text = rows.collect::<Vec<_>>().join("\n\n");
        output.blocks = vec![Block::Code(api::ChatContentCode{
            language: "text".into(),
            text,
        })];
    }
    let texts = |key| {
        questions
            .iter()
            .filter_map(|question| field(question, key))
            .collect::<Vec<_>>()
    };
    Some(Tool {
        kind: "tool".into(),
        title: if answers.is_some() {
            "Questions answered"
        } else {
            "Questions"
        }
        .into(),
        symbol: "questionmark.bubble".into(),
        summary: texts("header").join(", "),
        input: if answers.is_some() {
            String::new()
        } else {
            texts("question").join("\n\n")
        },
        language: "text".into(),
        ..Tool::default()
    })
}


pub fn patch(id:&str,value:&Json,state:&str)->Option<chat::Item> {
    let mut rows=Vec::new();
    match value {
        Json::List(values)=>for value in values {
            let path=value.get("path")?.text()?;
            let kind=value.get("kind");
            rows.push((path,kind.and_then(|v|v.get("type")).and_then(Json::text),kind.and_then(|v|v.get("movePath")).and_then(Json::text),value.get("diff")?.text()?));
        },
        Json::Object(values)=>{
            for (path,value) in values {
                let kind=value.get("type")?.text()?;
                rows.push((path.as_str(),Some(kind),value.get("move_path").and_then(Json::text),value.get(if kind=="update"{"unified_diff"}else{"content"})?.text()?));
            }
            rows.sort_by_key(|row|row.0);
        },_=>return None,
    }
    let mut documents=Vec::new();
    for (path,kind,moved,diff) in rows {
        let change=match kind {Some("add")=>Some(api::ChatChange::ADD),Some("delete")=>Some(api::ChatChange::DELETE),Some("update")=>Some(api::ChatChange::UPDATE),_=>None};
        let diff=if matches!(change,Some(api::ChatChange::ADD|api::ChatChange::DELETE)) {
            let mut lines=if diff.is_empty(){Vec::new()}else{diff.split('\n').collect::<Vec<_>>()};
            if diff.ends_with('\n'){lines.pop();}
            let adding=change==Some(api::ChatChange::ADD);
            let range=if adding{format!("-0,0 +1,{}",lines.len())}else{format!("-1,{} +0,0",lines.len())};
            format!("@@ {range} @@\n{}",lines.iter().map(|line|format!("{}{line}",if adding{'+'}else{'-'})).collect::<Vec<_>>().join("\n"))
        }else{diff.into()};
        documents.push((api::ChatDocument{path:moved.unwrap_or(path).as_bytes().to_vec(),change,..Default::default()},diff));
    }
    let mut item=chat::Item{record:api::ChatRecord{id:format!("tool-{id}"),kind:api::ChatKind::TOOL,title:"apply_patch".into(),completed:matches!(state,"completed"|"failed"|"declined"),exit_code:matches!(state,"failed"|"declined").then_some(1),patch:Some(status(state,false)),..Default::default()},..Default::default()};
    (item.record.documents,item.diffs)=documents.into_iter().unzip();decorate(&mut item);Some(item)
}
pub fn item(value:&Json,started:bool)->Option<chat::Item> {
    let id=value.get("id")?.text()?;
    let mut item=chat::Item{record:api::ChatRecord{id:format!("tool-{id}"),kind:api::ChatKind::TOOL,..Default::default()},..Default::default()};
    match value.get("type")?.text()? {
        "fileChange"|"FileChange"=>{
            let state=status(value.get("status").and_then(Json::text).unwrap_or(""),started);
            let name=["generating","applying","completed","failed","declined","interrupted"][state.0 as usize];
            let mut item=patch(id,value.get("changes")?,name)?;
            item.output=["stdout","stderr"].into_iter().filter_map(|key|value.get(key).and_then(Json::text)).collect::<Vec<_>>().join("\n");return Some(item)
        },
        "commandExecution"|"CommandExecution"=>{
            let raw=value.get("command")?;command(raw)?;
            let mut fields=vec![("command".into(),raw.clone())];
            if let Some(cwd)=value.get("cwd").and_then(Json::text){fields.push(("cwd".into(),Json::Text(cwd.into())));}
            item.record.text=Json::Object(fields).write_pretty(true);item.record.title="Shell".into();
            item.output=value.get("aggregatedOutput").or_else(||value.get("aggregated_output")).or_else(||value.get("formattedOutput")).or_else(||value.get("formatted_output")).and_then(Json::text).map(str::to_owned)
                .unwrap_or_else(||["stdout","stderr"].into_iter().filter_map(|key|value.get(key).and_then(Json::text)).collect::<Vec<_>>().join("\n"));
            item.record.completed=!started&&value.get("status").and_then(Json::text)!=Some("inProgress");
            if item.record.completed&&value.get("source").and_then(Json::text).is_some_and(|source|source.to_lowercase().replace('_',"")=="usershell") {item.record.kind=api::ChatKind::OUTPUT;item.record.text=item.output.clone();}
            item.record.exit_code=value.get("exitCode").or_else(||value.get("exit_code")).and_then(Json::number).and_then(|code|code.try_into().ok());
        },_=>return None,
    }
    decorate(&mut item);Some(item)
}

pub fn decorate(item:&mut chat::Item) {
    let record=&mut item.record;
    if record.kind!=api::ChatKind::TOOL{return}
    let document=decode(record.text.as_bytes()).ok();let root=document.as_ref();
    let field=|key|root.and_then(|value|value.get(key)).and_then(Json::text);
    let name=record.title.rsplit('.').next().unwrap_or("").to_lowercase();
    let directory=field("workdir").or_else(||field("cwd")).map(Path::new);
    let command=root.and_then(|root|root.get("cmd").or_else(||root.get("command")).or_else(||root.list().map(|_|root))).and_then(command)
        .or_else(||(document.is_none()&&matches!(name.as_str(),"shell"|"exec_command"|"shell_command"|"bash")).then(||record.text.clone()));
    let orchestration=matches!(name.as_str(),"exec"|"js"|"javascript");
    let mutation=matches!(name.as_str(),"edit"|"multiedit"|"write");
    let mut documents:Vec<_>=record.documents.iter().cloned().zip(item.diffs.iter().cloned()).collect();
    let mut shared=None;
    if documents.is_empty()&&mutation&&let Some(root)=root {
        let title=match name.as_str(){"edit"=>"Edit","multiedit"=>"MultiEdit",_=>"Write"};
        let (tool,shown)=tool::project(title,root,field("workdir").or_else(||field("cwd")));
        documents=shown;shared=Some(tool);
    }
    if documents.is_empty()&&!orchestration&&!mutation {
        documents=tool::patch(["patch","input","cmd","command"].into_iter().find_map(field).unwrap_or(&record.text),directory);
        if documents.is_empty()&&(item.output.contains("+++ ")||item.output.contains("*** Update File: ")) {documents=tool::patch(&item.output,directory);}
        if documents.is_empty()&&let Some(path)=["file_path","path","file_name"].into_iter().find_map(field) {
            documents.push((api::ChatDocument{path:path.as_bytes().to_vec(),workdir:directory.map(|p|p.as_os_str().as_encoded_bytes().to_vec()),..Default::default()},String::new()));
        }
    }
    let patch=matches!(name.as_str(),"apply_patch"|"patch")||mutation&&!documents.is_empty();
    let mut output=Output::decode(&item.output,0,false);
    item.children.clear();
    let mut shown=if let Some(tool)=(name=="request_user_input").then(||questions(root,&mut output)).flatten(){tool}
    else if orchestration {
        item.children=extract(field("code").unwrap_or(&record.text)).into_iter().map(|(item,_)|item).collect();
        let children=item.children.iter().map(|item|item.record.clone()).collect::<Vec<_>>();
        let summary=match &children[..]{[child]=>child.tool.as_ref().map(|tool|tool.summary.clone()).unwrap_or_default(),[] if item.output.is_empty()=>"Agent activity".into(),[]=>"Tool output".into(),_=>format!("{} operations",children.len())};
        Tool{kind:"tool".into(),title:"Tools".into(),symbol:"wrench.and.screwdriver".into(),summary,language:"text".into(),orchestration:true,children,..Default::default()}
    }else if let Some(mut tool)=web(&record.title,root){tool.input=document.as_ref().map(|value|value.write_pretty(true)).unwrap_or_else(||record.text.clone());tool.language=if document.is_some(){"json"}else{"text"}.into();tool}
    else if name=="write_stdin"&&root.and_then(|root|root.get("session_id")).and_then(Json::number).is_some()&&root.and_then(|root|root.get("chars")).is_none_or(|chars|chars.text()==Some("")) {
        Tool{kind:"tool".into(),title:"Wait for command".into(),symbol:"hourglass".into(),input:record.text.clone(),language:if document.is_some(){"json"}else{"shell"}.into(),..Default::default()}
    }else if let Some(tool)=shared{tool}
    else if patch||!documents.is_empty() {
        let diff=documents.iter().any(|(_,diff)|!diff.is_empty());
        Tool{kind:if patch{"patch"}else if diff{"diff"}else{"read"}.into(),title:if patch{"Patch"}else if diff{"Review changes"}else{"Read"}.into(),symbol:if patch{"pencil.line"}else if diff{"doc.text.magnifyingglass"}else{"doc.text"}.into(),summary:documents.iter().map(|(document,_)|String::from_utf8_lossy(&document.path)).collect::<Vec<_>>().join(", "),input:command.clone().unwrap_or_default(),language:"shell".into(),patch,..Default::default()}
    }else if let Some(command)=command{tool::shell(&command,directory.unwrap_or(Path::new("")))}
    else{Tool{kind:"tool".into(),title:if name=="write_stdin"{"Terminal input"}else if record.title.is_empty(){"Tool"}else{&record.title}.into(),symbol:"wrench.and.screwdriver".into(),input:document.as_ref().map(|v|v.write_pretty(true)).unwrap_or_else(||record.text.clone()),language:if document.is_some(){"json"}else{"text"}.into(),summary:field("description").or_else(||field("query")).unwrap_or("").into(),..Default::default()}};
    record.content=output.blocks;record.exit_code=output.code.and_then(|code|code.try_into().ok()).or(record.exit_code);
    record.completed=!output.running&&(record.completed||record.exit_code.is_some());
    shown.directory=directory.map(|path|path.as_os_str().as_encoded_bytes().to_vec());shown.failed=output.failed||record.exit_code.is_some_and(|code|code!=0);
    shown.additions=documents.iter().map(|(_,diff)|diff.split('\n').filter(|line|line.starts_with('+')).count() as u64).sum();
    shown.deletions=documents.iter().map(|(_,diff)|diff.split('\n').filter(|line|line.starts_with('-')).count() as u64).sum();
    record.tool=Some(shown);(record.documents,item.diffs)=documents.into_iter().unzip();
}

mod orchestration {
use super::*;
use std::collections::{BTreeMap,BTreeSet};
type Record=chat::Item;
/// ToolOrchestration.swift:122-131: the last namespace component, lowercased.
fn normalized(title: &str) -> String {
    title.rsplit('.').next().unwrap_or(title).to_lowercase()
}

fn wrapper(record: &Record) -> bool {
    record.record.kind == api::ChatKind::TOOL
        && matches!(
            normalized(&record.record.title).as_str(),
            "exec" | "js" | "javascript"
        )
}

/// Old `(?s)/\*.*?\*/|//[^\r\n]*` removal (deliberately unaware of strings).
fn uncommented(source: &str) -> String {
    let mut out = String::new();
    let mut rest = source;
    for _ in 0..=source.len() {
        let Some(at) = rest.find('/') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if let Some(end) = tail.strip_prefix("/*").and_then(|body| body.find("*/")) {
            rest = &tail[end + 4..];
        } else if tail.starts_with("//") {
            rest = &tail[tail.find(['\r', '\n']).unwrap_or(tail.len())..];
        } else {
            out.push('/');
            rest = &tail[1..];
        }
    }
    out
}

/// `\A(?:\s*(?:text\s*\(\s*)?await\s+REQUEST\s*\)?\s*;?\s*)+\z`
fn awaited(source: &str) -> bool {
    let mut rest = source;
    for units in 0..=source.len() {
        rest = rest.trim_start();
        if rest.is_empty() {
            return units > 0;
        }
        let call = rest.strip_prefix("text").map(str::trim_start);
        let call = call.and_then(|call| call.strip_prefix('('));
        let unit = call.map_or(rest, str::trim_start);
        let Some(unit) = unit.strip_prefix("await") else {
            return false;
        };
        if !unit.starts_with(char::is_whitespace) {
            return false;
        }
        let Some(unit) = unit.trim_start().strip_prefix("REQUEST") else {
            return false;
        };
        let unit = unit.trim_start();
        let unit = unit.strip_prefix(')').unwrap_or(unit).trim_start();
        rest = unit.strip_prefix(';').unwrap_or(unit);
    }
    false
}

/// `[A-Za-z_$][A-Za-z0-9_$]*` prefix lengths, longest first (regex backtracking order).
fn names(code: &str) -> Vec<usize> {
    let starts = code.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$');
    let length = code
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(code.len());
    if starts {
        (1..=length).rev().collect()
    } else {
        Vec::new()
    }
}

/// `awaitPromise\.(?:allSettled|all)\(\[(?:REQUEST,?)+\]\)`, returning the rest.
fn batch(code: &str) -> Option<&str> {
    let code = code.strip_prefix("awaitPromise.")?;
    let code = code
        .strip_prefix("allSettled")
        .or_else(|| code.strip_prefix("all"))?;
    let mut rest = code.strip_prefix("([")?;
    for count in 0..=code.len() {
        match rest.strip_prefix("REQUEST") {
            Some(next) => rest = next.strip_prefix(',').unwrap_or(next),
            None if count > 0 => break,
            None => return None,
        }
    }
    rest.strip_prefix("])")
}

/// `\{?text\(<value>\);?\}?\z`
fn prints(code: &str, value: &str) -> bool {
    let code = code.strip_prefix('{').unwrap_or(code);
    let Some(code) = code
        .strip_prefix("text(")
        .and_then(|code| code.strip_prefix(value))
        .and_then(|code| code.strip_prefix(')'))
    else {
        return false;
    };
    let code = code.strip_prefix(';').unwrap_or(code);
    matches!(code, "" | "}")
}

/// `for\((?:const|let)(NAME)of<source>\)` then `prints(NAME)`, trying names like the regex does.
fn iterates(code: &str, source: impl Fn(&str) -> Option<&str>) -> bool {
    let Some(code) = code.strip_prefix("for(") else {
        return false;
    };
    let Some(code) = code
        .strip_prefix("const")
        .or_else(|| code.strip_prefix("let"))
    else {
        return false;
    };
    names(code).into_iter().any(|length| {
        let (name, rest) = code.split_at(length);
        rest.strip_prefix("of")
            .and_then(&source)
            .and_then(|rest| rest.strip_prefix(')'))
            .is_some_and(|rest| prints(rest, name))
    })
}

/// ToolOrchestration.swift:23-40 on whitespace-free code: awaited batches printed whole, by a
/// loop, by forEach or by index, optionally followed by printed awaited requests.
fn printed(code: &str) -> bool {
    let unit = "text(awaitREQUEST)";
    let mut end = code.len();
    for _ in 0..=code.len() {
        let head = &code[..end];
        match head
            .strip_suffix(';')
            .and_then(|head| head.strip_suffix(unit))
        {
            Some(rest) => end = rest.len(),
            None => match head.strip_suffix(unit) {
                Some(rest) => end = rest.len(),
                None => break,
            },
        }
    }
    if end != code.len() && end != 0 && printed(&code[..end]) {
        return true;
    }
    if code
        .strip_prefix("text(")
        .and_then(batch)
        .is_some_and(|rest| matches!(rest, ")" | ");"))
    {
        return true;
    }
    if iterates(code, batch) {
        return true;
    }
    let Some(code) = code
        .strip_prefix("const")
        .or_else(|| code.strip_prefix("let"))
    else {
        return false;
    };
    let Some(&length) = names(code).first() else {
        return false;
    };
    let (name, rest) = code.split_at(length);
    let Some(tail) = rest.strip_prefix('=').and_then(batch) else {
        return false;
    };
    let tail = tail.strip_prefix(';').unwrap_or(tail);
    let each = tail
        .strip_prefix(name)
        .and_then(|tail| tail.strip_prefix(".forEach(text)"))
        .is_some_and(|tail| matches!(tail, "" | ";"));
    let indexed = (|| {
        let tail = tail.strip_prefix("for(let")?;
        let length = *names(tail).first()?;
        let (index, tail) = tail.split_at(length);
        let tail = tail.strip_prefix(&format!("=0;{index}<{name}.length;{index}++)"))?;
        Some(prints(tail, &format!("{{{index},...{name}[{index}]}}")))
    })();
    each || iterates(tail, |rest| rest.strip_prefix(name)) || indexed == Some(true)
}

/// ToolOrchestration.swift:12-21: the literal requests when the code is only those requests.
fn sequential(source: &str) -> Option<Vec<Record>> {
    let parsed = extract(source);
    if parsed.is_empty() {
        return None;
    }
    let mut chars: Vec<char> = source.chars().collect();
    for (_, range) in parsed.iter().rev() {
        chars.splice(range.clone(), "REQUEST".chars());
    }
    let remainder = uncommented(&chars.into_iter().collect::<String>());
    let code: String = remainder.chars().filter(|c| !c.is_whitespace()).collect();
    (awaited(&remainder) || printed(&code))
        .then(|| parsed.into_iter().map(|(record, _)| record).collect())
}

fn json(text: &str) -> Option<Json> {
    decode(text.as_bytes()).ok()
}

/// `\AScript completed\nWall time [0-9]+(?:\.[0-9]+)? seconds\nOutput:\n\z`
fn completed(text: &str) -> bool {
    let Some(time) = text
        .strip_prefix("Script completed\nWall time ")
        .and_then(|rest| rest.strip_suffix(" seconds\nOutput:\n"))
    else {
        return false;
    };
    let (whole, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    digits(whole) && digits(fraction)
}

/// ToolOrchestration.swift:219-247: one result per request from the wrapper output.
fn results(raw: &str, count: usize) -> Option<Vec<String>> {
    if raw.is_empty() {
        return Some(Vec::new());
    }
    let document = json(raw);
    let content = document.as_ref().and_then(|root| {
        let items: Vec<&Json> = root.array()?.collect();
        items
            .iter()
            .all(|item| item.kind() == Kind::Object)
            .then_some(items)
    });
    let Some(content) = content else {
        return (count == 1).then(|| vec![raw.to_owned()]);
    };
    let mut results = Vec::new();
    for item in content {
        let kind = item.get("type").and_then(Json::text).unwrap_or("");
        let text = item.get("text").and_then(Json::text);
        let text = text.filter(|_| matches!(kind, "input_text" | "output_text" | "text"))?;
        if !completed(text) {
            results.push(text.to_owned());
        }
    }
    if results.len() == 1 && count > 1 {
        let batch = json(&results[0]);
        let values: Option<Vec<String>> = batch
            .as_ref()
            .and_then(|batch| batch.array())
            .map(|values| values.map(printable).collect());
        if let Some(values) = values.filter(|values| values.len() == count) {
            results = values;
        }
    }
    if results.len() != count {
        return None;
    }
    let settle = |value: String| {
        let Some(document) = json(&value).filter(|document| document.object().is_some())
        else {
            return value;
        };
        let root = document;
        match (
            root.get("status").and_then(Json::text),
            root.get("value"),
            root.get("reason"),
        ) {
            (Some("fulfilled"), Some(result), _) => printable(result),
            (Some("rejected"), _, Some(reason)) => {
                let output = "Request failed: ".to_owned() + &printable(reason);
                Json::Object(vec![("output".into(),Json::Text(output)),("exit_code".into(),Json::Number(1))]).write_pretty(true)
            }
            _ => value,
        }
    };
    Some(results.into_iter().map(settle).collect())
}

/// `object[first] ?? object[second]` of a JSON object.
fn field<'a>(object: Option<&'a Json>, first: &str, second: &str) -> Option<&'a Json> {
    object.and_then(|object| object.get(first).or_else(|| object.get(second)))
}

/// ChatPatch.isPatchOperation (ChatPatch.swift:52-55).
fn patch(record: &Record) -> bool {
    record.record.kind == api::ChatKind::TOOL
        && (record.record.patch.is_some()
            || matches!(record.record.title.as_str(), "Edit" | "MultiEdit" | "Write")
            || matches!(normalized(&record.record.title).as_str(), "apply_patch" | "patch"))
}

/// ChatPatch.sameEdits (ChatPatch.swift:84-95): the requested patch and the applied change touch
/// the same paths with the same added and removed lines.
fn same(request:&Record,applied:&Record)->bool {
    let mut requested=tool::patch(&request.record.text,None);
    let mut actual=if applied.record.documents.is_empty(){tool::patch(&applied.record.text,None)}else{applied.record.documents.iter().cloned().zip(applied.diffs.iter().cloned()).collect()};
    if requested.is_empty()||requested.len()!=actual.len(){return false}
    requested.sort_by(|a,b|a.0.path.cmp(&b.0.path));actual.sort_by(|a,b|a.0.path.cmp(&b.0.path));
    let edits=|diff:&str|diff.split('\n').filter(|line|line.starts_with(['+','-'])).map(str::to_owned).collect::<Vec<_>>();
    requested.iter().zip(&actual).all(|(a,b)|a.0.path==b.0.path&&!edits(&a.1).is_empty()&&edits(&a.1)==edits(&b.1))
}

/// ToolOrchestration.swift:202-217.
fn matches(request: &Record, execution: &Record) -> bool {
    if patch(request) {
        return patch(execution) && same(request, execution);
    }
    if !matches!(request.record.title.as_str(), "exec_command" | "shell_command")
        || !matches!(
            normalized(&execution.record.title).as_str(),
            "shell" | "bash" | "exec_command" | "shell_command"
        )
    {
        return false;
    }
    let input = json(&request.record.text);
    let input = input
        .as_ref()
        
        .filter(|value| value.object().is_some());
    let value = json(&execution.record.text);
    let value = value.as_ref();
    let object = value.filter(|value| value.object().is_some());
    let actual = field(object, "cmd", "command")
        .or(value)
        .and_then(command)
        .unwrap_or_else(|| execution.record.text.clone());
    if field(input, "cmd", "command").and_then(command) != Some(actual) {
        return false;
    }
    let directory = |object: Option<&Json>| {
        field(object, "workdir", "cwd").and_then(|value| value.text().map(str::to_owned))
    };
    match (directory(input), directory(object)) {
        (Some(wanted), Some(actual)) => wanted == actual,
        _ => true,
    }
}

/// ToolOrchestration.swift:135-199 over one turn's records; `process` holds execution process ids.
fn turn(items: Vec<Record>, process: &BTreeMap<String, String>) -> Vec<Record> {
    let mut result = Vec::new();
    let mut consumed = BTreeSet::new();
    for index in 0..items.len() {
        if consumed.contains(&index) {
            continue;
        }
        let item = &items[index];
        let source = json(&item.record.text);
        let code = source
            .as_ref()
            .and_then(|source| {
                source
                    
                    .get("code")
                    .and_then(Json::text)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| item.record.text.clone());
        let Some(requests) = wrapper(item).then(|| sequential(&code)).flatten() else {
            result.push(item.clone());
            continue;
        };
        let end = (index + 1..items.len())
            .find(|at| items[*at].record.kind != api::ChatKind::TOOL || wrapper(&items[*at]))
            .unwrap_or(items.len());
        let outputs = results(&item.output, requests.len());
        let envelope = |ordinal: usize| {
            outputs
                .as_ref()
                .and_then(|outputs| outputs.get(ordinal))
                .and_then(|output| json(output))
                .filter(|document| document.object().is_some())
        };
        let mut matched = BTreeSet::new();
        let executions: Vec<Option<usize>> = requests
            .iter()
            .enumerate()
            .map(|(ordinal, request)| {
                let envelope = envelope(ordinal);
                let session = envelope
                    .as_ref()
                    .and_then(|envelope| envelope.get("session_id").map(printable));
                // Long-running commands can finish after later wrappers; their handle links them.
                let limit = if session.is_none() { end } else { items.len() };
                let found = (index + 1..limit).find(|at| {
                    !consumed.contains(at)
                        && !matched.contains(at)
                        && matches(request, &items[*at])
                        && (session.is_none() || process.get(&items[*at].record.id) == session.as_ref())
                });
                if let Some(found) = found {
                    matched.insert(found);
                }
                found
            })
            .collect();
        if outputs.is_none() && executions.iter().any(Option::is_none) {
            result.push(item.clone());
            continue;
        }
        for (ordinal, request) in requests.iter().enumerate() {
            let envelope = envelope(ordinal);
            // Empty polling repeats chunks of the command's final output; the polling records stay.
            if request.record.title == "write_stdin" {
                let input = json(&request.record.text);
                let input = input.as_ref();
                let chars = input
                    .and_then(|input| input.get("chars"))
                    .and_then(Json::text);
                let session = input
                    .and_then(|input| input.get("session_id"))
                    .map(printable);
                let root = envelope.as_ref();
                let exit = root
                    .and_then(|root| root.get("exit_code"))
                    .and_then(Json::number);
                let finished = root.is_some_and(|root| {
                    root.get("output").and_then(Json::text).is_some()
                        && (root.get("session_id").is_some() || exit.is_some())
                });
                if chars.unwrap_or("").is_empty()
                    && let Some(session) = session
                    && finished
                    && items.iter().any(|item| {
                        process.get(&item.record.id) == Some(&session)
                            && item.record.completed
                            && exit.map(|code| code as i32).or(item.record.exit_code) == item.record.exit_code
                    })
                {
                    continue;
                }
            }
            let mut record = match executions[ordinal] {
                Some(found) => {
                    consumed.insert(found);
                    items[found].clone()
                }
                None => {
                    let mut record = request.clone();
                    record.record.turn = item.record.turn.clone();
                    if let Some(output) = outputs.as_ref().and_then(|outputs| outputs.get(ordinal))
                    {
                        record.output = output.clone();
                    }
                    decorate(&mut record);
                    record
                }
            };
            record.record.id = match ordinal {
                0 => item.record.id.clone(),
                _ => format!("{}:{}", item.record.id, request.record.id),
            };
            result.push(record);
        }
    }
    result
}

/// Coalesces each turn of a page (consecutive records of one turn).
pub fn coalesce(records: Vec<Record>, process: &BTreeMap<String, String>) -> Vec<Record> {
    let mut result = Vec::new();
    let mut current: Vec<Record> = Vec::new();
    for record in records {
        if current.last().is_some_and(|last| last.record.turn != record.record.turn) {
            result.extend(turn(std::mem::take(&mut current), process));
        }
        current.push(record);
    }
    result.extend(turn(current, process));
    result
}

}

pub fn coalesce(items:Vec<(u64,chat::Item)>,process:&std::collections::BTreeMap<String,String>)->Vec<(u64,chat::Item)> {
    let offsets=items.iter().map(|(offset,item)|(item.record.id.clone(),*offset)).collect::<Vec<_>>();
    orchestration::coalesce(items.into_iter().map(|(_,item)|item).collect(),process).into_iter().map(|item|{
        let offset=offsets.iter().find(|(id,_)|*id==item.record.id).or_else(||offsets.iter().find(|(id,_)|item.record.id.strip_prefix(id).is_some_and(|rest|rest.starts_with(':')))).expect("coalesced records retain their source owner").1;
        (offset,item)
    }).collect()
}
