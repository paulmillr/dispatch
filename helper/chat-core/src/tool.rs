//! Native tool presentation policies from OUR57d58c2; pure, shared by harness projections.
use messages::api::{ChatTool as Tool,ChatRead as ToolRead,ChatSelection as ReadSelection,ChatSearch as ToolSearch,ChatShell as ToolShell,ChatSelectionLines,ChatSelectionFirst,ChatSelectionLast};
use std::{collections::VecDeque,path::Path,os::unix::ffi::OsStrExt};
use json::Json;
use messages::api;
type Document=(api::ChatDocument,String);
mod command;

pub fn text<'a>(value:&'a Json,key:&str)->Option<&'a str> {value.get(key)?.text()}

/// Parse native apply-patch and unified-diff text without reading the affected files.
pub fn patch(input:&str,workdir:Option<&Path>)->Vec<Document> {
    let mut documents:Vec<Document>=Vec::new();
    let (mut old,mut ended,mut custom)=(None,false,false);
    let (mut before,mut after)=(0i64,0i64);
    for line in input.split('\n') {
        if line=="*** End Patch" {ended=true;continue}
        if ended {continue}
        if let Some((_,diff))=documents.last_mut()
            &&((custom&&!line.starts_with("*** "))||before>0||after>0) {
            diff.push_str(line);diff.push('\n');
            if line.starts_with('-') {before=(before-1).max(0)}
            else if line.starts_with('+') {after=(after-1).max(0)}
            else if line.starts_with(' ') {before=(before-1).max(0);after=(after-1).max(0)}
            continue
        }
        if line.starts_with("@@ ")&&!documents.is_empty() {
            let fields:Vec<_>=line.split(' ').filter(|field|!field.is_empty()).collect();
            if fields.len()>=4&&fields[1].starts_with('-')&&fields[2].starts_with('+') {
                let count=|field:&str|field[1..].split_once(',').map_or(1,|(_,count)|count.parse::<i64>().unwrap_or(0));
                before=count(fields[1]);after=count(fields[2]);
            }
        }
        if let Some(name)=line.strip_prefix("--- ") {
            let name=name.split('\t').next().unwrap();old=Some(name.strip_prefix("a/").unwrap_or(name));
        }else if let Some((name,change))=[("*** Update File: ",api::ChatChange::UPDATE),("*** Add File: ",api::ChatChange::ADD),("*** Delete File: ",api::ChatChange::DELETE)]
            .iter().find_map(|(prefix,change)|line.strip_prefix(prefix).map(|name|(name,*change))) {
            custom=true;
            documents.push((api::ChatDocument{path:name.as_bytes().to_vec(),change:Some(change),..Default::default()},String::new()));
        }else if let Some(name)=line.strip_prefix("*** Move to: ") {
            if let Some((document,_))=documents.last_mut() {document.path=name.as_bytes().to_vec();}
        }else if let Some(name)=line.strip_prefix("+++ ") {
            let name=name.split('\t').next().unwrap();
            let path=if name=="/dev/null" {old.filter(|path|*path!="/dev/null")} else {Some(name.strip_prefix("b/").unwrap_or(name))};
            if let Some(path)=path {
                let change=match(old,name) {(_,"/dev/null")=>Some(api::ChatChange::DELETE),(Some("/dev/null"),_)=>Some(api::ChatChange::ADD),(Some(_),_)=>Some(api::ChatChange::UPDATE),(None,_)=>None};
                documents.push((api::ChatDocument{path:path.as_bytes().to_vec(),change,..Default::default()},String::new()));
            }
        }else if let Some((_,diff))=documents.last_mut()
            &&!line.starts_with("*** ")&&!line.starts_with("--- ")&&!line.starts_with("diff --git") {
            diff.push_str(line);diff.push('\n');
        }
    }
    let mut merged:Vec<Document>=Vec::new();
    for (mut document,diff) in documents {
        document.workdir=workdir.map(|path|path.as_os_str().as_bytes().to_vec());
        if let Some((previous,text))=merged.iter_mut().find(|(previous,_)|previous.path==document.path) {
            text.push_str(&diff);
            if previous.change!=document.change {previous.change=None;}
        }else{merged.push((document,diff));}
    }
    merged
}

