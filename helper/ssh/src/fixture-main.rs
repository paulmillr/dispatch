//! The simulator's test-only readback relay: `mobile-ssh-fixture relay ROOT`, the private sshd's ForceCommand of a
//! --readback-relay fixture (scripts/mobile-live-fixture.py). Its password login server went with russh in 2ac22723
//! (test/password-ssh-fixture now); the relay never used russh.
use std::{path::PathBuf, sync::Arc};

fn main() {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    assert!(arguments.len() == 2 && arguments[0] == "relay", "mobile-ssh-fixture relay ROOT");
    relay(PathBuf::from(&arguments[1])).unwrap();
}


/// A fixture relay, never a protocol peer: observe real envelopes and forward their original bytes.
/// The acknowledged model result cannot reach the app until the real registry is unavailable.
fn relay(root: PathBuf) -> std::io::Result<()> {
    use messages::api::{Call, Envelope, Outcome, commands};
    use std::{collections::BTreeSet, io::{BufRead, BufReader, Write}, process::{Command, Stdio}, sync::{Condvar, Mutex}};
    let command = std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    let framed = command.contains("DISPATCH_START") && command.contains("local");
    if !framed {
        use std::os::unix::process::CommandExt;
        return Err(Command::new("/bin/sh").args(["-c", &command]).exec());
    }
    // A broken client or gate must not leave the fixture helper behind.
    struct RelayChild(std::process::Child);
    impl Drop for RelayChild {
        fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
    }
    let mut child = RelayChild(Command::new("/bin/sh").args(["-c", &command])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
    let mut input = child.0.stdin.take().unwrap();
    let mut output = BufReader::new(child.0.stdout.take().unwrap());
    let models = Arc::new(Mutex::new(BTreeSet::new()));
    let greeted = Arc::new((Mutex::new(false), Condvar::new()));
    let (seen, ready) = (models.clone(), greeted.clone());
    std::thread::spawn(move || -> std::io::Result<()> {
        let (state, changed) = &*ready;
        drop(changed.wait_while(state.lock().unwrap(), |ready| !*ready).unwrap());
        let mut source = std::io::stdin().lock();
        while let Some((bytes, envelope)) = relay_frame(&mut source)? {
            if let Envelope::Call(call) = envelope {
                if (call.part, call.command) == (commands::ChatModel::PART, commands::ChatModel::ID) {
                    seen.lock().unwrap().insert((call.route, call.call));
                }
            }
            input.write_all(&bytes)?;
            input.flush()?;
        }
        Ok(())
    });
    let mut target = std::io::stdout().lock();
    loop {
        let mut line = Vec::new();
        if output.read_until(b'\n', &mut line)? == 0 { return Err(std::io::ErrorKind::UnexpectedEof.into()); }
        target.write_all(&line)?;
        target.flush()?;
        if line == b"DISPATCH_START\n" { break; }
    }
    {
        let (state, changed) = &*greeted;
        *state.lock().unwrap() = true;
        changed.notify_one();
    }
    while let Some((bytes, envelope)) = relay_frame(&mut output)? {
        if let Envelope::Result(result) = envelope {
            let model = models.lock().unwrap().remove(&(result.route, result.call));
            if model && matches!(result.outcome, Outcome::Ok(_)) && root.join("readback-armed").exists() {
                let registry = root.join("home/.claude/sessions");
                let mut files = std::fs::read_dir(&registry)?.collect::<std::io::Result<Vec<_>>>()?
                    .into_iter().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|e| e == "json"));
                let directory = files.next().ok_or(std::io::ErrorKind::NotFound)?;
                if files.next().is_some() { return Err(std::io::Error::other("ambiguous native registry")); }
                let held = root.join("readback-registration");
                let saved = root.join("readback-registry.json");
                // Withhold the real registration file, never alter its contents or supply a replacement.
                std::fs::write(&saved, format!("{{\"path\":{:?},\"held\":{:?}}}", directory.to_string_lossy(), held.to_string_lossy()))?;
                std::fs::rename(&directory, &held)?;
                let error = std::fs::File::open(&directory).err().ok_or_else(|| std::io::Error::other("registry was not withheld"))?;
                if error.kind() != std::io::ErrorKind::NotFound { return Err(error); }
                std::fs::write(root.join("readback-denied"), format!("model call {} succeeded; registry denied before forwarding", result.call))?;
                std::fs::remove_file(root.join("readback-armed"))?;
            }
        }
        target.write_all(&bytes)?;
        target.flush()?;
    }
    let status = child.0.wait()?;
    if status.success() { Ok(()) } else { Err(std::io::Error::other(format!("relay child: {status}"))) }
}

/// Read one length-prefixed envelope using the protocol cursor, keeping the exact original bytes to forward.
fn relay_frame(source: &mut impl std::io::Read) -> std::io::Result<Option<(Vec<u8>, messages::api::Envelope)>> {
    use std::io::{Error, ErrorKind};
    let mut first = [0];
    if source.read(&mut first)? == 0 { return Ok(None); }
    let mut bytes = vec![first[0]];
    if first[0] >= 0x80 {
        bytes.resize(2 + usize::from(first[0] >> 4 & 7), 0);
        source.read_exact(&mut bytes[1..])?;
    }
    let size = messages::wire::Cursor::new(&bytes).varint()
        .filter(|size| *size <= helper::surface::LIMIT).ok_or(ErrorKind::InvalidData)? as usize;
    let start = bytes.len();
    bytes.resize(start + size, 0);
    source.read_exact(&mut bytes[start..])?;
    let envelope = messages::api::Envelope::decode(&bytes[start..]).ok_or_else(|| Error::from(ErrorKind::InvalidData))?;
    Ok(Some((bytes, envelope)))
}
