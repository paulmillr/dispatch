//! The bed remains the source of profile settings. Unsupported netem shaping is an error.
use crate::net::Flow;
use codegen::json::Json;
use std::io;

fn fields(value: &Json) -> Option<&[(String, Json)]> { if let Json::Object(fields) = value { Some(fields) } else { None } }

pub fn read(bytes: &[u8], name: &str) -> io::Result<[Flow; 2]> {
    let invalid = || io::Error::new(io::ErrorKind::Unsupported, "profile needs fixed independent delay/rate/loss in both directions");
    let json = Json::parse(std::str::from_utf8(bytes).map_err(|_|invalid())?).map_err(|_| invalid())?;
    let profile = json.get("profiles").and_then(|v| v.get(name)).ok_or_else(invalid)?;
    if fields(profile).ok_or_else(invalid)?.iter().any(|(k, _)| !matches!(k.as_str(), "client" | "server")) { return Err(invalid()) }
    let mut flows = [Flow::default(); 2];
    for (side, flow) in ["client", "server"].into_iter().zip(&mut flows) {
        let side = profile.get(side).ok_or_else(invalid)?;
        if fields(side).ok_or_else(invalid)?.iter().any(|(k, _)| k != "netem") { return Err(invalid()) }
        let netem = side.get("netem").ok_or_else(invalid)?;
        for (key, args) in fields(netem).ok_or_else(invalid)? {
            let mut args = args.list().ok_or_else(invalid)?.iter();
            let arg = args.next().and_then(|v| v.text()).ok_or_else(invalid)?;
            if args.next().is_some() { return Err(invalid()) }
            let units: &[(&str, f64)] = match key.as_str() {
                "delay" => &[("ms", 1_000_000.0), ("us", 1000.0), ("s", 1_000_000_000.0)],
                "rate" => &[("kbit", 1000.0), ("mbit", 1_000_000.0), ("gbit", 1_000_000_000.0), ("bit", 1.0)],
                "loss" => &[("%", 10_000.0)],
                _ => return Err(invalid()),
            };
            let number = units.iter().find_map(|(unit, factor)| arg.strip_suffix(unit).and_then(|s| s.parse::<f64>().ok()).map(|n| n * factor)).ok_or_else(invalid)?;
            if !number.is_finite() || number < 0.0 || number > u64::MAX as f64 || number.fract() != 0.0 { return Err(invalid()) }
            match key.as_str() {
                "delay" => flow.delay = number as u64,
                "rate" => flow.rate = number as u64,
                "loss" if number <= 1_000_000.0 => flow.loss = number as u32,
                _ => return Err(invalid()),
            }
        }
    }
    Ok(flows)
}

#[cfg(test)]
#[path = "profile.test.rs"]
mod tests;