/// Recognize the same literal shell subset as Dispatch. Unsupported scripts keep
/// their original command and first-line summary, including quotes and operators.
pub fn shell(input: &str, directory: &Path) -> Tool {
    described(input, directory, None)
}

/// `shell` for a harness that says what its command is for (Claude Code's `description`, agy's `toolSummary`): that
/// is the row's summary, unless the command is one whose own label says it exactly (a read, a search, a test run).
/// The words are the agent's: a permission card shows the command itself.
pub fn described(input: &str, directory: &Path, description: Option<&str>) -> Tool {
    let label = (|| {
        let directory = directory.to_str()?.strip_prefix('/')?;
        let text = input.trim_start_matches([' ', '\t']);
        if !text.starts_with("cd ") && !text.starts_with("cd\t") {
            return None;
        }
        let (mut quote, mut escaped) = (None, false);
        for (index, c) in text.char_indices() {
            if escaped {
                escaped = false;
            } else if let Some(current) = quote {
                if c == current {
                    quote = None;
                } else if current == '"' && c == '\\' {
                    escaped = true;
                }
            } else if newline(c) {
                return None;
            } else if c == '\\' {
                escaped = true;
            } else if matches!(c, '\'' | '"') {
                quote = Some(c);
            } else if c == ';' || c == '&' {
                let length = if c == ';' {
                    1
                } else if text[index..].starts_with("&&") {
                    2
                } else {
                    return None;
                };
                let words = words(&text[..index])?;
                let path = words.get(1)?.strip_prefix('/')?;
                if words.len() != 2
                    || path.strip_suffix('/').unwrap_or(path)
                        != directory.strip_suffix('/').unwrap_or(directory)
                {
                    return None;
                }
                let rest = text[index + length..].trim_start_matches([' ', '\t']);
                return (!rest.is_empty() && !rest.starts_with([';', '&', '|'])).then_some(rest);
            }
        }
        None
    })()
    .unwrap_or(input);
    let mut tool = if let Some(read) = read(label) {
        Tool {
            kind: "read".into(),
            title: "Read".into(),
            symbol: "doc.text".into(),
            summary: summary(&read, directory),
            read: Some(read),
            ..Tool::default()
        }
    } else if let Some(tool) = command::parse(label, directory) {
        tool
    } else {
        let head = label.split('\n').next().unwrap_or("");
        let executable = label
            .split_whitespace()
            .next()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap();
        let (kind, title, symbol) = match executable {
            // `cat > file <<'EOF'` writes.
            "cat" | "head" | "tail" | "sed" if !head.contains("<<") => {
                ("read", "Read", "doc.text")
            }
            "rg" | "grep" | "find" => ("search", "Search", "magnifyingglass"),
            _ => ("shell", "Shell", "terminal"),
        };
        Tool {
            kind: kind.into(),
            title: title.into(),
            symbol: symbol.into(),
            summary: script(label).unwrap_or_else(|| head.into()),
            ..Tool::default()
        }
    };
    let exact = tool.read.is_some()
        || tool.search.is_some()
        || !matches!(tool.kind.as_str(), "shell" | "read" | "search" | "commands");
    if !exact
        && let Some(description) = description
            .and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty()))
    {
        tool.summary = description.into();
    }
    tool.input = input.into();
    tool.language = "shell".into();
    tool.directory = Some(directory.as_os_str().as_bytes().to_vec());
    let swift_tests = tool.shell.as_ref().is_some_and(|shell| shell.swift_tests);
    tool.shell = Some(ToolShell {
        command: input.into(),
        kind: tool.kind.clone(),
        swift_tests,
    });
    tool
}

