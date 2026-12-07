const COMMITS:u64=1_000;
pub(super) fn allowed(args: &[String]) -> Result<u8, String> {
    let Some((name, rest)) = args.split_first() else {
        return Err("no git command".into());
    };
    let check: fn(&str) -> bool = match name.as_str() {
        "rev-parse" => rev_parse,
        "status" => status,
        "diff" => diff,
        "log" => log,
        "show" => show,
        "for-each-ref" => refs,
        "verify-commit" => verify,
        _ => return Err(format!("git {name} is not allowed")),
    };
    let paths = matches!(name.as_str(), "status" | "diff" | "log" | "show");
    let mut end = b'\n';
    let mut arguments = rest.iter();
    while let Some(argument) = arguments.next() {
        let refuse = || format!("git {name} does not allow {argument}");
        if argument.contains('\0') {
            return Err(refuse());
        }
        if argument == "--" && paths {
            // Inside a repository git keeps pathspecs in it, but `diff` outside one (or naming a path outside
            // the work tree) is an implicit `--no-index` that compares any two files. The app names paths
            // relative to the repository's top, so nothing absolute or climbing out is needed.
            for path in arguments.by_ref() {
                let climbs = path.split('/').any(|part| part == "..");
                if path.contains('\0') || path.starts_with('/') || climbs {
                    return Err(format!("git {name} does not allow the path {path}"));
                }
            }
            break;
        }
        // `-n` takes its count as the next argument.
        if name == "log" && argument == "-n" {
            match arguments.next() {
                Some(value) if count(value, COMMITS) => continue,
                Some(value) => return Err(format!("git log does not allow -n {value}")),
                None => return Err(refuse()),
            }
        }
        if !check(argument) {
            return Err(refuse());
        }
        // A format's `%x00` is the record end the app should use: `git commit` refuses a NUL in a message,
        // while a 0x1E in one would forge a record end.
        let asks = |escape: &str| format(argument).is_some_and(|value| value.to_ascii_lowercase().contains(escape));
        if argument == "-z" || asks("%x00") {
            end = 0;
        } else if end != 0 && asks("%x1e") {
            end = 0x1e;
        }
    }
    Ok(end)
}

fn rev_parse(argument: &str) -> bool {
    matches!(argument, "--show-toplevel" | "--abbrev-ref" | "--verify" | "--short") || reference(argument)
}

fn status(argument: &str) -> bool {
    matches!(
        argument,
        "--porcelain=v2"
            | "--branch"
            | "-z"
            | "--untracked-files=normal"
            | "--untracked-files=all"
            | "--untracked-files=no"
            | "--ignored"
            | "--ignored=matching"
            | "--ignored=traditional"
            | "--ignored=no"
            | "--no-renames"
    )
}

/// What `diff` and `show` share: the shape of the change list (counts, or the A/D/M/R letters numstat lacks) and
/// of each patch.
fn patch(argument: &str) -> bool {
    matches!(
        argument,
        "--numstat" | "--name-status" | "--stat" | "-z" | "--no-color" | "--find-renames" | "-M"
    ) || argument
        .strip_prefix("-U")
        .or_else(|| argument.strip_prefix("--unified="))
        .is_some_and(|lines| count(lines, u64::MAX))
}

fn diff(argument: &str) -> bool {
    // `--binary` is not in the list: a patch that carries whole files is a write's worth of output.
    matches!(argument, "--cached" | "--staged" | "HEAD") || patch(argument) || hash(argument)
}

fn log(argument: &str) -> bool {
    if let Some(value) = format(argument) {
        return pretty(value);
    }
    if let Some(value) = argument.strip_prefix("--max-count=").or_else(|| argument.strip_prefix("-n")) {
        return count(value, COMMITS);
    }
    if let Some(value) = argument.strip_prefix("--skip=") {
        return count(value, u64::MAX);
    }
    // Any text: git matches it, nothing runs it.
    if argument.starts_with("--grep=") || argument.starts_with("--author=") {
        return true;
    }
    matches!(
        argument,
        "--date=unix"
            | "--date=iso-strict"
            | "--date=raw"
            | "--all"
            | "--simplify-by-decoration"
            | "--decorate-refs=refs/tags"
            | "--branches"
            | "--remotes"
            | "--tags"
            | "--regexp-ignore-case"
            | "-i"
            | "--fixed-strings"
            | "-F"
            | "--topo-order"
            | "--date-order"
            | "--first-parent"
            | "--no-merges"
            | "--decorate=full"
            | "--decorate=short"
            | "--decorate=no"
    ) || reference(argument)
}

