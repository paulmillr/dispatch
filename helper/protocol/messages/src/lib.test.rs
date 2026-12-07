use super::*;
include!("../fixtures/layout.rs");


/// The replay check's comparison (`schema::Schema::same`) of a recorded `$ty` (`$name` in the definitions) with an
/// actual one.
macro_rules! same {
    ($ty:ident, $name:literal, $recorded:expr, $actual:expr) => {
        SCHEMA.same(SCHEMA.form($name).unwrap(), $recorded, $actual, |b| $ty::decode(b).map(|v| v.encoded()))
    };
}

/// Images and glyphs share the same per-pane acceptance/budget record and independent value identities.
#[test]
fn asset_policies() {
    for accept in [false,true] {
        for budget in [0,u64::MAX] {
            let policy=ImagePolicy { accept,budget };
            for (id,value) in [(4,ValueData::Images(policy.clone())),(24,ValueData::Glyphs(policy.clone()))] {
                let mut data=Vec::new(); value.write(&mut data);
                assert_eq!((value.id(),ValueData::read(id,&data),data.clone()),(id,Some(value),policy.encoded()));
                let frame=Frame::ViewerValue(ValueHeader { id,object:9,version:8 },ViewerValue { data,..Default::default() });
                let mut bytes=Vec::new(); frame.write(&mut bytes);
                assert_eq!(frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),[frame]);
            }
        }
    }
}

/// Limits count encoded bytes, including optional fields and each member of a list.
#[test]
fn field_limits() {
    for n in [0, 1, 4096, 4097] {
        let value=FilesWriteParams { path:Some(vec![255;n]),..Default::default() };
        let bytes=value.encoded();
        let expected=(n<=4096).then_some(value);
        assert_eq!(FilesWriteParams::decode(&bytes),expected);
        let value=FilesPackParams { paths:Some(vec![b"/".to_vec(),vec![255;n]]),..Default::default() };
        let bytes=value.encoded();
        let expected=(n<=4096).then_some(value);
        assert_eq!(FilesPackParams::decode(&bytes),expected);
    }
    for name in [Vec::new(),vec![255],vec![255;255],vec![255;256]] {
        let value=Entry { name,..Default::default() };
        let bytes=value.encoded();
        let expected=(value.name.len()<=255).then_some(value);
        assert_eq!(Entry::decode(&bytes),expected);
    }
    for directory in [None,Some(Vec::new()),Some(vec![255;4096]),Some(vec![255;4097])] {
        let value=Session { directory,..Default::default() };
        let bytes=value.encoded();
        let expected=value.directory.as_ref().is_none_or(|p|p.len()<=4096).then_some(value);
        assert_eq!(Session::decode(&bytes),expected);
    }
    for n in [0,32,33] {
        let value=Blob { hash:vec![0;n],length:0 };
        let bytes=value.encoded();
        let expected=(n<=32).then_some(value);
        assert_eq!(Blob::decode(&bytes),expected);
    }
    for n in [0,1<<20,(1<<20)+1] {
        let value=FileReadResult { content:FileContent::Inline(vec![0;n]),..Default::default() };
        let bytes=value.encoded();
        let expected=(n<=1<<20).then_some(value);
        assert_eq!(FileReadResult::decode(&bytes),expected);
    }
}

/// Producer parser cutoffs are local policies; free-form wire fields use the declared inline ceiling.
#[test]
fn inline_limits() {
    for n in [1<<20,(1<<20)+1] {
        let text="x".repeat(n);
        let value=StatusRecord { id:text.clone(),app:text.clone(),title:text.clone(),message:text,..Default::default() };
        let bytes=value.encoded();
        let expected=(n<=1<<20).then_some(value);
        assert_eq!(StatusRecord::decode(&bytes),expected);
    }
}

/// The same capacity covers all outstanding staged data; method marks only derive its size.
#[test]
fn staging_limits() {
    let write=FilesWriteParams { plugin:Some("p".repeat(1<<20)),path:Some(vec![255;4096]),bytes:Some(vec![0;8<<20]),mode:Some(u64::MAX),replace:Some(true),parent:Some(FileIdentity { device:u64::MAX,inode:u64::MAX }),replaced:Some(FileIdentity { device:u64::MAX,inode:u64::MAX }) };
    let unpack=FilesUnpackWriteParams { plugin:Some("p".repeat(1<<20)),transfer:Some("t".repeat(1<<20)),bytes:Some(vec![0;8<<20]) };
    let largest=write.encoded().len().max(unpack.encoded().len()) as u64;
    assert_eq!((CALL_BODY_LIMIT,CALL_BODY_ENVELOPE,STAGING_LIMIT),(8<<20,largest-(8<<20),largest));
    for n in [8<<20,(8<<20)+1] {
        let value=FilesWriteParams { bytes:Some(vec![0;n]),..Default::default() };
        let bytes=value.encoded();
        let expected=(n<=8<<20).then_some(value);
        assert_eq!(FilesWriteParams::decode(&bytes),expected);
    }
}

/// Source binding is the first recorded PNG in term/fixtures/kitty.stream; extraction/pins in README.
#[test]
fn canvases() {
    let image=Blob { hash:vec![3,130,28,189,187,134,77,195,98,134,27,159,235,18,29,243,87,250,36,85,192,166,11,22,234,77,214,199,148,35,233,255],length:1647 };
    let source=Canvas { width:32,height:32,op:CanvasOp::Source(CanvasOpSource { blob:image,format:ImageFormat::PNG,zlib:false }) };
    let fill=Canvas { width:64,height:64,op:CanvasOp::Fill(CanvasOpFill { color:0 }) };
    let binding=|value:&Canvas| { let bytes=value.encoded(); Blob { hash:sha256::hash(&bytes).to_vec(),length:bytes.len() as u64 } };
    let mut expected=vec![source.clone(),fill.clone()];
    for destination in [None,Some(binding(&fill))] {
        expected.push(Canvas { width:64,height:64,op:CanvasOp::Compose(CanvasOpCompose { destination,
            source:binding(&source),crop:Crop { x:0,y:0,width:32,height:32 },x:17,y:23,overwrite:false }) });
    }
    let bytes=expected.iter().map(|value|value.encoded()).collect::<Vec<_>>();
    let owned=bytes.iter().map(|data|Canvas::decode(data).unwrap()).collect::<Vec<_>>();
    assert_eq!(owned,expected);
}

/// Complete installation observations preserve independent root/binding facts and rootless errors atomically.
#[test]
fn installations() {
    let binding=|pid:u32| Binding { session:format!("session-{pid}"),transcript:None,pid,start:vec![1,u64::from(pid)],executable:"agent".into() };
    let owners=vec![InstallationBinding { terminal:11,binding:binding(11),restart:false,status:InstallStatus::READY },
        InstallationBinding { terminal:12,binding:binding(12),restart:true,status:InstallStatus::RESTART }];
    let root=InstallationState { launch:7,root:b"/hooks/link/../shared".to_vec(),installed:true,optional:false,
        reload:Some("reload required".into()),trust:None,bindings:owners.clone() };
    let audit=InstallationState { launch:8,root:[b"/hooks/".as_slice(),&[255]].concat(),installed:false,optional:true,
        reload:None,trust:Some("checked".into()),bindings:vec![] };
    let partial=InstallationValue { states:vec![InstallationState { bindings:vec![owners[1].clone()],..root.clone() }],failures:vec![
        InstallationFailure { launch:7,subject:InstallationSubject::Binding(InstallationSubjectBinding { terminal:11,binding:binding(11) }),
            error:Error { code:ErrorCode::ENVIRONMENT,message:"binding root unavailable".into(),other:None } },
        InstallationFailure { launch:8,subject:InstallationSubject::Root(InstallationSubjectRoot { root:audit.root.clone() }),
            error:Error { code:ErrorCode::IO_FAILURE,message:"root audit failed".into(),other:None } },
        InstallationFailure { launch:9,subject:InstallationSubject::Launch,
            error:Error { code:ErrorCode::OTHER,message:"launch capture failed".into(),other:Some("native-capture".into()) } },
    ] };
    let snapshots=vec![InstallationValue::default(),InstallationValue { states:vec![audit.clone()],failures:vec![] },
        InstallationValue { states:vec![root.clone(),audit.clone()],failures:vec![] },partial,
        InstallationValue { states:vec![root,audit],failures:vec![] }];
    let mut expected=Vec::new();
    for (at,snapshot) in snapshots.into_iter().enumerate() {
        assert_eq!(InstallationValue::decode(&snapshot.encoded()),Some(snapshot.clone()));
        let value=ValueData::Installations(snapshot); let mut data=Vec::new(); value.write(&mut data);
        assert_eq!((value.id(),ValueData::read(23,&data)),(23,Some(value)));
        let header=ValueHeader { id:23,object:0,version:at as u64+1 };
        let blob=Blob { hash:sha256::hash(&data).to_vec(),length:data.len() as u64 };
        expected.push(Frame::Value(header.clone(),Value { data,..Default::default() }));
        expected.push(Frame::Value(header,Value { data:vec![],blob:Some(blob) }));
    }
    let mut bytes=Vec::new(); for item in &expected { item.write(&mut bytes); }
    assert_eq!(crate::frames(&bytes).map(|frame|frame.unwrap()).collect::<Vec<_>>(),expected);
}