/// What a script handed to an interpreter (`python3 - <<'EOF'`) is called, its first line saying nothing: the comment
/// it opens with, else "Python script · 24 lines". None for any other command.
fn script(command: &str) -> Option<String> {
    let mut lines = command.lines();
    let (run, rest) = lines.next()?.split_once("<<")?;
    let language = run.split_whitespace().find_map(|word| {
        let name = word.rsplit('/').next().unwrap_or(word);
        match name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') {
            "python" => Some("Python"),
            "node" => Some("Node"),
            "ruby" => Some("Ruby"),
            "perl" => Some("Perl"),
            "bash" | "sh" | "zsh" => Some("Shell"),
            _ => None,
        }
    })?;
    let end = rest
        .trim_start_matches(['-', ' '])
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '>' | ')'))
        .next()?
        .trim_matches(['\'', '"', '\\']);
    if end.is_empty() || end.starts_with('<') {
        return None;
    }
    let body: Vec<_> = lines.take_while(|line| line.trim() != end).collect();
    // A shift in a one-line program.
    if !command.trim_end().contains('\n') {
        return None;
    }
    let comment = body
        .iter()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())
        .and_then(|line| line.strip_prefix("# ").or_else(|| line.strip_prefix("// ")))
        .map(str::trim)
        .filter(|text| !text.is_empty());
    Some(match (comment, body.len()) {
        (Some(comment), _) => comment.into(),
        (None, 1) => format!("{language} script · 1 line"),
        (None, count) => format!("{language} script · {count} lines"),
    })
}

fn newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

pub fn words(input: &str) -> Option<VecDeque<String>> {
    if input.len() > 8192 || input.chars().any(|c| newline(c) || c == '\0') {
        return None;
    }
    let mut words = VecDeque::new();
    let mut word = String::new();
    let (mut quote, mut escaped, mut started) = (None, false, false);
    for c in input.chars() {
        if escaped {
            word.push(c);
            escaped = false;
        } else if let Some(current) = quote {
            if c == current {
                quote = None;
            } else {
                if current == '"' && "$`\\".contains(c) {
                    return None;
                }
                word.push(c);
            }
        } else if c == '\\' {
            escaped = true;
            started = true;
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
            started = true;
        } else if matches!(c, ' ' | '\t') {
            if started {
                words.push_back(std::mem::take(&mut word));
                started = false;
            }
        } else {
            if "$`|&;<>()[]{}*?~#!".contains(c) {
                return None;
            }
            word.push(c);
            started = true;
        }
    }
    if quote.is_some() || escaped {
        return None;
    }
    if started {
        words.push_back(word);
    }
    Some(words)
}

fn read(input: &str) -> Option<ToolRead> {
    let mut words = words(input)?;
    let executable = words.pop_front()?;
    let number = |s: &str| {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && *n <= i64::MAX as u64 - 32768)
    };
    let selection = match executable.rsplit('/').next()? {
        "cat" => ReadSelection::All,
        "sed" => {
            if words.pop_front()?.as_str() != "-n" {
                return None;
            }
            if words.front().is_some_and(|s| s == "-e") {
                words.pop_front();
            }
            let expression = words.pop_front()?;
            let range: Vec<_> = expression.strip_suffix('p')?.split(',').collect();
            if !(1..=2).contains(&range.len()) {
                return None;
            }
            let start = number(range[0])?;
            let end = number(range[range.len() - 1])?;
            if end < start {
                return None;
            }
            ReadSelection::Lines(ChatSelectionLines { start, end })
        }
        kind @ ("head" | "tail") => {
            let mut count = 10;
            if words
                .front()
                .is_some_and(|s| s != "--" && s.starts_with('-'))
            {
                let option = words.pop_front()?;
                let value = if option == "-n" || option == "--lines" {
                    words.pop_front()?
                } else {
                    option
                        .strip_prefix("--lines=")
                        .or_else(|| option.strip_prefix("-n"))
                        .unwrap_or(&option[1..])
                        .into()
                };
                count = number(&value)?;
            }
            if kind == "head" {
                ReadSelection::First(ChatSelectionFirst { count })
            } else {
                ReadSelection::Last(ChatSelectionLast { count })
            }
        }
        _ => return None,
    };
    let terminated = words.front().is_some_and(|s| s == "--");
    if terminated {
        words.pop_front();
    }
    let path = words.pop_front()?;
    if !words.is_empty() || path.is_empty() || path == "-" || (!terminated && path.starts_with('-'))
    {
        return None;
    }
    Some(ToolRead {
        path:path.into_bytes(),
        selection,
        source: false,
    })
}

