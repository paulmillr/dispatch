use super::*;
use std::{collections::BTreeMap,path::Path};

/// A pane the app creates in an existing Herdr workspace gets what Herdr's initial workspace gets (Config::pane): the
/// app's integration (Native::environment) beneath the Herdr context, the context's own names winning (upstream client.rs
/// `capability` carried only Dispatch names into Herdr panes, never PATH).
#[test]
fn a_created_pane_gets_the_app_environment_beneath_the_herdr_context() {
    let context=[("HOME","/h"),("PATH","/usr/bin:/bin"),("DISPATCH_TEST_ROOT","/r")].map(|(k,v)|(k.to_owned(),v.to_owned())).into_iter().collect::<BTreeMap<_,_>>();
    let config=Config::new("/bin/herdr".into(),"/w".into(),context,Path::new("/h"),None).unwrap();
    let app=[("DISPATCH_HELPER_EXECUTABLE","/app/dispatch-helper"),("PATH","/app/bin:/usr/bin:/bin"),("DISPATCH_TEST_ROOT","/r")].map(|(k,v)|(k.to_owned(),v.to_owned()));
    let request=api::command::Mux::Create(api::MuxCreateParams{parent:7,axis:Some(api::MuxAxis::ROWS),directory:Some(b"/w/a".to_vec()),command:Some("make".into()),..Default::default()});
    assert_eq!(plan(&request,&Model::new(),&Herdr::default(),&config,&app,None).unwrap(),Plan::Create{
        parent:7,axis:mux::Axis::Rows,cwd:Some("/w/a".into()),command:Some(vec!["/bin/sh".into(),"-lc".into(),"make".into()]),
        env:[("DISPATCH_HELPER_EXECUTABLE","/app/dispatch-helper"),("DISPATCH_TEST_ROOT","/r"),("HOME","/h"),("PATH","/usr/bin:/bin")].map(|(k,v)|(k.to_owned(),v.to_owned())).into_iter().collect(),
    });
}

/// An ordinary terminal (no command of the app's: the app's new tab) on an external Herdr server starts the helper's
/// prepared login shell with its environment over the pane's (upstream api.rs create_shell, launch.rs): the shell reads
/// Dispatch's integration, so a program typed in it (codex) goes through the helper as in a native terminal. Before, it
/// was Herdr's own default shell, which had none: a typed codex ran bare and its chat never opened (live).
#[test]
fn an_ordinary_terminal_starts_the_prepared_login_shell() {
    let context=[("HOME","/h"),("PATH","/usr/bin:/bin")].map(|(k,v)|(k.to_owned(),v.to_owned())).into_iter().collect::<BTreeMap<_,_>>();
    let config=Config::new("/bin/herdr".into(),"/w".into(),context,Path::new("/h"),None).unwrap();
    let mut prepared=std::process::Command::new("/bin/bash");
    prepared.args(["--noprofile","--norc","-c","exec \"$SHELL\" --posix -il"]).env("ENV","/s/bashrc").env("PATH","/s/bin:/usr/bin").env_remove("TMUX");
    let shell=launch(&prepared);
    assert_eq!(shell.0,["env","-u","TMUX","/bin/bash","--noprofile","--norc","-c","exec \"$SHELL\" --posix -il"].map(str::to_owned),"what the shell removes, then the shell");
    let request=api::command::Mux::Create(api::MuxCreateParams{parent:7,axis:Some(api::MuxAxis::COLUMNS),..Default::default()});
    let Plan::Create{command,env,..}=plan(&request,&Model::new(),&Herdr::default(),&config,&[],Some(&shell)).unwrap() else{panic!("not a create")};
    assert_eq!(command,Some(shell.0.clone()));
    assert_eq!((env.get("ENV").map(String::as_str),env.get("PATH").map(String::as_str),env.get("HOME").map(String::as_str)),(Some("/s/bashrc"),Some("/s/bin:/usr/bin"),Some("/h")),
        "the shell's environment over the pane's");
    // The app's own command runs as it asked, never inside the login shell.
    let request=api::command::Mux::Create(api::MuxCreateParams{parent:7,command:Some("make".into()),..Default::default()});
    let Plan::Create{command,env,..}=plan(&request,&Model::new(),&Herdr::default(),&config,&[],Some(&shell)).unwrap() else{panic!("not a create")};
    assert_eq!((command,env.contains_key("ENV")),(Some(vec!["/bin/sh".into(),"-lc".into(),"make".into()]),false));
}
