//! Upstream owned-side assertions against real native parent/server processes.
use super::*;

struct Run {
    result:Result<(),String>,
    methods:Vec<Vec<String>>,
    arguments:Vec<Vec<String>>,
    environments:Vec<Vec<String>>,
    alive:Vec<bool>,
    terminated:Vec<bool>,
    fork:Option<Json>,
}

fn run(values:bool,provider:&str,read_only:bool)->Run {
    run_native(values,provider,read_only,false)
}

fn run_native(values:bool,provider:&str,read_only:bool,catalog:bool)->Run {
    run_arguments(values,provider,read_only,catalog,&["-c","model_provider=\"custom\"","-c","approval_policy=\"never\"","-c","sandbox_mode=\"danger-full-access\""])
}

fn run_arguments(values:bool,provider:&str,read_only:bool,catalog:bool,arguments:&[&str])->Run {
    struct Owned(std::process::Child);
    impl Drop for Owned { fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();} }
    struct Root(PathBuf);
    impl Drop for Root {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
    // One folder per run: tests running at once may run with the same parameters.
    static RUNS:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    let serial=RUNS.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
    let root=Root(std::env::temp_dir().join(format!("dispatch-codex-owned-{}-{serial}",std::process::id())));
    std::fs::create_dir_all(&root.0).unwrap();
    let log=root.0.join("requests");
    let script=r#"#!/bin/sh
printf '%s|args|%s %s\n' "$$" "$0" "$*" >> @LOG@
printf '%s|environment|%s|%s|%s|%s\n' "$$" "${SAM_PROVIDER_KEY-}" "${SAM_DOCS_TOKEN-}" "${SAM_DECLARED-}" "${DISPATCH_SIDE_ENVIRONMENT-}" >> @LOG@
while IFS= read -r line; do
  case "$line" in *'"id":'*) ;; *) continue;; esac
  printf '%s|rpc|%s\n' "$$" "$line" >> @LOG@
  id=${line#*:}; id=${id%%,*}
  case "$line" in
    *'"method":"initialize"'*) result='{}';;
    *'"method":"config/read"'*) result='{"config":{"model_provider":"custom","model_providers":{"custom":{"env_key":"SAM_PROVIDER_KEY"}},"mcp_servers":{"docs":{"env_vars":["SAM_DOCS_TOKEN"]}}}}';;
    *'"method":"thread/read"'*) result='{"thread":{"id":"parent-thread","model":"custom-model","modelProvider":"custom","reasoningEffort":"high"}}';;
    *'"method":"thread/fork"'*) result='{"thread":{"id":"side-thread","ephemeral":true},"model":"custom-model","modelProvider":"@PROVIDER@","sandbox":{"type":"readOnly"},"approvalPolicy":"never"}';;
    *'"method":"turn/start"'*) result='{}';;
    *'"method":"model/list"'*) result='{"data":[{"id":"custom-model","model":"custom-model","defaultReasoningEffort":"high","description":"","displayName":"Custom","supportedReasoningEfforts":[{"reasoningEffort":"high","description":""}],"isDefault":true,"hidden":false}],"nextCursor":null}';;
    *) exit 99;;
  esac
  printf '{"id":%s,"result":%s}\n' "$id" "$result"
