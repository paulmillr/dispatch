//! A process started in its parent's environment, as the capture keeps it.
use super::*;

/// The capture names the parent's executable on every system, so a recording made on one system replays on another;
/// the child runs that executable (Linux starts the parent's own image under that name).
#[test]
fn an_inherited_start_is_recorded_with_the_parents_executable() {
    let mut parent=Command::new("sleep").arg("30").spawn().unwrap();
    let process=crate::process::spawned(parent.id());
    let tape=Tape::record();
    let mut command=Command::new(&process.executable);command.arg("30");
    let mut channel=Channel::inherit(command,process.clone(),&["PATH"],tape.clone(),"test/channel".into()).unwrap();
    let child=crate::process::snapshot(channel.pid.unwrap()).unwrap().process.executable;
    channel.begin_close().unwrap();
    for _ in 0..1000 {if channel.finished().unwrap(){break}std::thread::sleep(std::time::Duration::from_millis(5));}
    channel.end().unwrap();parent.kill().unwrap();parent.wait().unwrap();
    let start=tape.take().into_iter().find(|row|row.section=="test/channel"&&row.op=="start").unwrap();
    let args=value::read(&start.args).unwrap();
    let program=value::view(&args).get("program").and_then(value::View::bytes).map(<[u8]>::to_vec);
    assert_eq!((program,child),(Some(process.executable.clone().into_bytes()),process.executable));
}

/// A listener below a HOME past sun_path is still reached by the process it is for (a herdr controller, told its
/// relay's address): by the listener's descriptor of its directory. A replay tells the address recorded.
#[cfg(target_os = "linux")]
#[test]
fn a_listener_past_sun_path_has_an_address_that_reaches_it() {
    let root=std::env::temp_dir().join(format!("listener-{}",std::process::id()));
    let directory=root.join("d".repeat(60)).join("e".repeat(60));
    std::fs::create_dir_all(&directory).unwrap();
    let path=directory.join("0123456789abcdef");
    let tape=Tape::record();
    let mut listener=listener::Listener::bind(path.clone(),tape.clone(),"test/listener".into()).unwrap();
    let address=listener.address().to_owned();
    let reached=std::os::unix::net::UnixStream::connect(&address).is_ok();
    listener.close().unwrap();
    let replayed=listener::Listener::bind(path.clone(),Tape::replay(tape.take().into_iter().map(|row|(0,row)).collect()),"test/listener".into()).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!((address.as_os_str().len()<108,reached,replayed.address()),(true,true,address.as_path()),"{}",address.display());
}
