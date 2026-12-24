//! Upstream Claude side credential selection assertions, at the native process owner.
use super::*;

fn environment(values: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
    values.iter().map(|(name, value)| ((*name).to_owned(), value.as_bytes().to_vec())).collect()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// The native job's answer for these settings files, as the side asks for it.
fn scanned(files: &[&[u8]]) -> References {
    let root = std::env::temp_dir().join(format!("dispatch-claude-references-{}-{}", std::process::id(), files.len()));
    std::fs::create_dir_all(&root).unwrap();
    let paths: Vec<PathBuf> = files.iter().enumerate().map(|(n, bytes)| {
        let path = root.join(format!("settings-{n}.json"));
        std::fs::write(&path, bytes).unwrap();
        path
    }).chain([root.join("missing.json")]).collect();
    let answer = references(&paths);
    std::fs::remove_dir_all(&root).unwrap();
    answer
}

#[test]
fn credential_commands_in_settings_name_the_variables_a_side_takes() {
    let references = scanned(&[
        br#"{"apiKeyHelper":"printf %s \"$SAM_EXAMPLE_KEY\" ${SAM_EXAMPLE_VAULT:-none} $1 $HOME $$","env":{"X":"$NOT_A_HELPER","SAM_SECRET":"synthetic"}}"#,
        br#"{"awsAuthRefresh":"sam-login --profile ${SAM_EXAMPLE_PROFILE}","otelHeadersHelper":"echo $SAM_EXAMPLE_OTEL"}"#,
        b"not json $SAM_EXAMPLE_IGNORED",
    ]);
    // Only names come back: never the settings' env values or other contents.
    assert!(references.env.is_empty());
    // HOME is already among ENVIRONMENT; positional and special parameters are no names.
    assert_eq!(referenced(&BTreeMap::new(), &references),
               strings(&["SAM_EXAMPLE_KEY", "SAM_EXAMPLE_VAULT", "SAM_EXAMPLE_PROFILE", "SAM_EXAMPLE_OTEL"]));
}

#[test]
fn a_cloud_provider_the_parent_selects_adds_its_variables() {
    let none = References::default();
    assert!(referenced(&environment(&[("CLAUDE_CODE_USE_BEDROCK", "0"), ("CLAUDE_CODE_USE_VERTEX", "")]), &none).is_empty());
    let bedrock = referenced(&environment(&[("CLAUDE_CODE_USE_BEDROCK", "1")]), &none);
    assert!(bedrock.iter().any(|name| name == "AWS_SECRET_ACCESS_KEY"));
    assert!(bedrock.iter().any(|name| name == "CLAUDE_CODE_SKIP_BEDROCK_AUTH"));
    assert!(!bedrock.iter().any(|name| name.starts_with("GOOGLE_") || name.starts_with("AZURE_")));
    let vertex = referenced(&environment(&[("CLAUDE_CODE_USE_VERTEX", "true")]), &none);
    assert!(vertex.contains(&"GOOGLE_APPLICATION_CREDENTIALS".to_owned()) && vertex.contains(&"ANTHROPIC_VERTEX_PROJECT_ID".to_owned()));
    assert!(!vertex.iter().any(|name| name.starts_with("AWS_")));
    let foundry = referenced(&environment(&[("CLAUDE_CODE_USE_FOUNDRY", "1")]), &none);
    assert!(foundry.contains(&"ANTHROPIC_FOUNDRY_API_KEY".to_owned()) && foundry.contains(&"AZURE_CLIENT_SECRET".to_owned()));
}

#[test]
fn a_cloud_provider_selected_in_settings_env_adds_its_variables_too() {
    let references = scanned(&[
        br#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"1","CLAUDE_CODE_USE_VERTEX":"0"}}"#,
        br#"{"env":{"CLAUDE_CODE_USE_FOUNDRY":true}}"#,
    ]);
    assert_eq!(references.env.get("CLAUDE_CODE_USE_BEDROCK").map(String::as_str), Some("1"));
    let names = referenced(&BTreeMap::new(), &references);
    assert!(names.contains(&"AWS_ACCESS_KEY_ID".to_owned()) && names.contains(&"AZURE_TENANT_ID".to_owned()));
    assert!(!names.iter().any(|name| name.starts_with("GOOGLE_")));
}

#[test]
fn declared_names_are_taken_once_and_never_loader_or_dispatch_variables() {
    let names = referenced(&environment(&[(DECLARED, "SAM_A,SAM_B:SAM_A LD_PRELOAD DYLD_INSERT_LIBRARIES DISPATCH_HELPER_ENDPOINT PATH 1BAD bad-name")]), &References::default());
    assert_eq!(names, strings(&["SAM_A", "SAM_B"]));
    // The cap counts names that pass, not what was filtered out.
    let many = format!("{} SAM_LAST", "LD_X ".repeat(100));
    assert_eq!(referenced(&environment(&[(DECLARED, &many)]), &References::default()), strings(&["SAM_LAST"]));
    for name in ENVIRONMENT {
        assert!(forwardable(name) || name == DECLARED, "{name}");
    }
}

#[test]
fn settings_are_read_where_the_side_loads_them() {
    let directory = Path::new("/work/project");
    let paths = |values: &[(&str, &str)], os| settings(&environment(values), directory, os);
    assert_eq!(paths(&[("HOME", "/home/sam"), ("CLAUDE_CONFIG_DIR", "/srv/claude")], "macos"), vec![
        PathBuf::from("/srv/claude/settings.json"),
        PathBuf::from("/work/project/.claude/settings.json"),
        PathBuf::from("/work/project/.claude/settings.local.json"),
        PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json"),
    ]);
    assert_eq!(paths(&[("HOME", "/home/sam"), ("CLAUDE_CONFIG_DIR", "relative")], "linux")[..1], [PathBuf::from("/home/sam/.claude/settings.json")]);
    assert_eq!(paths(&[], "linux"), vec![
        PathBuf::from("/work/project/.claude/settings.json"),
        PathBuf::from("/work/project/.claude/settings.local.json"),
        PathBuf::from("/etc/claude-code/managed-settings.json"),
    ]);
}

/// Upstream's apiKeyHelper preparation at the current native owner: settings and the declaration select the two
/// further variables, the child gets exactly those and the parent's basics, and the declaration itself stays out.
#[test]
fn an_api_key_helper_reading_a_custom_variable_gets_it_in_the_side() {
    use crate::channel::{Channel,Event};
    struct Owned(std::process::Child);
    impl Drop for Owned { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    let root = std::env::temp_dir().join(format!("dispatch-claude-side-live-{}",std::process::id()));
    let config = root.join("claude-home");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.json"),br#"{"apiKeyHelper":"printf %s \"$SAM_EXAMPLE_KEY\""}"#).unwrap();
    // The agent: a program whose environment can be read (process::stand_in; Darwin shows none of /bin/sleep's).
    let child = Owned(std::process::Command::new(crate::process::stand_in(&root,"claude")).arg("30").env_clear()
        .env("HOME",root.join("home")).env("PATH","/usr/bin:/bin").env("CLAUDE_CONFIG_DIR",&config)
        .env(DECLARED,"SAM_EXAMPLE_SCRIPT_TOKEN LD_PRELOAD DYLD_INSERT_LIBRARIES DISPATCH_TEST_PRIVATE")
        .env("SAM_EXAMPLE_KEY","synthetic-key").env("SAM_EXAMPLE_SCRIPT_TOKEN","synthetic-token")
        .env("NOT_SELECTED","not-forwarded").spawn().unwrap());
    let parent = crate::process::spawned(child.0.id());
    let (process,directory) = (parent.clone(),root.join("work"));
    let mut channel = Channel::inherit_selected(std::process::Command::new("/usr/bin/env"),parent.clone(),&ENVIRONMENT,
        Default::default(),"claude-side-environment-test".into(),move |values|inherit(&process,&directory,values)).unwrap();
    let (mut bytes,mut ended) = (Vec::new(),false);
    let start = std::time::Instant::now();
    while !ended {
        assert!(start.elapsed()<std::time::Duration::from_secs(5),"the side's environment child ends");
        match channel.step().unwrap() {
            Some(Event::Stdout(data))=>bytes.extend(data),
            Some(Event::Exit{code,signal})=>{assert_eq!((code,signal),(Some(0),None));ended=true;},
            _=>std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    let variables:BTreeMap<_,_>=std::str::from_utf8(&bytes).unwrap().lines().map(|line|{let(name,value)=line.split_once('=').unwrap();(name.to_owned(),value.to_owned())}).collect();
    assert_eq!(variables,BTreeMap::from([
        ("CLAUDE_CONFIG_DIR".into(),config.to_str().unwrap().into()),
        ("HOME".into(),root.join("home").to_str().unwrap().into()),
        ("PATH".into(),"/usr/bin:/bin".into()),
        ("SAM_EXAMPLE_KEY".into(),"synthetic-key".into()),
        ("SAM_EXAMPLE_SCRIPT_TOKEN".into(),"synthetic-token".into()),
    ]));
    let mut stale=parent;stale.microseconds+=1;
    assert!(crate::process::variables(&stale,&ENVIRONMENT).is_err());
    drop(channel);drop(child);std::fs::remove_dir_all(root).unwrap();
}