/// Input history retains successful completion order, including source zero and full stream coordinates.
#[test]
fn input_completions() {
    let log=InputLog { writes:vec![InputWrite { source:0,end:0 },InputWrite { source:0,end:5 },
        InputWrite { source:7,end:8 },InputWrite { source:0,end:10 },InputWrite { source:u64::MAX,end:u64::MAX }] };
    assert_eq!(InputLog::decode(&log.encoded()),Some(log.clone()));
    let item=Frame::InputLog(LogHeader { object:900,kind:LogKind::INPUT,position:0,count:log.writes.len() as u64,..Default::default() },log);
    let mut bytes=Vec::new(); item.write(&mut bytes);
    assert_eq!(crate::frames(&bytes).map(|frame|frame.unwrap()).collect::<Vec<_>>(),vec![item]);
    let ranges=LogRanges { input:Some(Range { floor:7,length:11 }),..Default::default() };
    assert_eq!(LogRanges::decode(&ranges.encoded()),Some(ranges));
}

/// Missing checkpoints are unsupported, whereas a present zero checkpoint is a real captured fact.
#[test]
fn input_checkpoints() {
    let cases=[None,Some(InputCheckpoint { position:0,source:0 }),
        Some(InputCheckpoint { position:11,source:7 }),Some(InputCheckpoint { position:u64::MAX,source:u64::MAX })];
    let mut encodings=std::collections::BTreeSet::new();
    for writes in cases {
        let header=UnitHeader { object:-2,namespace:Namespace::TERM_FRAME,id:9,version:77,input:Some(0),writes,..Default::default() };
        let bytes=header.encoded();
        encodings.insert(bytes.clone());
        assert_eq!(UnitHeader::decode(&bytes),Some(header.clone()));
        let mut old=Vec::new();
        UnitHeader::rewrite(&bytes,|field| { if field.name!="writes" { old.extend(field.bytes.unwrap()); } None }).unwrap();
        assert_eq!(UnitHeader::decode(&old),Some(UnitHeader { writes:None,..header }));
    }
    assert_eq!(encodings.len(),cases.len());
}

/// Borrowed frames expose the same complete channel metadata as their owned form.
#[test]
fn frame_headers() {
    let unit=UnitHeader { object:-2,namespace:Namespace::ROW,id:7,version:11,input:Some(0),..Default::default() };
    let items=vec![Frame::Ping(Ping::default()),Frame::Row(unit.clone(),Line::default()),
        Frame::Unknown { kind:100,header:Header::Unit(unit),body:vec![] },
        Frame::Unknown { kind:150,header:Header::Log(LogHeader { object:2,kind:LogKind::EVENTS,position:5,age:99,..Default::default() }),body:vec![] },
        Frame::Unknown { kind:170,header:Header::Value(ValueHeader { id:999,object:2,version:7 }),body:vec![] },
        Frame::Unknown { kind:185,header:Header::Stream(StreamHeader { object:2,kind:StreamKind::TRANSFER,offset:5,..Default::default() }),body:vec![] },
        Frame::Unknown { kind:194,header:Header::Call(CallHeader { call:1,method:9,..Default::default() }),body:vec![] },
        Frame::Unknown { kind:209,header:Header::Reply(ReplyHeader { call:1,position:2,..Default::default() }),body:vec![] },
        Frame::Unknown { kind:225,header:Header::Slot(SlotHeader { call:1,..Default::default() }),body:vec![] }];
    let mut bytes=Vec::new(); for item in &items { item.write(&mut bytes); }
    let headers:Vec<_>=crate::frames(&bytes).map(|frame|frame.unwrap().header()).collect();
    assert_eq!(headers,items.iter().map(Frame::header).collect::<Vec<_>>());
}

/// Schema-driven rewrites retain unknown metadata, valid prefixes and unedited encodings.
#[test]
fn rewritten_headers() {
    let header=UnitHeader { object:i64::MIN,namespace:Namespace::TERM_FRAME,id:123,version:i64::MAX,
        children:vec![ChildGroup { namespace:Namespace::ROW,ids:vec![IdRun { start:-7,count:3 }],versions:vec![VersionRun { back:2,count:3 }] }],input:Some(0),writes:None };
    let mut suffix=Vec::new(); wire::bytes(&mut suffix,&layout().encoded());
    let bytes=[header.encoded(),suffix.clone()].concat();
    for cut in 0..=bytes.len() {
        let prefix=&bytes[..cut];
        assert_eq!(UnitHeader::rewrite(prefix,|_|None),UnitHeader::decode(prefix).map(|_|prefix.to_vec()));
    }
    let mut version=Vec::new(); wire::varint(&mut version,wire::zigzag(123));
    let changed=UnitHeader { version:123,..header };
    assert_eq!(UnitHeader::rewrite(&bytes,|field|(field.name=="version").then(||version.clone())),Some([changed.encoded(),suffix].concat()));
    assert_eq!(UnitHeader::rewrite(&[],|field|(field.name=="version").then(||version.clone())),None);
}

/// Nested message edits preserve other bodies and refuse incomplete or extra list envelopes.
#[test]
fn rewritten_lists() {
    let mut suffix=Vec::new(); wire::bytes(&mut suffix,&layout().encoded());
    let runs=[IdRun { start:i64::MIN,count:3 },IdRun { start:i64::MAX,count:2 }];
    let mut bodies:Vec<_>=runs.iter().map(|run|[run.encoded(),suffix.clone()].concat()).collect();
    let mut bytes=Vec::new(); wire::list(&mut bytes,&bodies,|out,body|wire::bytes(out,body));
    assert_eq!(wire::map_list(&bytes,|_,_|None),Some(bytes.clone()));
    let mut start=Vec::new(); wire::varint(&mut start,wire::zigzag(123));
    let changed=wire::map_list(&bytes,|at,body|if at==0 { IdRun::rewrite(body,|field|(field.name=="start").then(||start.clone())) } else { None });
    bodies[0]=[IdRun { start:123,count:3 }.encoded(),suffix].concat();
    let mut expected=Vec::new(); wire::list(&mut expected,&bodies,|out,body|wire::bytes(out,body));
    assert_eq!(changed,Some(expected));
    assert_eq!(wire::map_list(&bytes[..bytes.len()-1],|_,_|None),None);
    bytes.extend(runs[0].encoded());
    assert_eq!(wire::map_list(&bytes,|_,_|None),None);
}

