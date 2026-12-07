//! Native birth facts used by process-owned session registries. Policy follows the recorded observations.
use super::{self as process,Snapshot};
use crate::value;
use messages::api;
use std::io::{self,Read};

pub(crate) fn metadata(value:&std::fs::Metadata)->api::SystemValue {
    use std::os::unix::fs::MetadataExt;
    value::list(vec![value::unsigned(value.dev()),value::unsigned(value.ino()),value::unsigned(value.uid().into()),value::unsigned(value.len()),value::unsigned(value.mode().into()),value::signed(value.mtime()),value::signed(value.mtime_nsec()),value::signed(value.ctime()),value::signed(value.ctime_nsec())])
}

pub(crate) fn observe(expected:&api::SshProcess)->io::Result<Vec<u8>> {
    let before=process::snapshot(expected.pid)?;
    #[cfg(target_os="linux")]
    let (domain,label,epoch)={
        let mut machine=Vec::new();
        match std::fs::File::open("/etc/machine-id") {Ok(file)=>{file.take(129).read_to_end(&mut machine)?;},Err(error) if error.kind()==io::ErrorKind::NotFound=>{},Err(error)=>return Err(error)}
        if machine.len()>128{return Err(io::ErrorKind::InvalidData.into())}
        let machine=std::str::from_utf8(&machine).map_err(|_|io::ErrorKind::InvalidData)?.trim();
        let namespace=std::fs::read_link("/proc/self/ns/pid")?;
        let namespace=namespace.to_str().ok_or(io::ErrorKind::InvalidData)?;
        let number=namespace.strip_prefix("pid:[").and_then(|s|s.strip_suffix(']')).ok_or(io::ErrorKind::InvalidData)?;
        if (!machine.is_empty()&&(machine.len()!=32||!machine.bytes().all(|b|b.is_ascii_hexdigit())))||number.is_empty()||number.len()>20||!number.bytes().all(|b|b.is_ascii_digit()){return Err(io::ErrorKind::InvalidData.into())}
        let mut bytes=Vec::new();std::fs::File::open("/proc/stat")?.take(1_048_577).read_to_end(&mut bytes)?;
        if bytes.len()>1_048_576{return Err(io::ErrorKind::InvalidData.into())}
        let boot=std::str::from_utf8(&bytes).map_err(|_|io::ErrorKind::InvalidData)?.lines().find_map(|line|line.strip_prefix("btime ")).ok_or(io::ErrorKind::InvalidData)?.parse::<u64>().map_err(|_|io::ErrorKind::InvalidData)?;
        unsafe extern "C"{fn sysconf(name:i32)->i64;}
        let hz=unsafe{sysconf(2)};if hz<=0{return Err(io::ErrorKind::InvalidData.into())}
        (format!("linux:{machine}:{namespace}"),before.process.seconds.to_string(),boot as f64+before.process.seconds as f64/hz as f64)
    };
    #[cfg(target_os="macos")]
    let (domain,label,epoch)={
        #[repr(C)] struct Date{second:i32,minute:i32,hour:i32,day:i32,month:i32,year:i32,weekday:i32,yearday:i32,dst:i32,offset:i64,zone:*const u8}
        unsafe extern "C"{fn gmtime_r(seconds:*const i64,date:*mut Date)->*mut Date;}
        let seconds=i64::try_from(before.process.seconds).map_err(|_|io::ErrorKind::InvalidData)?;
        let mut date:Date=unsafe{std::mem::zeroed()};if unsafe{gmtime_r(&seconds,&mut date)}.is_null(){return Err(io::ErrorKind::InvalidData.into())}
        let day=["Sun","Mon","Tue","Wed","Thu","Fri","Sat"].get(date.weekday as usize).ok_or(io::ErrorKind::InvalidData)?;
        let month=["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"].get(date.month as usize).ok_or(io::ErrorKind::InvalidData)?;
        ("darwin".to_owned(),format!("{day} {month} {} {:02}:{:02}:{:02} {}",date.day,date.hour,date.minute,date.second,date.year+1900),before.process.seconds as f64+before.process.microseconds as f64/1_000_000.0)
    };
    let after=process::snapshot(expected.pid)?;
    Ok(value::map(vec![("before",value::bytes(&process::encode(&before))),("after",value::bytes(&process::encode(&after))),("domain",value::text(&domain)),("label",value::text(&label)),("epoch",value::real(epoch))]).encoded())
}

pub(crate) fn read(bytes:&[u8],expected:&api::SshProcess)->io::Result<(Snapshot,String,String,f64)> {
    use value::View;
    let value=value::read(bytes)?;let row=value::view(&value);
    let before=process::decode(row.get("before").and_then(View::bytes).ok_or(io::ErrorKind::InvalidData)?)?;
    let after=process::decode(row.get("after").and_then(View::bytes).ok_or(io::ErrorKind::InvalidData)?)?;
    if !before.same(&after)||before.process!=*expected{return Err(io::ErrorKind::PermissionDenied.into())}
    let text=|key|row.get(key).and_then(View::string).map(str::to_owned).ok_or_else(||io::Error::from(io::ErrorKind::InvalidData));
    let epoch=row.get("epoch").and_then(View::real).filter(|epoch|epoch.is_finite()&&*epoch>=0.0).ok_or(io::ErrorKind::InvalidData)?;
    Ok((before,text("domain")?,text("label")?,epoch))
}