/// An absolute path relative to an absolute directory, else the path as given;
/// Upstream ToolDocument.swift displayPath.
pub fn display_path(path: &str, directory: &Path) -> String {
    let base = directory.to_string_lossy();
    if path.starts_with('/') && base.starts_with('/') {
        let parts = |path: &str| {
            let mut result = Vec::new();
            for part in path.split('/') {
                match part {
                    "" | "." => {}
                    ".." => {
                        result.pop();
                    }
                    _ => result.push(part.to_owned()),
                }
            }
            result
        };
        let (target, base) = (parts(path), parts(&base));
        let shared = target.iter().zip(&base).take_while(|(a, b)| a == b).count();
        let mut components = vec!["..".into(); base.len() - shared];
        components.extend_from_slice(&target[shared..]);
        return if components.is_empty() {
            ".".into()
        } else {
            components.join("/")
        };
    }
    path.into()
}

fn label(path: &str, directory: &Path) -> String {
    let relative = display_path(path, directory);
    if relative.starts_with('/') || relative.starts_with('~') {
        return relative;
    }
    let mut components = Vec::new();
    for part in relative.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if part == ".." && components.last().is_some_and(|s| *s != "..") {
            components.pop();
        } else {
            components.push(part);
        }
    }
    if components.first() == Some(&"..") {
        relative
    } else {
        components.last().map_or(relative.clone(), |s| (*s).into())
    }
}

fn summary(read:&ToolRead,directory:&Path)->String {
    let file=label(std::str::from_utf8(&read.path).expect("native JSON paths are UTF-8"),directory);
    let (kind,count)=match &read.selection {
        ReadSelection::All=>return file,
        ReadSelection::Lines(range)=>return if range.start==range.end {format!("{file} · line {}",range.start)} else {format!("{file} · lines {}–{}",range.start,range.end)},
        ReadSelection::First(range)=>("first",range.count),
        ReadSelection::Last(range)=>("last",range.count),
        ReadSelection::Unknown(..)=>return file,
    };
    format!("{file} · {kind} {count} {}",if count==1 {"line"} else {"lines"})
}

pub fn project(name: &str, input: &Json, cwd: Option<&str>) -> (Tool, Vec<Document>) {
    native(name, input, cwd).unwrap_or_else(|| (generic(name, input, cwd), Vec::new()))
}

