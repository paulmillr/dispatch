//! Environment belongs to the new pane/session, never the long-lived server's global environment.
use std::{ffi::{OsStr,OsString},process::Command};

pub(crate) fn arguments(command:&mut Command,args:&[OsString],environment:&[(String,String)]) {
    // Only inspect tmux's global options. Command arguments (including an explicit shell command) remain opaque.
    let (mut at,mut control)=(0,false);
    while let Some(arg)=args.get(at).and_then(|arg|arg.to_str()) {
        if arg=="--" {at+=1;break}
        if !arg.starts_with('-')||arg=="-" {break}
        let takes=matches!(arg,"-c"|"-f"|"-L"|"-S"|"-T");
        control|=!takes&&arg.contains('C');
        at+=if takes{2}else{1};
    }
    let creates=args.get(at).is_none_or(|arg|matches!(arg.to_str(),Some("new-session"|"new"|"new-window"|"neww"|"split-window"|"splitw")));
    if !creates||environment.is_empty(){command.args(args);return}
    // A plain server or session typed outside tmux is not this helper's: its panes do not descend from the helper, which
    // cannot verify (and so resets) a launcher there. Its agents run as plain programs, as in 0.1.9
    // (docs/integrations.md, New tmux windows and panes).
    // Control mode (-CC) adopts the panes, and tmux's own panes are the helper's, so both keep the endpoint.
    let plain=!control&&std::env::var_os("TMUX").is_none();
    let blank=|name:&str|plain&&[crate::hooks::ENDPOINT,crate::hooks::CAPABILITY].contains(&name);
    command.args(&args[..at.min(args.len())]);
    command.arg(args.get(at).map(OsString::as_os_str).unwrap_or(OsStr::new("new-session")));
    for (name,value) in environment {command.arg("-e").arg(format!("{name}={}",if blank(name){""}else{value}));}
    command.args(args.get(at+1..).unwrap_or_default());
}
