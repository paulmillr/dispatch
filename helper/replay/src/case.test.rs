use super::*;
use helper::record::{Pass,Recorder};

#[test]
fn case_reads_every_observed_pass_and_whole_output() {
    let source = crate::test_capture::surface();
    let mut reader = captures::Reader::new(&source[..],1 << 20).unwrap();
    let (mut input,mut output) = (Vec::new(),Vec::new());
    for _ in 0.. {
        let Some(row) = reader.next().unwrap() else { break };
        match row.event {
            Event::Read(mut bytes,_) => input.extend(helper::surface::envelopes(&mut bytes).unwrap()),
            Event::Write(mut bytes,_) => output.extend(helper::surface::envelopes(&mut bytes).unwrap()),
            _=>{},
        }
    }
    let pass = Pass { now:0,stop:false,restart:false,closing:None,ready:Vec::new(),room:[1200;5],busy:Vec::new(),rto:None,link:None,linked:Vec::new(),failed:None,authorized_restart:false,authorized_at:None };
    let mut recorder = Recorder::new(Vec::new(),Peer::App,b"helper-%p.rpl.zst").unwrap();
    recorder.push(&pass,&input,&output).unwrap();
    // A step that failed is still its pass: what came, and the error that ended serving (no output went out).
    let failed = Pass { now:1,failed:Some("Broken pipe (os error 32)".into()),..pass.clone() };
    recorder.push(&failed,&input,&[]).unwrap();
    let stop = Pass { stop:true,now:2,..pass.clone() };
    recorder.push(&stop,&[],&[]).unwrap();
    let bytes = recorder.finish().unwrap();
    let case = Capture::read(&bytes[..]).unwrap();
    let actual = case.steps.iter().map(|step|(step.pass.clone(),step.input.clone(),step.output.iter().map(|r|r.entry.clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
    let expected = output.iter().map(|e|crate::oracle::frame("app",0,false,e)).collect::<Vec<_>>();
    assert_eq!((case.peer,actual),(Peer::App,vec![(pass,input.clone(),expected),(failed,input,vec![]),(stop,vec![],vec![])]));
}

/// What a reactor's parts kept on its tape comes back with its capture (a records stream per section, after the pass
/// that drained it), and the files part replays from it alone: the same bytes, no file of its own beside it.
#[test]
fn a_reactors_tape_travels_in_its_capture() {
    use helper::parts::files::source::Io;
    let root = std::env::temp_dir().join(format!("replay-tape-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let (path, expected) = (root.join("source"), crate::test_capture::surface());
    std::fs::write(&path, &expected).unwrap();
    let read = |io: &dyn Io| {
        let file = io.open(("test/case",0),&path).unwrap();
        let mut bytes = vec![0; expected.len()];
        let count = state::Source::read_at(&*file, &mut bytes, 0).unwrap();
        bytes.truncate(count);
        bytes
    };
    let mut recorder = Recorder::new(Vec::new(),Peer::App,b"helper-%p.rpl.zst").unwrap();
    let io = crate::source::Files::record(recorder.tape.clone());
    io.clock(0);
    let live = read(&io);
    let pass = Pass { now:0,stop:false,restart:false,closing:None,ready:Vec::new(),room:[1200;5],busy:Vec::new(),rto:None,link:None,linked:Vec::new(),failed:None,authorized_restart:false,authorized_at:None };
    recorder.push(&pass,&[],&[]).unwrap();
    recorder.push(&Pass { stop:true,now:1,..pass.clone() },&[],&[]).unwrap();
    io.finish().unwrap();
    let case = Capture::read(&recorder.finish().unwrap()[..]).unwrap();
    std::fs::remove_file(&path).unwrap();
    let replay = crate::source::Files::replay(case.tape.iter().map(|(_, row)| row.clone()).collect(), &root.join("spool"), false).unwrap();
    replay.clock(0);
    let replayed = read(&replay);
    replay.finish().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let rows: Vec<_> = case.tape.iter().map(|(pass, row)| (*pass, row.section.as_str(), row.op.as_str())).collect();
    assert_eq!((live, replayed, rows), (expected.to_vec(), expected.to_vec(), vec![(0, "file/bind", "contract"), (0, "file/bind/test/case/0", "open"), (0, "file/0", "open"), (0, "file/0", "read.at"), (0, "file/0", "close")]));
}

/// Every reactor capture under fixtures/reactor (real recorded helpers, copied unchanged; fixtures/reactor/README.md)
/// replays: the same output at every recorded pass, through its recorded stop; or, with `<capture>.error` beside it,
/// ends with exactly that error (what it recorded cannot replay, and replay says so instead of panicking).

/// A real linked helper has no native/account startup input. Its parent parts still consume their SSH I/O and
/// compare every output: selecting that build must not turn replay into just accepting the recorded answers.


/// Linked helpers share an app process, but the file cache stream belongs to each helper's own recorded I/O.

/// Inspection consumes the raw file/seed input fact, never the command frame's masked material or a saved answer.
#[cfg(all(feature = "parent", not(feature = "local")))]
#[test]
fn key_inspection_derives_its_answer_from_recorded_input() {
    use messages::api::{self, SshKeyMaterial as Material, SshKeySource as Source, Outcome};
    let inspect = |tape: helper::tape::Tape, params: &api::SshKeyParams| {
        let mut factory = helper::parts::factory(ssh::provider(), Peer::App,
            std::sync::Arc::new(helper::parts::files::source::Native::default()), tape).unwrap();
        let mut part = factory().unwrap().into_iter().find(|part| part.id() == commands::SshKey::PART).unwrap();
        let mut out = helper::surface::Out::default();
        part.call(1, commands::SshKey::ID, &params.encoded(), 0, &mut out);
        let [Envelope::Result(result)] = &out.envelopes[..] else { panic!("{:?}", out.envelopes) };
        result.outcome.clone()
    };
    for material in [Material::Ed25519(api::SshKeyMaterialEd25519 { seed: vec![2; 32] }),
                     Material::Openssh(api::SshKeyMaterialOpenssh { file: include_bytes!("../../../test/keys/dispatch-test-key").to_vec(), passphrase: None })] {
        let params = api::SshKeyParams { source: Source::Material(api::SshKeySourceMaterial { key: material }), comment: None };
        let tape = helper::tape::Tape::record();
        let live = inspect(tape.clone(), &params);
        assert!(matches!(&live, Outcome::Ok(_)));
        let rows = tape.take();
        assert_eq!(rows.iter().filter(|r| r.section.starts_with("ssh/key")).map(|r| (r.section.as_str(), r.op.as_str())).collect::<Vec<_>>(),
                   vec![("ssh/key/input", "read"), ("ssh/key", "inspect")]);
        for row in &rows { captures::records::validate(&row.section, &row.op, &row.args, &row.output, row.error.is_some()).unwrap(); }
        let masked = api::SshKeyParams::decode(&captures::public_value("ssh_key_params", &params.encoded()).unwrap()).unwrap();
        let replay = helper::tape::Tape::replay(rows.iter().cloned().map(|r| (0, r)).collect());
        assert_eq!(inspect(replay.clone(), &masked), live);
        replay.finish().unwrap();
        let missing = helper::tape::Tape::replay(rows.iter().filter(|r| r.section != "ssh/key/input").cloned().map(|r| (0, r)).collect());
        assert!(matches!(inspect(missing, &masked), Outcome::Error(error) if error.contains("ssh/key/input")));
        let mut changed = rows.clone();
        let invalid = api::SshKeyParams { source: Source::Material(api::SshKeySourceMaterial { key: Material::Ed25519(api::SshKeyMaterialEd25519 { seed: Vec::new() }) }), comment: None };
        changed.iter_mut().find(|row| row.section == "ssh/key/input").unwrap().output = messages::value::bytes(&invalid.encoded()).encoded();
        let changed = helper::tape::Tape::replay(changed.into_iter().map(|r| (0, r)).collect());
        assert!(matches!(inspect(changed, &masked), Outcome::Error(_)), "inspection must run on the recorded raw input");
    }
}

/// A host helper whose link was taken over with SSH discovery's authorization starts its parts again (the grant
/// ceiling with them) on that pass, and its capture says so: the replay starts them again at the same pass and
/// replays identically. The same capture without the mark (as made before the field) is not this helper's run.
#[test]
fn an_authorized_takeover_replays_identically() {
    use messages::api::{EnvelopeCall, PermissionGrant, permission_capability_names as cap};
    let set = |call: u64, capabilities: &[&str]| Envelope::Call(EnvelopeCall { route: 0, call, part: commands::PermissionSet::PART,
        command: commands::PermissionSet::ID, params: PermissionGrant { capabilities: capabilities.iter().map(|c| (*c).into()).collect() }.encoded() });
    let record = |authorized_mark: bool| {
        let mut recorder = Recorder::new(Vec::new(), Peer::Ssh, b"helper-%p.rpl.zst").unwrap();
        let io = crate::source::Files::record(recorder.tape.clone());
        let mut factory = helper::parts::factory(helper::ssh::Provider::default(), Peer::Ssh, std::sync::Arc::new(io.clone()), recorder.tape.clone()).unwrap();
        let mut reactor = Reactor::new(factory().unwrap(), Peer::Ssh);
        let pass = Pass { now:0,stop:false,restart:false,closing:None,ready:Vec::new(),room:[1200;5],busy:Vec::new(),rto:None,link:None,linked:Vec::new(),failed:None,authorized_restart:false,authorized_at:None };
        let mut outputs = Vec::new();
        // The first grant sets the ceiling; after the takeover the wider one is taken whole (live: surface.rs `pass`).
        for (now, input, authorized) in [(0, vec![set(1, &[cap::CANCEL])], false), (1, vec![set(2, &[cap::CANCEL, cap::EVENTS])], true)] {
            if authorized { reactor.restarted(None); }
            let ready = vec![(false, false); reactor.descriptors().len()];
            let output = reactor.step(now, input.clone(), &ready, |_| 1200).unwrap();
            recorder.push(&Pass { now, restart:authorized, authorized_restart:authorized && authorized_mark, ready, ..pass.clone() }, &input, &output).unwrap();
            outputs.push(output);
        }
        // Its end, as the surface closes it (surface.rs `serve`): close passes until the parts are done, then the stop.
        let mut now = 2;
        for first in [true].into_iter().chain(std::iter::repeat(false)) {
            let ready = if first { Vec::new() } else { vec![(false, false); reactor.descriptors().len()] };
            let (done, output) = reactor.close(helper::parts::Close::End, now, &ready).unwrap();
            recorder.push(&Pass { now, closing:Some(helper::parts::Close::End), ready, ..pass.clone() }, &[], &output).unwrap();
            now += 1;
            if done { break }
            assert!(now < 2_000, "the reactor's close did not finish");
            helper::io::wait(&[], Some(5));
        }
        recorder.push(&Pass { stop:true, now, ..pass.clone() }, &[], &[]).unwrap();
        io.finish().unwrap();
        (recorder.finish().unwrap(), outputs)
    };
    let scratch = std::env::temp_dir().join(format!("replay-takeover-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let (marked, outputs) = record(true);
    let (_, without) = record(false);
    assert_eq!(outputs, without, "the live run is the same either way; only its capture differs");
    let replayed = replay(Capture::read(&marked[..]).unwrap(), None, &scratch.join("marked"));
    let (unmarked, _) = record(false);
    let unmarked = replay(Capture::read(&unmarked[..]).unwrap(), None, &scratch.join("unmarked"));
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(replayed.is_ok(), "{replayed:?}");
    assert!(unmarked.is_err(), "a capture that does not say its parts started again cannot replay this run");
}
