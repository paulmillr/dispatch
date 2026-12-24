use super::*;
use std::{collections::BTreeMap,path::Path};

/// Herdr's initial workspace is a pane the helper creates like any other: its root pane gets the app's integration
/// (Native::environment) beneath the Herdr context, as Config::pane gives every pane the helper creates in Herdr (the
/// context's own names win: upstream client.rs `capability` carried only Dispatch names into Herdr panes). Herdr is
/// not installed here: the request is the bytes upstream's startup wrote (opening.rs `Initial`), whole.
#[test]
fn the_initial_workspace_gets_the_app_environment_beneath_the_herdr_context() {
    let context=[("HOME","/h"),("PATH","/usr/bin:/bin"),("DISPATCH_TEST_ROOT","/r")].map(|(k,v)|(k.to_owned(),v.to_owned())).into_iter().collect::<BTreeMap<_,_>>();
    let config=Config::new("/bin/herdr".into(),"/w".into(),context,Path::new("/h"),None).unwrap();
    let app=[("DISPATCH_HELPER_EXECUTABLE","/app/dispatch-helper"),("PATH","/app/bin:/usr/bin:/bin"),("DISPATCH_TEST_ROOT","/r")].map(|(k,v)|(k.to_owned(),v.to_owned()));
    let text=|stage|String::from_utf8(request(stage,&config,&app)).unwrap();
    assert_eq!((text(0),text(1),text(2)),(
        "{\"id\":\"initial:0\",\"method\":\"session.snapshot\",\"params\":{}}\n".to_owned(),
        "{\"id\":\"initial:1\",\"method\":\"workspace.create\",\"params\":{\"cwd\":\"/w\",\"focus\":true,\"env\":{\"DISPATCH_HELPER_EXECUTABLE\":\"/app/dispatch-helper\",\"DISPATCH_TEST_ROOT\":\"/r\",\"HOME\":\"/h\",\"PATH\":\"/usr/bin:/bin\"}}}\n".to_owned(),
        "{\"id\":\"initial:2\",\"method\":\"session.snapshot\",\"params\":{}}\n".to_owned()));
}