done
"#.replace("@LOG@",&crate::bootstrap::quote(log.to_str().unwrap())).replace("@PROVIDER@",provider);
    std::fs::write(root.0.join("app-server"),script).unwrap();
    // The parent: a program whose environment can be read (process::stand_in; Darwin shows none of /bin/sh's). Its
    // `app-server` (the script above, in its folder) runs as /bin/sh would run it.
    let mut command=Command::new(crate::process::stand_in(&root.0,"codex"));
    command.args(arguments)
        .current_dir(&root.0).env_clear().env("HOME",&root.0).env("PATH","/usr/bin:/bin").env(side::DECLARED,"SAM_DECLARED")
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    if values{command.env("SAM_PROVIDER_KEY","synthetic-key").env("SAM_DOCS_TOKEN","synthetic-docs").env("SAM_DECLARED","synthetic-declared");}
    let parent=Owned(command.spawn().unwrap());
    let binding=Binding{chat:1,terminal:2,process:crate::process::spawned(parent.0.id()),session:Some("parent-thread".into()),transcript:None,directory:root.0.clone()};
    let original=binding.process.clone();
    let mut connection=if catalog{
        let mut connection=Connection::models(binding,ChatValue::default(),root.0.join("storage"),Tape::default(),Default::default(),0).unwrap();
        connection.catalog_open(0).unwrap();connection
    }else{Connection::side(7,binding,3,ChatValue::default(),"what changed?".into(),read_only,root.0.join("storage"),Tape::default(),Default::default(),0).unwrap()};
    let mut reopened=false;
    let start=std::time::Instant::now();
    let result=loop {
        assert!(start.elapsed()<std::time::Duration::from_secs(10),"the native side opening finishes");
        match connection.step(crate::io::ms(start)) {
            Ok(events)=>{
                if catalog {
                    if let Some(result)=&connection.catalog {
                        assert_eq!(connection.binding.process,original,"a catalog keeps its verified parent binding");
                        break result.as_ref().map(|models|{assert_eq!(models[0].model.choice.id,"custom-model");}).map_err(Clone::clone)
                    }
                    if connection.initialized&&!connection.ready&&!reopened {connection.catalog_open(crate::io::ms(start)).unwrap();reopened=true;}
                }
                if events.iter().any(|event|matches!(event,Event::Reply{call:7,outcome:Outcome::Ok(_)})){
                    assert_eq!(connection.binding.session.as_deref(),Some("side-thread"));break Ok(())
                }
            },
            Err(error)=>{connection.fail_open(error.to_string());break Err(error.to_string())},
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let mut pids=Vec::new();let mut methods:Vec<Vec<String>>=Vec::new();let mut arguments=Vec::new();let mut environments=Vec::new();let mut fork=None;
    let logged=match std::fs::read_to_string(log){Ok(value)=>value,Err(error)if error.kind()==io::ErrorKind::NotFound&&result.as_ref().is_err_and(|error|error.starts_with("profile:"))=>String::new(),Err(error)=>panic!("native server log: {error}")};
    for line in logged.lines(){
        let mut fields=line.splitn(3,'|');let pid:u32=fields.next().unwrap().parse().unwrap();let kind=fields.next().unwrap();let value=fields.next().unwrap();
        if kind=="args"{pids.push(pid);methods.push(Vec::new());arguments.push(value.split_whitespace().map(str::to_owned).collect::<Vec<_>>());continue}
        let at=pids.iter().position(|p|*p==pid).unwrap();
        if kind=="environment"{environments.push(value.split('|').map(str::to_owned).collect());continue}
        let value=Json::parse(value).unwrap();let method=value.get("method").and_then(Json::text).unwrap().to_owned();
        if method=="thread/fork"{fork=value.get("params").cloned();}methods[at].push(method);
    }
    let alive=pids.iter().map(|pid|crate::process::identity(*pid).is_ok()).collect();
    connection.begin_close().unwrap();
    let start=std::time::Instant::now();
    while !connection.finished().unwrap(){assert!(start.elapsed()<std::time::Duration::from_secs(5));std::thread::sleep(std::time::Duration::from_millis(5));}
    let ended=connection.end().unwrap();
    if !catalog&&let Err(reason)=&result {
        assert!(ended.iter().any(|event|matches!(event,Event::Reply{call:7,outcome:Outcome::Error(why)}if why==reason)),"the opening refusal reaches its caller after cleanup");
    }
    let terminated=pids.iter().map(|pid|crate::process::identity(*pid).is_err()).collect();
    Run{result,methods,arguments,environments,alive,terminated,fork}
}

#[test]
fn a_side_is_started_again_with_the_credentials_its_configuration_names(){
    for read_only in [true,false]{
        let run=run(true,"custom",read_only);assert!(run.result.is_ok(),"{:?}",run.result);
        assert_eq!(run.methods,vec![vec!["initialize","config/read","thread/read"],vec!["initialize","thread/fork","turn/start"]]);
        assert_eq!(run.alive,vec![false,true],"the previous native server was reaped before the replacement fork");
        assert!(run.terminated.iter().all(|ended|*ended));
        assert_eq!(run.environments[0],vec!["","","",""]);
        assert_eq!(run.environments[1],vec!["synthetic-key",if read_only{""}else{"synthetic-docs"},"synthetic-declared",""]);
        let arguments=&run.arguments[1];assert_eq!(&arguments[..4],["app-server","--stdio","-c","model_provider=\"custom\""]);
        assert!(!arguments.iter().any(|a|a.contains("approval_policy")||a.contains("sandbox_mode")));
        assert_eq!(arguments.iter().any(|a|a=="--disable"),read_only);
        let fork=run.fork.unwrap();assert_eq!(fork.get("model").and_then(Json::text),Some("custom-model"));
        assert_eq!(fork.get("modelProvider").and_then(Json::text),Some("custom"));
        assert_eq!(fork.get("approvalPolicy").and_then(Json::text),read_only.then_some("never"));
        assert_eq!(fork.get("sandbox").and_then(Json::text),read_only.then_some("read-only"));
    }
}

#[test]
fn a_side_keeps_its_agent_when_the_parent_has_none_of_the_named_variables(){
    let run=run(false,"custom",false);assert!(run.result.is_ok(),"{:?}",run.result);
    assert_eq!(run.methods,vec![vec!["initialize","config/read","thread/read","thread/fork","turn/start"]]);
    assert_eq!(run.alive,vec![true]);assert_eq!(run.environments,vec![vec!["","","",""]]);
    assert_eq!(run.terminated,vec![true]);
}

#[test]
fn a_fork_on_another_provider_ends_the_open(){
    let run=run(false,"another",false);
    assert!(run.result.unwrap_err().contains("could not run on the parent conversation's model and provider"));
    assert_eq!(run.methods,vec![vec!["initialize","config/read","thread/read","thread/fork"]]);
    assert_eq!(run.terminated,vec![true]);
}

#[test]
fn a_catalog_is_started_again_with_its_default_providers_credentials_and_no_mcp_credentials(){
    let run=run_native(true,"custom",false,true);assert!(run.result.is_ok(),"{:?}",run.result);
    assert_eq!(run.methods,vec![vec!["initialize","config/read"],vec!["initialize","model/list"]]);
    assert_eq!(run.alive,vec![false,true]);assert_eq!(run.terminated,vec![true,true]);
    assert_eq!(run.environments[0],vec!["","","",""]);
    assert_eq!(run.environments[1],vec!["synthetic-key","","synthetic-declared",""]);
    assert_eq!(&run.arguments[1][..4],["app-server","--stdio","-c","model_provider=\"custom\""]);
    assert!(!run.arguments[1].iter().any(|argument|argument=="--disable"));
    assert!(run.fork.is_none(),"listing models starts no thread");
}

#[test]
fn a_catalog_keeps_its_server_when_the_parent_has_no_further_credentials(){
    let run=run_native(false,"custom",false,true);assert!(run.result.is_ok(),"{:?}",run.result);
    assert_eq!(run.methods,vec![vec!["initialize","config/read","model/list"]]);
    assert_eq!(run.alive,vec![true]);assert_eq!(run.environments,vec![vec!["","","",""]]);
    assert_eq!(run.terminated,vec![true]);assert!(run.fork.is_none());
}

#[test]
fn a_parent_with_a_profile_gets_no_side(){
    for arguments in [&["--profile","work"][..],&["-c","profile=\"work\""]] {
        let run=run_arguments(false,"custom",false,false,arguments);
        assert!(run.result.unwrap_err().starts_with("profile:"));
        assert!(run.methods.is_empty(),"a profile refuses before spawning an app server");
        assert!(run.alive.is_empty());
    }
}
