use super::*;

// Model the live identities returned by process::identity after the same-account Unix credential check.
fn verify(executable:&str,args:&[&str])->io::Result<()> {
    let tui=SshProcess{pid:42,executable:"/usr/bin/codex".into(),..Default::default()};
    let peer=SshProcess{pid:43,executable:executable.into(),..Default::default()};
    verify_peer(&tui,&peer,|pid|Ok(if pid==tui.pid{tui.clone()}else{peer.clone()}),|_|{
        Ok(std::iter::once(executable).chain(args.iter().copied()).map(str::to_owned).collect())
    })
}

const MANAGED:&str="/home/test/.codex/packages/app-server-daemon/releases/example/bin/codex";

#[test]
fn a_same_account_managed_app_server_can_use_a_different_codex_image() {
    verify(MANAGED,&["app-server","--listen","unix:///control.sock"]).unwrap();
}

#[test]
fn unrelated_images_and_non_server_codex_commands_are_not_managed_peers() {
    for (exe,args) in [("/usr/bin/other",["app-server","--listen"]),(MANAGED,["exec","app-server"])] {
        assert_eq!(verify(exe,&args).unwrap_err().kind(),io::ErrorKind::PermissionDenied);
    }
}