/// `verify-commit --raw <hash>`: the one command that checks a signature, with programs the helper picks (`signing`).
fn verify(argument: &str) -> bool {
    argument == "--raw" || hash(argument)
}

fn show(argument: &str) -> bool {
    if let Some(value) = format(argument) {
        return pretty(value);
    }
    matches!(argument, "-s" | "--no-patch") || patch(argument) || hash(argument)
}

fn refs(argument: &str) -> bool {
    if let Some(value) = argument.strip_prefix("--format=") {
        return placeholders(value);
    }
    if let Some(field) = argument.strip_prefix("--sort=") {
        let field = field.strip_prefix('-').unwrap_or(field);
        return !field.is_empty()
            && !field.starts_with("signature")
            && field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'(' | b')' | b'-' | b'_'));
    }
    if let Some(value) = argument.strip_prefix("--count=") {
        return count(value, u64::MAX);
    }
    if let Some(value) = argument.strip_prefix("--points-at=") {
        return hash(value);
    }
    matches!(argument, "refs/heads" | "refs/remotes" | "refs/tags")
}

/// A `--format=` / `--pretty=` value (log and show).
fn format(argument: &str) -> Option<&str> {
    argument
        .strip_prefix("--format=")
        .or_else(|| argument.strip_prefix("--pretty="))
}

/// A log or show format git takes as one: a value without `%` (and without `format:` or `tformat:`) is the
/// name of a format, `pretty.<name>` in the configuration, which may hold anything, `%G?` included.
fn pretty(value: &str) -> bool {
    // Built in, and git ignores a `pretty.raw` alias: the commit's headers as stored (a signature's among them),
    // nothing checked.
    if value == "raw" {
        return true;
    }
    let named = !value.is_empty()
        && !value.contains('%')
        && !value.starts_with("format:")
        && !value.starts_with("tformat:");
    !named && placeholders(value)
}

/// Placeholders, `%x..` / `%..` escapes and literal text, but none that verifies a signature (`%G…` in log
/// formats, with or without a `+`, `-` or space modifier; `%(signature…)` in ref formats, dereferenced with
/// `*` or not): those run gpg or ssh-keygen. Peeled ref atoms (`%(*objectname)`) only read.
fn placeholders(value: &str) -> bool {
    let mut rest = value;
    while let Some(at) = rest.find('%') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('%') {
            rest = after;
            continue;
        }
        let placeholder = rest.strip_prefix(['+', '-', ' ']).unwrap_or(rest);
        let atom = placeholder.strip_prefix("(").map(|atom| atom.strip_prefix('*').unwrap_or(atom));
        if placeholder.starts_with('G') || atom.is_some_and(|atom| atom.starts_with("signature")) {
            return false;
        }
    }
    true
}

/// Decimal digits up to `most`.
fn count(value: &str, most: u64) -> bool {
    !value.is_empty()
        && value.len() <= 19
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|n| n <= most)
}

/// An abbreviated or full object name.
fn hash(value: &str) -> bool {
    (4..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A ref name as `git check-ref-format` allows it, which keeps out options (a leading `-`) and revision
/// syntax (`..`, `@{`, `^`, `~`, `:`).
fn reference(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && !value.starts_with(['-', '/', '.'])
        && !value.ends_with(['/', '.'])
        && !value.ends_with(".lock")
        && !value.contains("..")
        && !value.contains("@{")
        && !value.contains("//")
        && value.chars().all(|c| {
            !c.is_control() && !matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
}