/// Complete choices do not imply a declared model or effort default.
#[test]
fn catalog_defaults() {
    let choice=|id:&str| Choice { id:id.into(),label:id.into(),detail:None };
    let mut unique=std::collections::BTreeSet::new();
    for declared in [None,Some("model-a"),Some("model-b")] {
        for effort in [None,Some("low"),Some("high")] {
            let catalog=Catalog { models:vec![
                Model { choice:choice("model-a"),efforts:vec![choice("low"),choice("high")],r#default:effort.map(str::to_owned) },
                Model { choice:choice("model-b"),efforts:vec![choice("low"),choice("high")],r#default:None },
            ],r#default:declared.map(str::to_owned) };
            let bytes=catalog.encoded(); unique.insert(bytes.clone());
            assert_eq!(Catalog::decode(&bytes),Some(catalog.clone()));
            let value=ValueData::Catalog(catalog); let mut data=Vec::new(); value.write(&mut data);
            assert_eq!(ValueData::read(14,&data),Some(value));
            let frame=Frame::Value(ValueHeader { id:14,object:9,version:7 },Value { data,..Default::default() });
            let mut bytes=Vec::new(); frame.write(&mut bytes);
            assert_eq!(frames(&bytes).map(|frame|frame.unwrap()).collect::<Vec<_>>(),[frame]);
        }
    }
    assert_eq!(unique.len(),9);
    let undeclared=Catalog { models:vec![Model { choice:choice("model-a"),efforts:vec![choice("low")],r#default:None }],r#default:None };
    let mut prefix=undeclared.encoded(); prefix.pop();
    let declared=Catalog { r#default:Some("model-a".into()),..undeclared.clone() };
    assert_eq!(Catalog::decode(&prefix),Some(undeclared.clone()));
    assert_eq!(same!(Catalog,"catalog",&prefix,&declared.encoded()),true);
    assert_eq!(same!(Catalog,"catalog",&undeclared.encoded(),&declared.encoded()),false);
}

/// Native node facts preserve unknown, known false/empty and numeric device identity independently.
#[test]
fn node_metadata() {
    let mut unique=[std::collections::BTreeSet::new(),std::collections::BTreeSet::new(),std::collections::BTreeSet::new()];
    for renamed in [None,Some(false),Some(true)] {
        for directory in [None,Some(""),Some("/work")] {
            let directory=directory.map(|p|p.as_bytes().to_vec());
            let session=Session { key:"session".into(),name:"work".into(),active:Some(11),detached:true,renamed,directory:directory.clone(),..Default::default() };
            let window=Window { key:"window".into(),name:"build".into(),active:Some(7),zoomed:true,flags:3,renamed,detached:true,directory:directory.clone(),..Default::default() };
            unique[0].insert(session.encoded()); unique[1].insert(window.encoded());
            assert_eq!(Session::decode(&session.encoded()),Some(session.clone()));
            assert_eq!(Window::decode(&window.encoded()),Some(window.clone()));
            for device in [None,Some(0),Some(u64::MAX)] {
                let pane=Pane { key:"pane".into(),title:"run".into(),command:"sh".into(),directory:directory.clone(),tty:"/dev/pts/7".into(),cols:80,rows:24,flags:5,detached:true,chat:Some(13),activity_ms:Some(-42),renamed,device,..Default::default() };
                unique[2].insert(pane.encoded());
                assert_eq!(Pane::decode(&pane.encoded()),Some(pane.clone()));
                let header=UnitHeader { object:9,namespace:Namespace::NODE,id:7,version:11,..Default::default() };
                for frame in [Frame::Session(header.clone(),session.clone()),Frame::Window(header.clone(),window.clone()),Frame::Pane(header,pane)] {
                    let mut bytes=Vec::new(); frame.write(&mut bytes);
                    assert_eq!(frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),[frame]);
                }
            }
        }
    }
    assert_eq!(unique.map(|values|values.len()),[9,9,27]);
    let unknown=Session::default();
    let mut prefix=unknown.encoded(); prefix.truncate(prefix.len()-2);
    let known=Session { renamed:Some(false),directory:Some(Vec::new()),..Default::default() };
    assert_eq!(Session::decode(&prefix),Some(unknown.clone()));
    assert_eq!(same!(Session,"session",&prefix,&known.encoded()),true);
    assert_eq!(same!(Session,"session",&unknown.encoded(),&known.encoded()),false);
}

/// Large received content uses one original-data reference and a leased local path.
#[test]
fn content() {
    use wire::Method;
    let body=vec![0xa5;(1<<20)+1];
    let blob=Blob { hash:sha256::hash(&body).to_vec(),length:body.len() as u64 };
    let params=BlobsReadParams { route:u64::MAX,blob:blob.clone() };
    let file=CachedFile { path:"/cache/content".into(),lease:u64::MAX };
    assert_eq!(BlobsReadParams::decode(&params.encoded()),Some(params.clone()));
    assert_eq!(methods::BlobsRead::key(&params),None);
    let mut bytes=Vec::new(); methods::BlobsRead::write_result(&file,&mut bytes);
    assert_eq!(methods::BlobsRead::read_result(&bytes),Some(file));
    assert_eq!(METHODS.iter().find(|m|m.id==76).copied(),Some(wire::MethodInfo { id:76,name:"blobs.read",class:"files",subject:None,writes:false,subscription:false,poll:false,body:false,state:false,key:None }));
    for kind in [ReplyKind::RESULT,ReplyKind::ERROR,ReplyKind::OUTPUT] {
        let record=ReplyRecord { kind,output:17,tree:u64::MAX,data:vec![],blob:Some(blob.clone()) };
        assert_eq!(ReplyRecord::decode(&record.encoded()),Some(record));
    }
    let inline=ReplyRecord { data:b"abc".to_vec(),tree:9,..Default::default() };
    let mut old=inline.encoded();
    assert_eq!(old.pop(),Some(0)); // The declared absent optional tail is not in an older inline record.
    assert_eq!(ReplyRecord::decode(&old),Some(inline));
}

/// App records keep typed native inputs and original bodies through the ordinary batch codec.
#[test]
fn app_records() {
    let context = CaptureAppContext { seed:"00000000-0000-0000-0000-000000000000".into(),test:"case".into(),paths:CaptureAppPaths { home:"/home".into(),temporary:"/cache".into(),checkout:"/work".into(),bundle:"/bundle".into(),executable:"/app".into(),resources:"/resources".into() } };
    let events = vec![
        CaptureAppEvent::Open(CaptureAppEventOpen { context }),
        CaptureAppEvent::Begin(CaptureAppEventBegin { ticket:1,mode:CaptureAppMode::OBSERVATION,asking:false,caller:true,request:CaptureAppRequest::FileAttributes(CaptureAppRequestFileAttributes { path:"/socket".into(),selection:CaptureAppAttributesKind::SOCKET }) }),
        CaptureAppEvent::Complete(CaptureAppEventComplete { ticket:1,outcome:CaptureAppOutcome::Result(CaptureAppOutcomeResult { result:CaptureAppResult::FileAttributes(CaptureAppResultFileAttributes { attributes:CaptureAppAttributes::Socket(CaptureAppAttributesSocket { r#type:"socket".into(),uid:u32::MAX }) }) }) }),
        CaptureAppEvent::Begin(CaptureAppEventBegin { ticket:2,mode:CaptureAppMode::OBSERVATION,asking:false,caller:true,request:CaptureAppRequest::Date(CaptureAppRequestDate::default()) }),
        CaptureAppEvent::Complete(CaptureAppEventComplete { ticket:2,outcome:CaptureAppOutcome::Result(CaptureAppOutcomeResult { result:CaptureAppResult::Date(CaptureAppResultDate { seconds:-0.0 }) }) }),
        CaptureAppEvent::Begin(CaptureAppEventBegin { ticket:3,mode:CaptureAppMode::ACTION,asking:false,caller:true,request:CaptureAppRequest::ProcessRun(CaptureAppRequestProcessRun { launch:CaptureAppLaunch::default() }) }),
        CaptureAppEvent::Complete(CaptureAppEventComplete { ticket:3,outcome:CaptureAppOutcome::Cancelled(CaptureAppOutcomeCancelled { error:None }) }),
        CaptureAppEvent::Begin(CaptureAppEventBegin { ticket:4,mode:CaptureAppMode::RESOURCE,asking:false,caller:true,request:CaptureAppRequest::Helper(CaptureAppRequestHelper { launch:CaptureAppLaunch { executable:Some("helper".into()),..Default::default() } }) }),
        CaptureAppEvent::Action(CaptureAppEventAction { ticket:4,channel:CaptureAppChannel::PRIMARY,action:CaptureAppAction::Frames(CaptureAppActionFrames { frames:Frames::from(&[Frame::Got(Got { bytes:u64::MAX })]).unwrap() }) }),
        CaptureAppEvent::Input(CaptureAppEventInput { ticket:4,channel:CaptureAppChannel::PRIMARY,input:CaptureAppInput::Metrics(CaptureAppInputMetrics { route:9,stats:LinkStats::default() }) }),
        CaptureAppEvent::Input(CaptureAppEventInput { ticket:4,channel:CaptureAppChannel::PRIMARY,input:CaptureAppInput::End(CaptureAppInputEnd { error:CaptureAppError { domain:"native".into(),code:i64::MIN,message:"ended".into(),helper:Some(Error::default()) } }) }),
        CaptureAppEvent::Made(CaptureAppEventMade { counts:vec![CaptureAppCount { site:"seed\0site".into(),count:1 }] }),
        CaptureAppEvent::Finish(CaptureAppEventFinish::default()),
    ];
    let records:Vec<_> = events.into_iter().enumerate().map(|(at,event)|CaptureAppRecord { ordinal:at as u64,clock:at as u64,event }).collect();
    let batch = CaptureAppBatch { source:u64::MAX,records:records.clone() };
    let bytes = batch.encoded();
    let back = CaptureAppBatch::decode(&bytes).unwrap();
    assert_eq!(back,batch);
    assert_eq!(back.encoded(),bytes);
    let mut cursor = wire::Cursor::new(&bytes);
    assert_eq!(cursor.varint(),Some(u64::MAX));
    let bodies:Vec<_> = (0..cursor.count().unwrap()).map(|_|cursor.bytes().unwrap().to_vec()).collect();
    assert_eq!(bodies,records.iter().map(|record|record.encoded()).collect::<Vec<_>>());
    assert_eq!(cursor.left(),0);
    let recorded = CaptureAppRecord { event:CaptureAppEvent::Complete(CaptureAppEventComplete { ticket:3,outcome:CaptureAppOutcome::Cancelled(CaptureAppOutcomeCancelled { error:None }) }),..Default::default() };
    let actual = CaptureAppRecord { event:CaptureAppEvent::Complete(CaptureAppEventComplete { ticket:3,outcome:CaptureAppOutcome::Cancelled(CaptureAppOutcomeCancelled { error:Some(CaptureAppError::default()) }) }),..Default::default() };
    assert_eq!(same!(CaptureAppRecord,"capture_app_record",&recorded.encoded(),&actual.encoded()),false);
}

/// Capture service requests are ordered, with no replacement key; prefixes are source-qualified by params.
#[test]
fn app_services() {
    use wire::Method;
    let attach = CaptureAppAttachParams { selection:CaptureAppAttach::Replay(CaptureAppAttachReplay { capture:"capture".into(),source:9,budget:CaptureAppBudget { bytes:1024,records:10 } }) };
    let binding = CaptureAppBinding { source:9,context:CaptureAppContext::default(),next:Some(10),bytes:Some(1024) };
    let batch = CaptureAppBatch { source:9,records:vec![] };
    let source = CaptureAppSource { source:9 };
    let cursor = CaptureAppCursor { source:9,next:10 };
    let prefix = CaptureAppPrefix { next:10 };
    assert_eq!(CaptureAppAttachParams::decode(&attach.encoded()),Some(attach.clone()));
    assert_eq!(CaptureAppBinding::decode(&binding.encoded()),Some(binding));
    assert_eq!(CaptureAppSource::decode(&source.encoded()),Some(source.clone()));
    assert_eq!(CaptureAppCursor::decode(&cursor.encoded()),Some(cursor.clone()));
    assert_eq!(CaptureAppPrefix::decode(&prefix.encoded()),Some(prefix));
    assert_eq!([methods::CapturesAttach::key(&attach),methods::CapturesAppend::key(&batch),methods::CapturesRead::key(&source),methods::CapturesCheckpoint::key(&cursor),methods::CapturesFinish::key(&cursor)],[None,None,None,None,None]);
    let expected:Vec<_> = (71..=75).zip(["captures.attach","captures.append","captures.read","captures.checkpoint","captures.finish"]).map(|(id,name)|wire::MethodInfo { id,name,class:"files",subject:None,writes:false,subscription:false,poll:false,body:false,state:false,key:None }).collect();
    assert_eq!(METHODS.iter().filter(|m|(71..=75).contains(&m.id)).copied().collect::<Vec<_>>(),expected);
    let record = CaptureAppRecord::default();
    let mut bytes=Vec::new(); let id=methods::CapturesRead::write_output(&methods::CapturesReadOutput::Record(record.clone()),&mut bytes);
    assert_eq!((id,methods::CapturesRead::read_output(id,&bytes)),(0,Some(methods::CapturesReadOutput::Record(record))));
}

/// The real forty-pane binary projection exceeds depth32 logically, without nesting wire messages.
#[test]
fn tiling() {
    let value = layout();
    assert_eq!(Tiling::decode(&value.encoded()),Some(value));
}

#[test]
fn window() {
    let value = layout();
    let mut end = 0;
    let ids = value.nodes.iter().filter_map(|node|match node.cell { LayoutCell::Pane(ref p)=>Some(p.pane),_=>None }).map(|pane| {
        let start = pane as i64 - end;
        end = pane as i64 + 1;
        IdRun { start,count:1 }
    }).collect();
    let frame = Frame::Window(UnitHeader { object:9,namespace:Namespace::NODE,id:50,version:11,children:vec![ChildGroup { namespace:Namespace::NODE,ids,versions:vec![VersionRun { back:0,count:40 }] }],input:None,writes:None },Window { key:"@0".into(),name:"fixture".into(),active:Some(4),layout:Some(value),..Default::default() });
    let mut bytes=Vec::new(); frame.write(&mut bytes);
    assert_eq!(crate::frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),[frame]);
}

/// Unknown cell metadata cannot hide the preorder structure of later records.
#[test]
fn preorder() {
    for opaque in [false,true] {
        let mut value=layout();
        if opaque {
            for node in &mut value.nodes {
                if let LayoutCell::Split(split)=&node.cell {
                    node.cell=LayoutCell::Unknown(17,split.encoded());
                }
            }
        }
        let back=Tiling::decode(&value.encoded()).unwrap();
        assert_eq!(back,value);
        let mut pending:Vec<(usize,u32)>=Vec::new();
        let mut parents=Vec::new();
        for (index,node) in back.nodes.iter().enumerate() {
            for _ in 0..back.nodes.len() {
                if pending.last().is_none_or(|(_,n)|*n!=0) { break; }
                pending.pop();
            }
            parents.push(pending.last_mut().map(|(parent,n)| { *n-=1; *parent }));
            if node.children!=0 { pending.push((index,node.children)); }
        }
        let expected=std::iter::once(None).chain((1..79).map(|i|Some(if i%2==1 { i-1 } else { i-2 }))).collect::<Vec<_>>();
        let panes=back.nodes.iter().filter_map(|n|if let LayoutCell::Pane(p)=&n.cell { Some(p.pane) } else { None }).collect::<Vec<_>>();
        let ids=std::iter::once(4).chain((5..44).rev()).collect::<Vec<_>>();
        assert_eq!((parents,panes,pending.iter().all(|(_,n)|*n==0)),(expected,ids,true));
    }
    let node=LayoutNode::default();
    let mut prefix=Vec::new();
    wire::sized(&mut prefix,|out|node.rect.write(out)); node.cell.write(&mut prefix);
    assert_eq!(LayoutNode::decode(&prefix),Some(node));
}

/// Complete state intents key the native incarnation, never the previous terminal/session selector.
#[test]
fn decisions() {
    use wire::Method;
    let zoom = LayoutsZoomParams { mux:Some(2),window:9,terminal:Some(4) };
    assert_eq!(LayoutsZoomParams::decode(&zoom.encoded()),Some(zoom.clone()));
    assert_eq!([methods::LayoutsZoom::key(&zoom),methods::LayoutsZoom::key(&LayoutsZoomParams { terminal:None,..zoom.clone() }),methods::LayoutsZoom::key(&LayoutsZoomParams { window:10,..zoom })],[Some(vec![1,2,9]),Some(vec![1,2,9]),Some(vec![1,2,10])]);
    let settings = ChatSettingsSetParams { chat:9,model:"m".into(),effort:Some("e".into()),fast:false };
    assert_eq!(ChatSettingsSetParams::decode(&settings.encoded()),Some(settings.clone()));
    for effort in [None, Some(String::new()), Some("high".into())] {
        let value=ChatSettingsSetParams { effort,..settings.clone() };
        assert_eq!(ChatSettingsSetParams::decode(&value.encoded()),Some(value));
    }
    assert_eq!([methods::ChatSettingsSet::key(&settings),methods::ChatSettingsSet::key(&ChatSettingsSetParams { fast:true,..settings.clone() }),methods::ChatSettingsSet::key(&ChatSettingsSetParams { chat:10,..settings })],[Some(vec![9]),Some(vec![9]),Some(vec![10])]);
    let update = QueueUpdateParams { chat:9,item:"a".into(),revision:Some(7),text:"b".into(),command:true };
    let edit = QueueEditParams { chat:9,item:"a".into(),revision:Some(7),editing:false };
    let hold = QueueHoldParams { chat:9,held:false };
    let moved = QueueReorderParams { chat:9,item:"a".into(),before:Some("b".into()) };
    assert_eq!(QueueUpdateParams::decode(&update.encoded()),Some(update.clone()));
    assert_eq!(QueueEditParams::decode(&edit.encoded()),Some(edit.clone()));
    assert_eq!(QueueHoldParams::decode(&hold.encoded()),Some(hold.clone()));
    assert_eq!(QueueReorderParams::decode(&moved.encoded()),Some(moved.clone()));
    assert_eq!([methods::QueueUpdate::key(&update),methods::QueueEdit::key(&edit),methods::QueueReorder::key(&moved),methods::QueueReorder::key(&QueueReorderParams { before:None,..moved }),methods::QueueHold::key(&hold)],[Some(vec![9,1,b'a']),Some(vec![9,1,b'a']),Some(vec![9,1,b'a']),Some(vec![9,1,b'a']),Some(vec![9])]);
}

/// Cancellation owns a position and refers to an earlier call; the body never reuses its own position.
#[test]
fn cancellation() {
    let body = Cancel { call:u64::MAX };
    assert_eq!(Cancel::decode(&body.encoded()), Some(body.clone()));
    assert_eq!(Cancel::decode(&body.encoded()),Some(body));
    let frame = Frame::Cancel(CallHeader { call:7,..Default::default() },Cancel { call:3 });
    let mut bytes = Vec::new(); frame.write(&mut bytes);
    assert_eq!(frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),[frame]);
}

/// The same checked Blob names a large unit body or a single-position event; clipboard writes use Content.
#[test]
fn references() {
    let body = Meta { title:"Title".repeat(1024),..Default::default() }.encoded();
    let reference = Reference { r#type:35,blob:Blob { hash:sha256::hash(&body).to_vec(),length:body.len() as u64 },limit:None };
    let copied = Event::Copy(EventCopy { location:b'c',contents:vec![Content { mime:"text/plain".into(),hash:sha256::hash(b"abc").to_vec(),length:3 }] });
    let mut bytes=Vec::new(); copied.write(&mut bytes);
    assert_eq!(Event::decode(&bytes),Some(copied.clone()));
    let events = Events { events:vec![copied] }.encoded();
    let hello = ViewerHello { installation:vec![0,1,255] };
    assert_eq!(ViewerHello::decode(&[]),Some(ViewerHello::default()));
    assert_eq!(ViewerHello::decode(&hello.encoded()),Some(hello.clone()));
    let value = ValueData::ViewerHello(hello);
    let mut data=Vec::new(); value.write(&mut data);
    assert_eq!(ValueData::read(22,&data),Some(value));
    let frames = [
        Frame::UnitBlob(UnitHeader { object:9,namespace:Namespace::META,version:3,..Default::default() },reference),
        Frame::LogBlob(LogHeader { object:9,kind:LogKind::EVENTS,position:0,age:42,count:1 },LogBlob { refs:vec![Reference { r#type:128,blob:Blob { hash:sha256::hash(&events).to_vec(),length:events.len() as u64 },limit:Some(10000) }] }),
        Frame::ViewerValue(ValueHeader { id:22,object:0,version:1 },ViewerValue { data,..Default::default() }),
    ];
    let mut bytes=Vec::new(); for frame in &frames { frame.write(&mut bytes); }
    assert_eq!(crate::frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),frames);
}

/// Partitioning keeps each immediate collection bounded while preserving all 65535 rows plus a placement.
#[test]
fn branches() {
    use context::{Context,Key,Unit};
    let group=|namespace,start,count| ChildGroup { namespace,ids:vec![IdRun { start,count }],versions:vec![VersionRun { back:0,count }] };
    let first=UnitHeader { object:9,namespace:Namespace::BRANCH,id:1,version:1,children:vec![group(Namespace::ROW,0,65535)],input:None,writes:None };
    let second=UnitHeader { id:2,children:vec![group(Namespace::PLACEMENT,0,1)],..first.clone() };
    let root=UnitHeader { namespace:Namespace::LAYOUT,id:0,children:vec![group(Namespace::BRANCH,1,2)],..first.clone() };
    let context=Context::default();
    assert_eq!(context.unit(&first),Some(Unit { key:Key { object:9,namespace:Namespace::BRANCH,id:1 },version:1,children:(0..65535).map(|id|(Key { object:9,namespace:Namespace::ROW,id },1)).collect(),input:None,writes:None }));
    assert_eq!(context.unit(&second),Some(Unit { key:Key { object:9,namespace:Namespace::BRANCH,id:2 },version:1,children:vec![(Key { object:9,namespace:Namespace::PLACEMENT,id:0 },1)],input:None,writes:None }));
    assert_eq!(context.unit(&root),Some(Unit { key:Key { object:9,namespace:Namespace::LAYOUT,id:0 },version:1,children:vec![(Key { object:9,namespace:Namespace::BRANCH,id:1 },1),(Key { object:9,namespace:Namespace::BRANCH,id:2 },1)],input:None,writes:None }));
    assert_eq!(context.unit(&UnitHeader { children:vec![group(Namespace::ROW,0,65535),group(Namespace::PLACEMENT,0,1)],..root.clone() }),None);
    let frames=[Frame::Layout(root,Layout::default()),Frame::Branch(first,Branch::default()),Frame::Branch(second,Branch::default())];
    let mut bytes=Vec::new(); for frame in &frames { frame.write(&mut bytes); }
    assert_eq!(crate::frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),frames);
}

/// Desired-state commands have one full shape and keys name their target, independent of changed payloads.
#[test]
fn audit() {
    use wire::Method;
    let permissions = PermissionSetParams { capabilities:vec!["files".into()] };
    assert_eq!(PermissionSetParams::decode(&permissions.encoded()),Some(permissions));
    let scroll = TerminalsScrollParams { mux:Some(2),terminal:Some(9),offset:900 };
    let next = TerminalsScrollParams { offset:10,..scroll.clone() };
    assert_eq!(TerminalsScrollParams::decode(&scroll.encoded()),Some(scroll.clone()));
    assert_eq!([methods::TerminalsScroll::key(&scroll),methods::TerminalsScroll::key(&next)],[Some(vec![1,2,1,9]),Some(vec![1,2,1,9])]);
    let claim = BackendsClaimParams { mux:Some(2),enabled:Some(true) };
    assert_eq!(methods::BackendsClaim::key(&claim),Some(vec![1,2]));
    let place = MembershipsPlaceParams { mux:Some(2),node:Some(9),place:Some(Place::Restore(PlaceRestore { label:None })) };
    assert_eq!(methods::MembershipsPlace::key(&place),Some(vec![1,2,1,9]));
    let need = Need::QUESTION;
    let agent = Agent { kind:Some(need),..Default::default() };
    assert_eq!(Agent::decode(&agent.encoded()),Some(agent));
    let status = StatusRecord { need:Some(need),..Default::default() };
    assert_eq!(StatusRecord::decode(&status.encoded()),Some(status));
    let size = TerminalSize { rows:24,columns:80,..Default::default() };
    let create = TerminalsCreateParams { size:Some(size.clone()),..Default::default() };
    let mut bytes = vec![0;6];
    wire::boolean(&mut bytes,true); wire::sized(&mut bytes,|out|size.write(out)); wire::boolean(&mut bytes,false);
    assert_eq!(create.encoded(),bytes);
    assert_eq!(TerminalsCreateParams::decode(&bytes),Some(create));
    assert_eq!(METHODS.iter().filter(|m|m.writes).map(|m|m.id).collect::<Vec<_>>(),[21,29,30,31,34,36,37,42]);
    assert_eq!(METHODS.iter().filter(|m|[13,15,23].contains(&m.id)).map(|m|m.id).collect::<Vec<_>>(),Vec::<u16>::new());
}

/// The complete newest value may be inline or a checked reference, in either value queue.
#[test]
fn value_blobs() {
    let blob = Blob { hash:sha256::hash(b"value").to_vec(),length:u64::MAX };
    let frames = [
        Frame::Value(ValueHeader { id:14,object:9,version:7 },Value { data:vec![],blob:Some(blob.clone()) }),
        Frame::ViewerValue(ValueHeader { id:2,object:9,version:8 },ViewerValue { data:vec![],blob:Some(blob) }),
    ];
    let mut bytes = Vec::new();
    for frame in &frames { frame.write(&mut bytes); }
    assert_eq!(crate::frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),frames);
}

/// Preorder preserves exact weights and divider ids, including absent, zero and the full integer range.
#[test]
fn dividers() {
    for id in [None,Some(0),Some(u64::MAX)] {
        for weight in [None,Some(0),Some(u32::MAX)] {
            let layout = Tiling { nodes:vec![
                LayoutNode { rect:Rect { x:0,y:0,cols:80,rows:48 },cell:LayoutCell::Split(LayoutCellSplit { axis:Axis::ROWS,id }),children:2,weight:None },
                LayoutNode { rect:Rect { x:0,y:0,cols:80,rows:24 },cell:LayoutCell::Pane(LayoutCellPane { pane:7 }),children:0,weight },
                LayoutNode { rect:Rect { x:0,y:24,cols:80,rows:24 },cell:LayoutCell::Split(LayoutCellSplit { axis:Axis::COLUMNS,id:Some(17) }),children:2,weight:Some(24) },
                LayoutNode { rect:Rect { x:0,y:24,cols:40,rows:24 },cell:LayoutCell::Pane(LayoutCellPane { pane:9 }),children:0,weight:Some(40) },
                LayoutNode { rect:Rect { x:40,y:24,cols:40,rows:24 },cell:LayoutCell::Pane(LayoutCellPane { pane:11 }),children:0,weight:Some(40) },
            ] };
            assert_eq!(Tiling::decode(&layout.encoded()),Some(layout));
        }
    }
    assert_eq!(LayoutCell::decode(&[1,1,1]),Some(LayoutCell::Split(LayoutCellSplit { axis:Axis::ROWS,id:None })));
}

#[test]
fn copies() {
    for policy in [UnpackPolicy::REPLACE,UnpackPolicy::KEEP,UnpackPolicy::SKIP] {
        let params = FilesCopyParams {
            source:CopySource { route:7,plugin:Some("files".into()),items:vec![
                CopyItem { path:"/src/a".into(),policy,replaced:if policy==UnpackPolicy::REPLACE { Some(FileIdentity { device:4,inode:5 }) } else { None } },
                CopyItem { path:"/other/b".into(),policy:UnpackPolicy::KEEP,replaced:None },
                CopyItem { path:"/other/a".into(),policy:UnpackPolicy::KEEP,replaced:None },
            ],limit:Some(100) },
            target:CopyTarget { route:0,plugin:None,directory:"/dst".into(),parent:FileIdentity { device:2,inode:3 } },
        };
        assert_eq!(FilesCopyParams::decode(&params.encoded()),Some(params));
    }
    let result = Unpacked { entries:9,bytes:10,replaced:2,kept:3,skipped:4 };
    let mut bytes = Vec::new(); methods::FilesCopy::write_result(&result,&mut bytes);
    assert_eq!(methods::FilesCopy::read_result(&bytes),Some(result));
    let params = FilesReleaseParams { lease:u64::MAX };
    assert_eq!(FilesReleaseParams::decode(&params.encoded()),Some(params));
    let mut bytes = Vec::new(); methods::FilesRelease::write_result(&(),&mut bytes);
    assert_eq!(methods::FilesRelease::read_result(&bytes),Some(()));
    for (verified,total) in [(0,0),(0,u64::MAX),(u64::MAX,u64::MAX)] {
        let value = ValueData::CopyProgress(CopyProgress { verified,total });
        let mut data = Vec::new(); value.write(&mut data);
        assert_eq!(ValueData::read(20,&data),Some(value));
        let frame = Frame::Value(ValueHeader { id:20,object:42,version:7 },Value { data,..Default::default() });
        let mut bytes = Vec::new(); frame.write(&mut bytes);
        assert_eq!(frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),[frame]);
    }
    let expected = [(69,"files.copy"),(70,"files.release")].map(|(id,name)|wire::MethodInfo {
        id,name,class:"files",subject:None,writes:false,subscription:false,poll:false,body:false,state:false,key:None });
    assert_eq!(METHODS.iter().filter(|m|expected.iter().any(|e|e.id==m.id)).copied().collect::<Vec<_>>(),expected);
    assert_eq!(VALUES.iter().find(|v|v.0==20).copied(),Some((20,"copy_progress","call",168)));
}

#[test]
fn read_results() {
    let inline = vec![0xa5;1<<20];
    for (size,content) in [(0,FileContent::Inline(vec![])),(1<<20,FileContent::Inline(inline)),
        ((1<<20)+1,FileContent::Path(CachedFile { path:"/cache/a".into(),lease:u64::MAX }))] {
        let result = FileReadResult { metadata:Metadata { size,..Default::default() },content };
        assert_eq!(FileReadResult::decode(&result.encoded()),Some(result.clone()));
        let mut bytes = Vec::new(); methods::FilesRead::write_result(&result,&mut bytes);
        assert_eq!(methods::FilesRead::read_result(&bytes),Some(result));
    }
}

#[test]
fn host_lists() {
    let values = vec![
        ValueData::Multiplexers(vec![Multiplexer { mux:1,name:"tmux".into(),version:Some("v3".into()),..Default::default() }]),
        ValueData::Backends(vec![BackendInfo { mux:1,key:"main".into(),label:"main".into(),..Default::default() }]),
        ValueData::Launches(vec![Launch { launch:1,key:"agent".into(),label:"agent".into(),..Default::default() }]),
        ValueData::Chats(vec![ChatRow { terminal:2,session:"s".into(),key:"s".into(),label:"chat".into(),..Default::default() }]),
        ValueData::Projects(vec![Project { path:"/p".into(),time_ms:7,agents:vec!["a".into()],exists:true }]),
        ValueData::Multiplexers(vec![]),ValueData::Backends(vec![]),ValueData::Launches(vec![]),ValueData::Chats(vec![]),ValueData::Projects(vec![]),
    ];
    assert_eq!(values.iter().map(ValueData::id).collect::<Vec<_>>(),[15,16,17,18,19,15,16,17,18,19]);
    for value in values {
        let mut data = Vec::new(); value.write(&mut data);
        assert_eq!(ValueData::read(value.id(),&data),Some(value.clone()));
        let frame = Frame::Value(ValueHeader { id:value.id(),object:0,version:7 },Value { data,..Default::default() });
        let mut bytes = Vec::new(); frame.write(&mut bytes);
        assert_eq!(frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),[frame]);
    }
    let retired = [2,3,4,25,49,50];
    assert_eq!(METHODS.iter().filter(|m|retired.contains(&m.id)).map(|m|m.id).collect::<Vec<_>>(),Vec::<u16>::new());
    assert_eq!(VALUES.iter().filter(|v|(15..=19).contains(&v.0)).copied().collect::<Vec<_>>(),
        [(15,"multiplexers","route",168),(16,"backends","route",168),(17,"launches","route",168),(18,"chats","route",168),(19,"projects","route",168)]);
}

/// Default pre-flag CaptureOpen encoding: way,role,peer,epoch,size(0,0),config,conn,mode.
#[test]
fn capture_uploads() {
    let mut old = CaptureOpen::default().encoded(); old.pop();
    let full = CaptureOpen { capture_uploads_omitted:false,..Default::default() };
    assert_eq!(CaptureOpen::decode(&old),Some(full.clone()));
    for omitted in [false,true] {
        let open = CaptureOpen { capture_uploads_omitted:omitted,..Default::default() };
        assert_eq!(CaptureOpen::decode(&open.encoded()),Some(open.clone()));
        assert_eq!(same!(CaptureOpen,"capture_open",&old,&open.encoded()),true);
        assert_eq!(same!(CaptureOpen,"capture_open",&full.encoded(),&open.encoded()),!omitted);
    }
}

#[test]
fn capture_mosh() {
    macro_rules! round { ($ty:ty,$value:expr) => {{
        let value: $ty = $value;
        let mut bytes = Vec::new(); value.write(&mut bytes);
        assert_eq!(<$ty>::decode(&bytes),Some(value));
    }}; }
    let config = CaptureMoshConfig { interval_min:1,interval_max:u64::MAX,shutdown:u32::MAX,..Default::default() };
    let message = CaptureMoshMessage { base:0,target:u64::MAX,ack:7,floor:3,diff:vec![0,128,255] };
    let screen = CaptureMoshScreen { cols:80,rows:24,echo:u64::MAX,host:vec![0,128,255] };
    round!(CaptureMoshConfig,config.clone());
    round!(CaptureMoshMessage,message.clone());
    round!(CaptureMoshScreen,screen.clone());
    for event in [CaptureMoshEvent::Open(CaptureMoshEventOpen { config,screen }),
        CaptureMoshEvent::Local(CaptureMoshEventLocal { diff:vec![0,128,255] }),
        CaptureMoshEvent::Receive(CaptureMoshEventReceive { message:message.clone(),changed:Some(0),invalid:false }),
        CaptureMoshEvent::Receive(CaptureMoshEventReceive { message:message.clone(),changed:None,invalid:true }),
        CaptureMoshEvent::Poll(CaptureMoshEventPoll { srtt:12.5,rto:100,message:Some(message.clone()) }),
        CaptureMoshEvent::Poll(CaptureMoshEventPoll { srtt:0.0,rto:0,message:None }),CaptureMoshEvent::Wake,CaptureMoshEvent::Shutdown] {
        round!(CaptureMoshEvent,event);
    }
    round!(CaptureMoshPacket,CaptureMoshPacket { sender:1,sequence:u64::MAX,timestamp:0,reply:1,fragment:7,index:u16::MAX,last:true,length:13,error:Some("invalid".into()) });
    round!(CaptureMoshInstruction,CaptureMoshInstruction { incoming:true,sender:0,id:u64::MAX,message,chaff:9 });
    for input in [CaptureMoshInput::Keys(CaptureMoshInputKeys { bytes:vec![0,128,255] }),CaptureMoshInput::Resize(CaptureMoshInputResize { cols:u16::MAX,rows:0 })] {
        round!(CaptureMoshInput,input);
    }
    round!(CaptureMoshBad,CaptureMoshBad { length:u64::MAX });
    round!(CaptureMoshReceive,CaptureMoshReceive { accepted:false,changed:true,error:Some("invalid".into()) });
}

/// Before activity: Pane::default().encoded(), eleven zero fields; recipe: bytes([0]*11).
#[test]
fn pane_activity() {
    let mut old = Pane::default().encoded(); old.pop();
    assert_eq!(Pane::decode(&old),Some(Pane { activity_ms:None,..Default::default() }));
    for activity_ms in [None,Some(0),Some(1_700_000_000_000),Some(i64::MIN),Some(i64::MAX)] {
        let pane = Pane { key:"%7".into(),title:"build".into(),cols:80,rows:24,chat:Some(3),activity_ms,..Default::default() };
        assert_eq!(Pane::decode(&pane.encoded()),Some(pane.clone()));
        let frame = Frame::Pane(UnitHeader { object:9,namespace:Namespace::NODE,id:7,version:11,..Default::default() },pane);
        let mut bytes = Vec::new();
        frame.write(&mut bytes);
        assert_eq!(frames(&bytes).map(|f|f.unwrap()).collect::<Vec<_>>(),[frame]);
    }
}

/// Complete catalog and glyph unit carriers use the same generated value/unit codecs.
#[test]
fn catalog_glyphs() {
    let choice = |id: &str| Choice { id:id.into(),label:id.into(),detail:None };
    let catalog = Catalog { models:vec![
        Model { choice:choice("model-a"),efforts:vec![choice("low"),choice("high")],r#default:Some("low".into()) },
        Model { choice:choice("model-b"),efforts:vec![],r#default:None },
    ],r#default:Some("model-a".into()) };
    assert_eq!(Catalog::decode(&catalog.encoded()),Some(catalog.clone()));
    let value = ValueData::Catalog(catalog);
    let mut data = Vec::new();
    value.write(&mut data);
    assert_eq!((value.id(),ValueData::read(14,&data)),(14,Some(value)));
    // The complete tuple replaces the earlier partial draft; false/true are explicit desired states.
    for fast in [false,true] {
        let params = ChatSettingsSetParams { chat:9,model:"m".into(),effort:Some("e".into()),fast };
        assert_eq!(ChatSettingsSetParams::decode(&params.encoded()),Some(params));
    }
    let glyph = Glyph { blob:Blob { hash:sha256::hash(b"abc").to_vec(),length:3 },format:GlyphFormat::GLYF,width:2,upm:2048,advance:1024,height:2048,fit:GlyphFit::COVER,horizontal:GlyphAlign::START,vertical:GlyphAlign::END,padding:GlyphPadding { top:0.125,right:0.25,bottom:0.5,left:0.0 } };
    assert_eq!(Glyph::default(),Glyph { blob:Blob::default(),format:GlyphFormat::GLYF,width:1,upm:1000,advance:1000,height:1000,fit:GlyphFit::NONE,horizontal:GlyphAlign::CENTER,vertical:GlyphAlign::CENTER,padding:GlyphPadding::default() });
    let header = UnitHeader { object:9,namespace:Namespace::GLYPHS,version:77,children:vec![ChildGroup { namespace:Namespace::GLYPH,ids:vec![IdRun { start:0xe0a0,count:1 }],versions:vec![VersionRun { back:0,count:1 }] }],..Default::default() };
    let frames = vec![
        Frame::Glyphs(header,Glyphs::default()),
        Frame::Glyph(UnitHeader { object:9,namespace:Namespace::GLYPH,id:0xe0a0,version:77,..Default::default() },glyph),
        Frame::Value(ValueHeader { id:14,object:9,version:7 },Value { data,..Default::default() }),
    ];
    let mut encoded = Vec::new();
    for frame in &frames { frame.write(&mut encoded); }
    assert_eq!(crate::frames(&encoded).map(|f|f.unwrap()).collect::<Vec<_>>(),frames);
}

/// Payload changes retain a target key; changed identities and optional presence do not.
#[test]
fn method_keys() {
    use wire::Method;
    let first = EntitiesRenameParams { mux:Some(2),node:Some(9),name:Some("first".into()) };
    let mut next = first.clone();
    next.name = Some("second".into());
    assert_eq!([methods::EntitiesRename::key(&first),methods::EntitiesRename::key(&next)], [Some(vec![1,2,1,9]),Some(vec![1,2,1,9])]);
    next.node = Some(10);
    assert_eq!(methods::EntitiesRename::key(&next),Some(vec![1,2,1,10]));
    next.mux = None;
    assert_eq!(methods::EntitiesRename::key(&next),Some(vec![0,1,10]));
    let all = METHODS.iter().map(|m| (m.id,m.key)).filter(|(_,key)|key.is_some()).collect::<Vec<_>>();
    let expected: &[(u16,Option<&[&str]>)] = &[
        (1,Some(&[])),(7,Some(&["mux"])),(12,Some(&["mux","node"])),(14,Some(&["mux","node"])),(16,Some(&["mux","node"])),(17,Some(&["mux","node"])),(18,Some(&["mux","window"])),(22,Some(&["mux","terminal"])),
        (34,Some(&["chat"])),(40,Some(&["chat","item"])),(43,Some(&["chat","item"])),(45,Some(&["chat","item"])),(46,Some(&["chat"])),
        (53,Some(&["plugin","path"])),(54,Some(&["plugin","path"])),(55,Some(&["plugin","path","hidden","limit","git"])),(56,Some(&["plugin","path","limit"])),(57,Some(&["plugin","path","args","limit"])),
    ];
    assert_eq!(all,expected);
    let permissions = PermissionSetParams { capabilities:vec!["files".into()] };
    assert_eq!(methods::PermissionSet::key(&permissions),Some(vec![]));
    assert_eq!(methods::PermissionSet::KEY,Some([].as_slice()));
    let query = FilesTextParams { path:Some("a".into()),..Default::default() };
    assert_eq!(methods::FilesText::key(&query),Some(query.encoded()));
    assert_eq!(methods::key(12,&first.encoded()),methods::EntitiesRename::key(&first));
    assert_eq!([methods::key(12,&[2]),methods::key(0,&[])],[None,None]);
}

/// Focus is per pane; an absent time reports/restores state, while a present zero is a real action.
#[test]
fn focus() {
    assert_eq!(View::decode(&[0,0,0]),Some(View::default()));
    for focused in [false,true] { for time in [None,Some(0),Some(u64::MAX)] {
        let value = Focus { focused,time };
        let mut bytes = Vec::new();
        wire::boolean(&mut bytes,focused); wire::boolean(&mut bytes,time.is_some());
        if let Some(time) = time { wire::varint(&mut bytes,time); }
        assert_eq!(value.encoded(),bytes);
        assert_eq!(Focus::decode(&bytes),Some(value.clone()));
        let frame = Frame::ViewerValue(ValueHeader { id:ValueData::Focus(value.clone()).id(),object:9,version:8 },ViewerValue { data:value.encoded(),..Default::default() });
        let mut bytes = Vec::new();
        frame.write(&mut bytes);
        assert_eq!(frames(&bytes).map(|f| f.unwrap()).collect::<Vec<_>>(),[frame]);
    } }
    let value = View { shown:vec![9,2],chats:vec![7],calls:vec![3] };
    assert_eq!(View::decode(&value.encoded()),Some(value));
}


/// Transfer metadata uses the common control carrier; ranges validate against the frame's block count.
#[test]
fn transfers() {
    let hash = sha256::hash(b"abc").to_vec();
    let values = vec![
        Frame::TransferOpen(TransferOpen { object: 9,length: 3,hash: None }),
        Frame::TransferOpen(TransferOpen { object: 9,length: 3,hash: Some(hash.clone()) }),
        Frame::TransferCheck(TransferCheck { object: 10,block: 2,hash: hash.clone() }),
        Frame::TransferEnd(TransferEnd { object: 9,hash,error: None }),
        Frame::TransferEnd(TransferEnd { object: 10,hash: vec![],error: Some(Error { code: ErrorCode::CHANGED,message: "source changed".into(),..Default::default() }) }),
        Frame::TransferRetry(TransferRetry { object: 10,count: 3,blocks: vec![(0,1),(2,1)] }),
        Frame::TransferCancel(TransferCancel { object: u64::MAX }),
    ];
    let mut bytes = Vec::new();
    for frame in &values { frame.write(&mut bytes); }
    assert_eq!(frames(&bytes).map(|f| f.unwrap()).collect::<Vec<_>>(),values);
    assert_eq!(values.iter().map(|f| (f.header(),queue(f.kind()))).collect::<Vec<_>>(),vec![(Header::None,0);values.len()]);
    let retry = TransferRetry { object: 10,count: 3,blocks: vec![(0,1),(2,1)] };
    assert_eq!(TransferRetry::decode(&retry.encoded()), Some(retry.clone()));
    // A range outside its declared universe is refused independently of the encoder.
    let mut bad = Vec::new(); wire::varint(&mut bad, 10); wire::varint(&mut bad, 0);
    crate::ranges::write(&mut bad, &[(1,1)], 3);
    assert!(TransferRetry::decode(&bad).is_none());

}


/// Old Slot body: a bytes count followed by that many bytes; append-only optional Blob defaults absent.
#[test]
fn slot_blob() {
    let mut old = Vec::new(); crate::wire::bytes(&mut old, &[1,2,3]);
    let inline = Slot { data: vec![1,2,3],blob: None };
    assert_eq!(Slot::decode(&old),Some(inline.clone()));
    assert_eq!(Slot::decode(&inline.encoded()), Some(inline.clone()));
    let blob = Blob { hash: sha256::hash(b"abc").to_vec(),length: 3 };
    for value in [Slot::default(),inline,Slot { data: vec![],blob: Some(blob) }] {
        assert_eq!(Slot::decode(&value.encoded()),Some(value.clone()));
        let frame = Frame::Slot(SlotHeader { call: 9,slot: 2,version: 90 },value);
        let mut bytes = Vec::new();
        frame.write(&mut bytes);
        assert_eq!(frames(&bytes).map(|f| f.unwrap()).collect::<Vec<_>>(),[frame]);
    }
}


/// A missing history suffix defaults; present values round-trip, including the largest count.
#[test]
fn history() {
    let mut old = TermFrame::default().encoded(); old.pop();
    assert_eq!(TermFrame::decode(&old),Some(TermFrame::default()));
    for history in [0, 9_000_000, u64::MAX] {
        let value = TermFrame { history,..Default::default() };
        let expected = value.encoded();
        assert_eq!(TermFrame::decode(&expected),Some(value.clone()));
        let frame = Frame::TermFrame(UnitHeader::default(),value);
        let mut bytes = Vec::new();
        frame.write(&mut bytes);
        assert_eq!(frames(&bytes).map(|f| f.unwrap()).collect::<Vec<_>>(),[frame]);
    }
}


/// Pipe flow reports contain only the cumulative byte count, including pipe framing.
#[test]
fn got() {
    let cases: [(u64,Vec<u8>);4] = [(0,vec![8,1,0]),(127,vec![8,1,127]),(128,vec![8,2,0x80,0x80]),(u64::MAX,vec![8,9,0xf0,255,255,255,255,255,255,255,255])];
    for (bytes,expected) in cases {
        let frame = Frame::Got(Got { bytes });
        let mut actual = Vec::new();
        frame.write(&mut actual);
        assert_eq!(actual,expected);
        assert_eq!(frames(&actual).map(|f| f.unwrap()).collect::<Vec<_>>(),[frame]);
    }
    assert_eq!((Frame::Got(Got::default()).header(),queue(8)),(Header::None,0));
}

/// The owned sequence keeps native bytes, including unknown tails of known types, and visits typed frames.
#[test]
fn frame_sequence() {
    let typed = [Frame::Route(Route { route: 9 }), Frame::Unknown { kind: 15, header: Header::None, body: vec![0xfd, 0x80] }];
    let mut raw = Vec::new();
    for f in &typed { f.write(&mut raw); }
    let sequence = Frames::from(&typed).unwrap();
    assert_eq!(sequence.iter().collect::<Vec<_>>(), typed);
    assert_eq!(Frames::read(&raw), Some(sequence.clone()));
    assert_eq!(Frames::decode(&sequence.encoded()), Some(sequence));
    let mut tail = vec![typed[0].kind()];
    wire::sized(&mut tail, |out| { Route { route: 9 }.write(out); out.extend([0xfd, 0x80]); });
    let kept = Frames::read(&tail).unwrap();
    let mut encoded = Vec::new();
    wire::varint(&mut encoded, 1);
    encoded.extend(&tail);
    assert_eq!(kept.encoded(), encoded);
    assert_eq!(Frames::decode(&encoded).unwrap().encoded(), encoded);
    assert_eq!(kept.iter().collect::<Vec<_>>(), [typed[0].clone()]);
    assert!(Frames::read(&tail[..tail.len() - 1]).is_none());
    assert!(Frames::decode(&encoded[..encoded.len() - 1]).is_none());
    assert_eq!(Frames::decode(&Frames::default().encoded()), Some(Frames::default()));
}

fn line() -> Line {
    let attr = Attr { flags: 1, fg: Color::Index(3), bg: Color::Rgb(Rgb { red: 1, green: 2, blue: 3 }), underline: Color::Default, link: Some(Hyperlink { id: None, uri: "https://example.invalid/".into(), ..Default::default() }), ..Default::default() };
    Line { columns: 80, written: 5, wrapped: true, text: b"hello".to_vec(), attrs: vec![attr, Attr::default()], runs: vec![Run { length: 3, attr: 0, ..Default::default() }, Run { length: 2, attr: 1, ..Default::default() }], ..Default::default() }
}

fn header(namespace: Namespace) -> UnitHeader {
    let children = vec![ChildGroup { namespace: Namespace::ROW, ids: vec![IdRun { start: -2, count: 3, ..Default::default() }], versions: vec![VersionRun { back: 0, count: 3, ..Default::default() }], ..Default::default() }];
    UnitHeader { object: 0, namespace, id: 5, version: -1, children, input: Some(300), ..Default::default() }
}

/// Frames of every class, a known type of each and one this version does not know, come back as written.
#[test]
fn frames_round_trip() {
    let frames = vec![
        Frame::Route(Route { route: 2, ..Default::default() }),
        Frame::Base(Base { object: 562949953421320, version: 9_000_000, ids: vec![BaseId { namespace: Namespace::ROW, id: 10_000_000_000 }] }),
        Frame::Row(header(Namespace::ROW), line()),
        Frame::TermFrame(header(Namespace::TERM_FRAME), TermFrame { cols: 120, rows: 40, flags: TermFlags { alt: true, sync: true, unknown: 1 << 40, ..Default::default() }, cell: CellSize { width: 9, height: 18, ..Default::default() }, ..Default::default() }),
        Frame::Events(LogHeader { object: 0, kind: LogKind::EVENTS, position: 7, count: 3, age: 1500 }, Events { events: vec![Event::Resize(EventResize { rows: 2, ..Default::default() }), Event::Notify(EventNotify { title: "t".into(), body: "b".into(), ..Default::default() }), Event::Unknown(900, vec![1, 2])], ..Default::default() }),
        Frame::Value(ValueHeader { id: 1, object: 0, version: 3, ..Default::default() }, Value { data: Size { cols: 80, rows: 24, ..Default::default() }.encoded(), ..Default::default() }),
        Frame::Call(CallHeader { call: 1, method: 58, body: None, schedule: vec![PollStep { after: 0, every: 1000 }], ..Default::default() }, Call { params: FilesReadParams { path: Some("/x".into()), ..Default::default() }.encoded(), ..Default::default() }),
        Frame::Unknown { kind: 100, header: Header::Unit(header(Namespace::from(9))), body: vec![1, 2, 3] },
    ];
    let mut body = Vec::new();
    frames.iter().for_each(|f| f.write(&mut body));
    let back: Vec<Frame> = super::frames(&body).map(|f| f.unwrap()).collect();
    assert_eq!(back, frames);
    // A log frame's header says how many items it holds (the writer fills it); one that disagrees with its body ends
    // the body.
    let events = Frame::Events(LogHeader { count: 9, ..Default::default() }, Events { events: vec![Event::Resize(EventResize::default())] });
    let mut out = Vec::new();
    events.write(&mut out);
    assert_eq!(super::frames(&out).collect::<Vec<_>>(), [Some(Frame::Events(LogHeader { count: 1, ..Default::default() }, Events { events: vec![Event::Resize(EventResize::default())] }))]);
    let header = LogHeader { count: 2, ..Default::default() }.encoded();
    let mut bad = vec![Frame::Events(LogHeader::default(), Events::default()).kind()];
    wire::sized(&mut bad, |out| {
        wire::bytes(out, &header);
        Events { events: vec![Event::Resize(EventResize::default())] }.write(out);
    });
    assert_eq!(super::frames(&bad).map(|f| f.is_some()).collect::<Vec<_>>(), [false]);
}

/// Values and method results come back through their tables and descriptors.
#[test]
fn tables() {
    let hello = Hello { definitions: 1, os: "linux".into(), methods: vec![1, 58], identity: wire::Value::Map(vec![("host".into(), wire::Value::String("h".into()))]), ..Default::default() };
    let mut out = Vec::new();
    ValueData::Hello(hello.clone()).write(&mut out);
    assert_eq!(ValueData::read(5, &out), Some(ValueData::Hello(hello)));
    let listing = vec![Disk { identity:1,paths:vec!["/a".into()],total:100,available:75 }];
    let mut out = Vec::new();
    methods::StatsDisks::write_result(&listing, &mut out);
    assert_eq!(methods::StatsDisks::read_result(&out), Some(listing));
    let mut out = Vec::new();
    let opened = methods::BackendsOpenOutput::Opened(NodeId { id:7 });
    let id = methods::BackendsOpen::write_output(&opened, &mut out);
    assert_eq!(methods::BackendsOpen::read_output(id, &out), Some(opened));
    // A log item kind's limit, from its definition; none for a kind without one or one this version does not know.
    assert_eq!([0, 4, 900].map(Event::limit), [Some(600_000), None, None]);
}

/// Freeze order and chat position are independent; turn markers carry the same position and turn identity.
#[test]
fn chat() {
    let records: Vec<ChatRecord> = [(7, "b"), (2, "a"), (3, "a")].into_iter().map(|(position, turn)| ChatRecord {
        position,
        record: Record { turn: Some(turn.into()), ..Default::default() },
        ..Default::default()
    }).collect();
    let history = ChatHistory { records: records.clone() };
    assert_eq!(ChatHistory::decode(&history.encoded()), Some(history));
    let frames = vec![Frame::ChatOpen(header(Namespace::CHAT_OPEN), records[0].clone()), Frame::ChatHistory(LogHeader { kind: LogKind::CHAT, count: 3, ..Default::default() }, ChatHistory { records })];
    let mut body = Vec::new();
    frames.iter().for_each(|frame| frame.write(&mut body));
    assert_eq!(super::frames(&body).map(|frame| frame.unwrap()).collect::<Vec<_>>(), frames);
}

/// Binding discovery, complete-record references and ordered schedules round trip as generated objects.
#[test]
fn definitions_state() {
    use wire::Method;
    let selected: Vec<_> = METHODS.iter().filter(|m| m.state || m.poll).map(|m| (m.id, m.state, m.poll)).collect();
    assert_eq!(selected, [(53,true,false),(54,true,false),(55,true,false),(56,true,false),(57,true,false),(65,false,true),(66,false,true),(67,false,true)]);
    assert_eq!([methods::FilesText::STATE, methods::FilesBranch::STATE, methods::FilesList::STATE, methods::FilesSummary::STATE, methods::FilesGit::STATE, methods::FilesRead::STATE, methods::StatsSample::STATE], [true,true,true,true,true,false,false]);
    let record = ChatRecord { record: Record { id: "item".into(), turn: Some("turn".into()), kind: RecordKind::TOOL, title: "tool".into(), ..Default::default() }, position: 7, blob: Some(Blob { hash: (0..32).collect(), length: 2_310_000 }), ..Default::default() };
    assert_eq!(ChatRecord::decode(&record.encoded()), Some(record.clone()));
    let value = ChatValue { terminal: Some(11), binding: Some(Binding { session: "native".into(), pid: 42, start: vec![7,9], executable: "tool".into(), ..Default::default() }), session: Some("chat".into()), ..Default::default() };
    assert_eq!(ChatValue::decode(&value.encoded()), Some(value.clone()));
    let view = View { shown: vec![11], chats: vec![17,19], calls: vec![3,5] };
    assert_eq!(View::decode(&view.encoded()), Some(view));
    let pane = Pane { key: "pty".into(), chat: Some(17), ..Default::default() };
    assert_eq!(Pane::decode(&pane.encoded()), Some(pane));
    for schedule in [vec![], vec![PollStep { after: 0, every: 10_000 }], vec![PollStep { after: 0, every: 10_000 }, PollStep { after: 900_000, every: 60_000 }, PollStep { after: 3_600_000, every: 900_000 }]] {
        let header = CallHeader { call: 3, method: 65, schedule, ..Default::default() };
        let mut expected = vec![3,65,0]; // call, method, no body
        wire::varint(&mut expected, header.schedule.len() as u64);
        for step in &header.schedule {
            wire::sized(&mut expected, |out| { wire::varint(out,step.after); wire::varint(out,step.every); });
        }
        assert_eq!(header.encoded(), expected);
        assert_eq!(CallHeader::decode(&expected), Some(header));
    }
    let mut slot = Vec::new();
    methods::FilesBranch::write_slot(&Some("topic".into()), &mut slot);
    assert_eq!(methods::FilesBranch::read_slot(&slot), Some(Some("topic".into())));
    let mut slot = Vec::new();
    methods::StatsDisks::write_slot(&vec![Disk::default()], &mut slot);
    assert_eq!(methods::StatsDisks::read_slot(&slot), Some(vec![Disk::default()]));
}

/// Missing tails use declared defaults, including a call with no poll schedule.
#[test]
fn definitions_defaults() {
    let mut call = Vec::new();
    for n in [3,65] { wire::varint(&mut call,n); }
    wire::boolean(&mut call,false);
    assert_eq!(CallHeader::decode(&call), Some(CallHeader { call: 3, method: 65, schedule: vec![], ..Default::default() }));
    let mut view = Vec::new();
    wire::varint(&mut view,1); wire::varint(&mut view,11);
    assert_eq!(View::decode(&view), Some(View { shown: vec![11], chats: vec![], calls: vec![] }));
    let mut record = Vec::new();
    wire::sized(&mut record, |out| Record { id: "item".into(), ..Default::default() }.write(out));
    wire::boolean(&mut record,false); wire::boolean(&mut record,false);
    wire::varint(&mut record,0); wire::varint(&mut record,7);
    assert_eq!(ChatRecord::decode(&record), Some(ChatRecord { record: Record { id: "item".into(), ..Default::default() }, position: 7, blob: None, ..Default::default() }));
    let mut value = Vec::new();
    wire::sized(&mut value, |out| ChatState::default().write(out));
    wire::bytes(&mut value,b"tool"); wire::varint(&mut value,0); wire::varint(&mut value,0);
    assert_eq!(ChatValue::decode(&value), Some(ChatValue { harness: "tool".into(), terminal: None, binding: None, session: None, ..Default::default() }));
    let mut pane = Vec::new();
    for text in ["pty","","","",""] { wire::bytes(&mut pane,text.as_bytes()); }
    for n in [80,24,0] { wire::varint(&mut pane,n); }
    wire::boolean(&mut pane,false); wire::boolean(&mut pane,false);
    assert_eq!(Pane::decode(&pane), Some(Pane { key: "pty".into(), cols: 80, rows: 24, chat: None, ..Default::default() }));
}
