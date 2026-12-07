//! Codex side launch settings and fork confirmation at the native process owner.
use codegen::json::Json;
use std::{collections::BTreeSet,io};

pub const BOUNDARY: &str = "You are in a separate side conversation. The inherited thread is reference context only. Do not continue its task or goal. Answer only new messages in this side conversation. Do not interact with the main thread or its agents.";

/// Features a read-only side turns off, in the old command-line order;
/// c51466a ssh-helper agent_side.rs:9-13.
pub const FEATURES: [&str; 13] = [
    "multi_agent",
    "multi_agent_v2",
    "shell_tool",
    "unified_exec",
    "apps",
    "hooks",
    "plugins",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "computer_use",
    "image_generation",
    "skill_mcp_dependency_install",
];

/// The only variables a side inherits, each from the parent agent's own environment;
/// c51466a ssh-helper agent_side.rs:72-84. TZ: a side runs in its parent's time zone, not the
/// machine's (Codex writes the zone into what it sends).
pub const ENVIRONMENT: [&str; 15] = [
    "HOME",
    "PATH",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "TZ",
    "CODEX_HOME",
    "OPENAI_BASE_URL",
    "OPENAI_API_KEY",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// Side launches only (the model catalog keeps ENVIRONMENT): Codex's own CA bundle, the
/// lowercase proxy spellings Codex also reads, and the user's own list of names (DECLARED).
pub const SIDE_ENVIRONMENT: [&str; 6] = [
    "CODEX_CA_CERTIFICATE",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    DECLARED,
];

/// The parent's list of further variables its sides need (names separated by spaces, commas or
/// colons), e.g. what a provider's `auth` command or an MCP server reads; it is not passed on.
pub const DECLARED: &str = "DISPATCH_SIDE_ENVIRONMENT";

/// Credentials of Codex's built-in providers, by provider id (`amazon-bedrock` and a provider
/// with an `aws` table use the AWS SDK's chain).
const OPENAI: [&str; 4] = ["OPENAI_ORGANIZATION", "OPENAI_PROJECT", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"];
const OSS: [&str; 2] = ["CODEX_OSS_BASE_URL", "CODEX_OSS_PORT"];
pub const AWS: [&str; 18] = [
    "AWS_REGION",
    "AWS_DEFAULT_REGION",
    "AWS_PROFILE",
    "AWS_DEFAULT_PROFILE",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_CONFIG_FILE",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_ROLE_ARN",
    "AWS_ROLE_SESSION_NAME",
    "AWS_CA_BUNDLE",
    "AWS_ENDPOINT_URL",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
];

/// A variable a side may take from its parent: a portable name, never the dynamic loader's
/// (`DYLD_*`, `LD_*`) or Dispatch's own (`DISPATCH_*`).
pub fn forwardable(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 128
        && bytes.next().is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
        && !["DYLD_", "LD_", "DISPATCH_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The names a DECLARED value lists, in order, each once.
pub fn declared(value: &[u8]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    String::from_utf8_lossy(value)
        .split(|c: char| c.is_whitespace() || c == ',' || c == ':')
        .filter(|name| forwardable(name) && seen.insert(name.to_owned()))
        .take(64)
        .map(str::to_owned)
        .collect()
}

/// The configuration overrides of the parent's command line (its argv, program first), for the
/// side's own `app-server`, in order: each `-c`/`--config` value (as `-c VALUE`, also from the
/// `--config=`, `-c=` and `-cVALUE` spellings), `--enable` and `--disable`. Never what decides
/// what the side may do without asking (PERMISSIONS): a `/side` keeps its configuration's
/// permissions and Dispatch's approvals, as for `-a`/`-s` on the parent's command line.
/// `profile`: a `-p`/`--profile` layer (or `-c profile=…`), which `app-server` cannot load.
#[derive(Debug, Default, PartialEq)]
pub struct Overrides {
    pub arguments: Vec<String>,
    pub profile: bool,
}

/// Configuration keys (their first segment) a side never takes from the parent's command line.
pub const PERMISSIONS: [&str; 9] = [
    "approval_policy",
    "approvals_reviewer",
    "sandbox_mode",
    "sandbox_workspace_write",
    "sandbox_permissions",
    "default_permissions",
    "permissions",
    "permission_profile",
    "projects",
];

/// The first segment of a `-c key=value` override's dotted key (`"quoted"` or bare).
fn key(value: &str) -> &str {
    let value = value.trim_start();
    if let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let rest = &value[1..];
        return rest.split(quote).next().unwrap_or(rest);
    }
    value
        .split(|c: char| c == '.' || c == '=' || c.is_whitespace())
        .next()
        .unwrap_or(value)
}

pub fn overrides(argv: &[String]) -> Overrides {
    // The TUI's options that take a value (`-i` takes several); their values are never options.
    const VALUES: [&str; 14] = [
        "-m",
        "--model",
        "-s",
        "--sandbox",
        "-a",
        "--ask-for-approval",
        "-C",
        "--cd",
        "--add-dir",
        "--local-provider",
        "--remote",
        "--remote-auth-token-env",
        "-i",
        "--image",
    ];
    let mut result = Overrides::default();
    let config = |result: &mut Overrides, value: &str| match key(value) {
        "profile" => result.profile = true,
        key if PERMISSIONS.contains(&key) => {}
        _ => result.arguments.extend(["-c".to_owned(), value.to_owned()]),
    };
    let mut arguments = argv.iter().skip(1).peekable();
    while let Some(argument) = arguments.next() {
        let argument = argument.as_str();
        if argument == "--" {
            break;
        }
        if argument == "-c" || argument == "--config" {
            if let Some(value) = arguments.next() {
                config(&mut result, value);
            }
            continue;
        }
        if argument == "--enable" || argument == "--disable" {
            if let Some(value) = arguments.next() {
                result.arguments.extend([argument.to_owned(), value.clone()]);
            }
            continue;
        }
        if let Some(value) = argument.strip_prefix("--config=") {
            config(&mut result, value);
            continue;
        }
        if argument.starts_with("--enable=") || argument.starts_with("--disable=") {
            result.arguments.push(argument.to_owned());
            continue;
        }
        if let Some(value) = argument.strip_prefix("-c").filter(|value| !value.is_empty() && !argument.starts_with("--")) {
            config(&mut result, value.strip_prefix('=').unwrap_or(value));
            continue;
        }
        if argument == "-p" || argument == "--profile" {
            result.profile = true;
            arguments.next();
            continue;
        }
        if argument.starts_with("--profile=") || (argument.starts_with("-p") && !argument.starts_with("--")) {
            result.profile = true;
            continue;
        }
        if VALUES.contains(&argument) {
            arguments.next();
            if argument == "-i" || argument == "--image" {
                while arguments.next_if(|next| !next.starts_with('-')).is_some() {}
            }
        }
    }
    result
}

/// The parent conversation's provider, model and effort, as Codex itself reports them for the
/// stored thread (`thread/read`): the side runs on them, whatever the configuration's defaults.
#[derive(Debug, PartialEq)]
pub struct Pinned {
    pub model: String,
    pub provider: String,
    pub effort: Option<String>,
}

fn object(fields: Vec<(&str,Json)>) -> Json { Json::Object(fields.into_iter().map(|(name,value)|(name.into(),value)).collect()) }
fn text(value: &str) -> Json { Json::Text(value.into()) }
fn failure(message: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData,message) }

pub fn pinned(read: &Json) -> io::Result<Pinned> {
    let thread=read.get("thread");
    let text=|name|thread.and_then(|thread|thread.get(name)).and_then(Json::text).filter(|value|!value.is_empty()).map(str::to_owned);
    match (text("model"),text("modelProvider")) {
        (Some(model),Some(provider))=>Ok(Pinned{model,provider,effort:text("reasoningEffort")}),
        _=>Err(failure("Codex did not report the parent conversation's model and provider (thread/read), so the side conversation cannot run on them. Update Codex: side conversations are verified with Codex 0.164, whose thread/read reports them.")),
    }
}

pub fn referenced(configuration: &Json,provider: &str,read_only: bool,declared: &[String]) -> Vec<String> {
    let mut names=Vec::new();
    let text=|value:Option<&Json>,key:&str|value.and_then(|value|value.get(key)).and_then(Json::text).map(str::to_owned);
    let headers=|value:Option<&Json>,names:&mut Vec<String>|{
        if let Some(Json::Object(values))=value.and_then(|value|value.get("env_http_headers")) {
            names.extend(values.iter().filter_map(|(_,name)|name.text().map(str::to_owned)));
        }
    };
    let definition=configuration.get("model_providers").and_then(|providers|providers.get(provider));
    names.extend(text(definition,"env_key"));headers(definition,&mut names);
    let aws=matches!(definition.and_then(|definition|definition.get("aws")),Some(Json::Object(_)));
    let builtin:&[&str]=match provider {"openai"=>&OPENAI,"ollama"|"lmstudio"=>&OSS,"amazon-bedrock"=>&AWS,_=>&[]};
    names.extend(builtin.iter().map(|name|(*name).to_owned()));
    if aws { names.extend(AWS.iter().map(|name|(*name).to_owned())); }
    if !read_only && let Some(Json::Object(servers))=configuration.get("mcp_servers") {
        for (_,server) in servers {
            if matches!(server.get("enabled"),Some(Json::Bool(false))) { continue }
            for entry in server.get("env_vars").and_then(Json::list).into_iter().flatten() {
                names.extend(entry.text().or_else(||entry.get("name").and_then(Json::text)).map(str::to_owned));
            }
            names.extend(text(Some(server),"bearer_token_env_var"));headers(Some(server),&mut names);
        }
    }
    names.extend(declared.iter().cloned());
    let mut seen=BTreeSet::new();names.retain(|name|forwardable(name)&&seen.insert(name.clone()));names.truncate(256);names
}

pub fn fork(parent:&str,configuration:&Json,read_only:bool,pinned:&Pinned)->io::Result<Vec<u8>> {
    let mut fields=vec![("threadId",text(parent)),("ephemeral",Json::Bool(true)),("excludeTurns",Json::Bool(true)),
        ("developerInstructions",text(BOUNDARY)),("deferGoalContinuation",Json::Bool(false)),("model",text(&pinned.model)),("modelProvider",text(&pinned.provider))];
    let mut config=Vec::new();
    if read_only {
        let servers=match configuration.get("mcp_servers") {Some(Json::Object(fields))=>fields.iter().map(|(name,_)|(name.clone(),object(vec![("enabled",Json::Bool(false))]))).collect(),_=>Vec::new()};
        fields.extend([("sandbox",text("read-only")),("approvalPolicy",text("never"))]);
        config.extend([("features",Json::Object(FEATURES.into_iter().map(|name|(name.into(),Json::Bool(false))).collect())),
            ("agents",object(vec![("max_depth",Json::Number(0))])),("apps",object(vec![("_default",object(vec![("enabled",Json::Bool(false))]))])),
            ("web_search",text("disabled")),("mcp_servers",Json::Object(servers))]);
    }
    if let Some(effort)=&pinned.effort { config.push(("model_reasoning_effort",text(effort))); }
    if !config.is_empty() { fields.push(("config",object(config))); }
    Ok(object(fields).write().into_bytes())
}

pub fn confirmed(reply:&Json,pinned:&Pinned)->io::Result<()> {
    let text=|name|reply.get(name).and_then(Json::text);
    if text("model")==Some(&pinned.model)&&text("modelProvider")==Some(&pinned.provider) { Ok(()) }
    else { Err(failure("The side conversation could not run on the parent conversation's model and provider (Codex's fork reply named others or none). Update Codex: side conversations are verified with Codex 0.164.")) }
}

#[cfg(test)]
#[path="side.test.rs"]
mod tests;