/// The native tool `name` with `input` in Claude Code's shape; None for another tool or an input it does not fit.
/// A harness whose own tools do the same work (agy's `read_file`, `edit_file`) shows them through this.
pub fn native(name: &str, input: &Json, cwd: Option<&str>) -> Option<(Tool, Vec<Document>)> {
    if name == "Bash" {
        let command = text(input, "command")?;
        let mut tool = described(command, Path::new(cwd.unwrap_or("")), text(input, "description"));
        tool.directory = cwd.map(|path|path.as_bytes().to_vec());
        return Some((tool, Vec::new()));
    }
    if name == "AskUserQuestion" {
        let questions = input.get("questions")?.list()?.iter().collect::<Vec<_>>();
        let mut headers = Vec::new();
        let mut body = Vec::new();
        for question in questions {
            if let Some(header) = text(question, "header") {
                headers.push(header);
            }
            let mut lines = vec![text(question, "question")?.to_owned()];
            for option in question
                .get("options")
                .and_then(Json::list)
                .into_iter()
                .flatten()
            {
                if let Some(label) = text(option, "label") {
                    let detail = text(option, "description")
                        .map(|s| format!(" — {s}"))
                        .unwrap_or_default();
                    lines.push(format!("• {label}{detail}"));
                }
            }
            body.push(lines.join("\n"));
        }
        return Some((
            Tool {
                kind: "questions".into(),
                title: "Questions".into(),
                symbol: "questionmark.bubble".into(),
                summary: headers.join(", "),
                input: body.join("\n\n"),
                language: "text".into(),
                directory: cwd.map(|path|path.as_bytes().to_vec()),
                ..Tool::default()
            },
            Vec::new(),
        ));
    }
    if name == "TodoWrite" {
        let todos = input
            .get("todos")?
            .list()?.iter()
            .map(|todo| {
                Some(format!(
                    "[{}] {}",
                    text(todo, "status")?,
                    text(todo, "content")?
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        return Some((
            Tool {
                kind: "tool".into(),
                title: "Tasks".into(),
                symbol: "checklist".into(),
                summary: format!(
                    "{} {}",
                    todos.len(),
                    if todos.len() == 1 { "task" } else { "tasks" }
                ),
                input: todos.join("\n"),
                language: "text".into(),
                directory: cwd.map(|path|path.as_bytes().to_vec()),
                ..Tool::default()
            },
            Vec::new(),
        ));
    }
    if let Some(tool) = structured(name, input, cwd) {
        return Some((tool, Vec::new()));
    }
    let path = text(input, "file_path").filter(|path| !path.is_empty())?;
    let mut tool = Tool {
        language: "text".into(),
        directory: cwd.map(|path|path.as_bytes().to_vec()),
        ..Tool::default()
    };
    let mut suffix = String::new();
    let mut documents = Vec::new();
    match name {
        "Read" => {
            tool.kind = "read".into();
            tool.title = "Read".into();
            tool.symbol = "doc.text".into();
            let offset = input.get("offset").and_then(|value| value.number());
            let start = offset.unwrap_or(1);
            let limit = input.get("limit").and_then(|value| value.number());
            if let Some(count) =
                limit.filter(|count| start > 0 && *count > 0 && start.checked_add(*count).is_some())
            {
                suffix = if count == 1 {
                    format!("line {start}")
                } else {
                    format!("lines {start}–{}", start + count - 1)
                };
            } else if offset.is_some() {
                suffix = format!("from line {start}");
            }
            if let Some(pages) = text(input, "pages").filter(|pages| !pages.is_empty()) {
                suffix = format!("pages {pages}");
            }
        }
        "Edit" | "MultiEdit" | "Write" => {
            let edits = if name == "MultiEdit" {
                let edits = input.get("edits")?.list()?.iter().collect::<Vec<_>>();
                if edits.is_empty() {
                    return None;
                }
                edits
            } else {
                vec![input]
            };
            let mut hunks = Vec::new();
            for edit in edits {
                let (old, new, heading) = if name == "Write" {
                    let content = text(edit, "content")?;
                    (
                        "",
                        content,
                        if content.is_empty() {
                            "Written content (empty)"
                        } else {
                            "Written content"
                        },
                    )
                } else {
                    (
                        text(edit, "old_string")?,
                        text(edit, "new_string")?,
                        if matches!(edit.get("replace_all"),Some(Json::Bool(true))) {
                            "Replace all occurrences"
                        } else {
                            "Replacement"
                        },
                    )
                };
                let mut lines = vec![format!("@@ {heading} @@")];
                for (prefix, content) in [("-", old), ("+", new)] {
                    if !content.is_empty() {
                        lines.extend(
                            content
                                .split_terminator('\n')
                                .map(|line| format!("{prefix}{line}")),
                        );
                    }
                }
                hunks.push(lines.join("\n"));
            }
            documents.push((api::ChatDocument {
                path:path.as_bytes().to_vec(),
                change:(name!="Write").then_some(api::ChatChange::UPDATE),
                ..Default::default()
            },hunks.join("\n")));
            tool.kind = "patch".into();
            tool.title = "Patch".into();
            tool.symbol = "pencil.line".into();
            tool.patch = true;
            if matches!(input.get("replace_all"),Some(Json::Bool(true))) {
                suffix = "replace all".into();
            }
            for line in documents
                .iter()
                .flat_map(|(_,diff)| diff.split('\n'))
            {
                tool.additions += u64::from(line.starts_with('+'));
                tool.deletions += u64::from(line.starts_with('-'));
            }
        }
        _ => return None,
    }
    tool.summary = [file(path, cwd)?, &suffix]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    Some((tool, documents))
}

/// Step label of a path: its file name inside the working directory, else the whole path.
fn file<'a>(path: &'a str, cwd: Option<&str>) -> Option<&'a str> {
    if cwd.is_some_and(|cwd| Path::new(path).strip_prefix(cwd).is_ok()) {
        Path::new(path).file_name()?.to_str()
    } else {
        Some(path)
    }
}

/// Non-file native tools; upstream ToolPresentation.swift:207-252 (NativeToolPresentation).
fn structured(name: &str, input: &Json, cwd: Option<&str>) -> Option<Tool> {
    let field = |key| text(input, key).unwrap_or("");
    let joined = |parts: &[&str]| {
        parts
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let (title, symbol, detail, body, language, path) = match name {
        "WebSearch" => {
            let query = text(input, "query")?;
            (
                "Web",
                "magnifyingglass",
                query.into(),
                query,
                "text",
                None,
            )
        }
        "Grep" | "Glob" => {
            let pattern = text(input, "pattern")?;
            (
                if name == "Grep" {
                    "Search"
                } else {
                    "Locate"
                },
                "magnifyingglass",
                pattern.into(),
                pattern,
                "text",
                text(input, "path").filter(|path| !path.is_empty()),
            )
        }
        "WebFetch" => (
            "Open page",
            "globe",
            text(input, "url")?.into(),
            field("prompt"),
            "text",
            None,
        ),
        "Agent" | "Task" => {
            let prompt = text(input, "prompt")?;
            (
                "Agent",
                "person.2",
                field("description").into(),
                prompt,
                "text",
                None,
            )
        }
        "TaskCreate" | "TaskUpdate" | "TaskGet" | "TaskList" | "TaskOutput" | "TaskStop" => (
            match name {
                "TaskCreate" => "Create task",
                "TaskUpdate" => "Update task",
                "TaskGet" => "Read task",
                "TaskList" => "List tasks",
                "TaskOutput" => "Task output",
                _ => "Stop task",
            },
            if name == "TaskStop" {
                "stop.circle"
            } else {
                "checklist"
            },
            joined(&[
                field("subject"),
                field("taskId"),
                field("task_id"),
                field("status"),
            ]),
            field("description"),
            "text",
            None,
        ),
        "Skill" => (
            "Skill",
            "book",
            text(input, "skill")?.into(),
            field("args"),
            "text",
            None,
        ),
        "EnterPlanMode" => (
            "Enter plan mode",
            "list.bullet",
            String::new(),
            field("plan"),
            "text",
            None,
        ),
        "ExitPlanMode" => (
            "Review plan",
            "list.bullet",
            String::new(),
            field("plan"),
            "markdown",
            None,
        ),
        "NotebookEdit" => (
            "Edit notebook",
            "pencil.line",
            String::new(),
            text(input, "new_source")?,
            "text",
            Some(text(input, "notebook_path")?),
        ),
        _ => return None,
    };
    let suffix = match name {
        "NotebookEdit" => {
            let cell = text(input, "cell_id").map(|cell| format!("cell {cell}"));
            joined(&[cell.as_deref().unwrap_or(""), field("edit_mode")])
        }
        "Grep" | "Glob" => joined(&[field("glob"), field("type")]),
        _ => String::new(),
    };
    // A search names the directory it ran in, not one file.
    let file = match path {
        Some(path) if matches!(name, "Grep" | "Glob") => format!(
            "in {}",
            display_path(path, Path::new(cwd.unwrap_or("")))
        ),
        Some(path) => file(path, cwd)?.into(),
        None => String::new(),
    };
    Some(Tool {
        kind: "tool".into(),
        title: title.into(),
        symbol: symbol.into(),
        summary: joined(&[&detail, &file, &suffix]),
        input: body.into(),
        language: language.into(),
        directory: cwd.map(|path|path.as_bytes().to_vec()),
        ..Tool::default()
    })
}

/// Any other call keeps the old app's generic card (upstream ToolPresentation.swift:119-124):
/// its name, a description or query, and the input as JSON.
fn generic(name: &str, input: &Json, cwd: Option<&str>) -> Tool {
    Tool {
        kind: "tool".into(),
        title: name.into(),
        symbol: "wrench.and.screwdriver".into(),
        summary: text(input, "description")
            .or_else(|| text(input, "query"))
            .unwrap_or("")
            .into(),
        input: input.write_pretty(true),
        language: "json".into(),
        directory: cwd.map(|path|path.as_bytes().to_vec()),
        ..Tool::default()
    }
}

#[cfg(test)]
#[path="tool.test.rs"]
mod tests;
