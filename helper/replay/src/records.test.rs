use super::*;

#[test]
fn records_preserve_the_whole_capture_and_name_an_uncertified_tail() {
    let bytes = crate::test_capture::surface();
    let (header,wanted) = trace::read(&bytes[..],1 << 20).unwrap();
    let mut actual = Vec::new();
    let report = read(&bytes[..],1 << 20,|_,row| { actual.push(row.clone());Ok(()) }).unwrap();
    assert_eq!((actual,report.header,report.records,report.streams,report.error),
        (wanted,header,8,BTreeMap::from([("link".into(),0)]),None));
    assert_eq!(report.operations,BTreeMap::from([("link".into(),BTreeMap::from([
        ("open".into(),1),("read".into(),3),("write".into(),3),("close".into(),1)]))]));
    let mut prefix = Vec::new();
    let report = read(&bytes[..bytes.len()-1],1 << 20,|_,row| { prefix.push(row.clone());Ok(()) }).unwrap();
    assert_eq!(report.records,prefix.len() as u64);
    assert!(report.error.is_some(),"a cut compressed capture cannot certify");
}

#[test]
fn indexed_windows_keep_original_records_clocks_and_bounded_whole_payloads() {
    let bytes = crate::test_capture::surface();
    let (_,rows) = trace::read(&bytes[..],1 << 20).unwrap();
    let mut output = Vec::new();
    inspect(&bytes[..],1 << 20,View::Index,&mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    let lines = text.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(),rows.len()+1);
    let expected = rows.iter().enumerate().map(|(record,row)| format!("{{\"type\":\"record\",\"record\":{record},\"clock\":{},\"section\":\"{}\",\"op\":\"{}\",\"sequence\":{},\"error\":{}}}",row.clock,row.section,row.op,row.sequence,row.error.map_or("null".into(),|v|v.to_string()))).collect::<Vec<_>>();
    assert_eq!(&lines[..rows.len()],expected);
    let mut output = Vec::new();
    inspect(&bytes[..],1 << 20,View::Window { start:rows[3].clock,end:rows[3].clock,bytes:4 },&mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    let expected = rows.iter().enumerate().filter(|(_,r)|r.clock==rows[3].clock).map(|(record,row)| {
        let blob = |value:&[u8]|format!("{{\"bytes\":{},\"head\":\"{}\"}}",value.len(),value[..value.len().min(4)].iter().map(|b|format!("{b:02x}")).collect::<String>());
        format!("{{\"type\":\"record\",\"record\":{record},\"clock\":{},\"section\":\"{}\",\"op\":\"{}\",\"sequence\":{},\"error\":{},\"args\":{},\"output\":{}}}",row.clock,row.section,row.op,row.sequence,row.error.map_or("null".into(),|v|v.to_string()),blob(&row.args),blob(&row.output))
    }).collect::<Vec<_>>();
    assert_eq!(text.lines().take(expected.len()).collect::<Vec<_>>(),expected);
    assert_eq!(text.lines().count(),expected.len()+1);
}
