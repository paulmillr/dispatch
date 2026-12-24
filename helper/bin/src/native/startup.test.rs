use super::*;

/// A private folder that cannot be made names itself in the error: a fixture's missing DISPATCH_TEST_ROOT showed only
/// 'No such file or directory (os error 2)' on every native create.
#[test]
fn a_folder_that_cannot_be_made_names_its_path() {
    let missing = std::env::temp_dir().join(format!("dispatch-startup-{}", std::process::id())).join("absent/.dispatch");
    let error = mkdir(&missing).unwrap_err();
    assert_eq!((error.kind(), error.to_string()), (io::ErrorKind::NotFound, format!("{}: No such file or directory (os error 2)", missing.display())));
}

/// The account sent on ssh.host uses a queried login shell's HOME, not passwd HOME or the helper's inherited HOME.
#[test]
fn host_account_keeps_passwd_home_and_carries_the_login_shells_distinct_home() {
    let helper=crate::parts::helper::Helper::fixture(false);
    let passwd=helper.host_facts().unwrap().account.unwrap().home;
    helper.native().borrow().startup.searched("/usr/bin".into(),Some("/data/login-home".into()));
    let host=helper.host_facts().unwrap();
    let decoded=messages::api::SshHost::decode(&host.encoded()).unwrap();
    let account=decoded.account.unwrap();
    assert_eq!((account.home,account.login_home),(passwd,Some("/data/login-home".into())));
}
