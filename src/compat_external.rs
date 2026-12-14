//! A package-owned map can name measured releases, never supply wire offsets.
//! Both Android ABIs and the host hash the same width-independent C probe rows.
use super::{data, Compat, Error, Profile, Result};
use sha2::{Digest, Sha256};
use std::{fmt::Write, fs::File, io::Read};

const LIMIT: u64 = 65536;
const HOST: &str = "/usr/share/nvrm/abi.map";

fn fingerprint(profile: &Profile) -> String {
    let mut hash = Sha256::new();
    let mut row = String::new();
    for &(name, layout) in profile.layouts {
        row.clear();
        let _ = writeln!(row, "S {name}\t{}", layout.size);
        for field in layout.fields {
            let _ = writeln!(row, "O {name}.{}\t{}", field.name, field.offset);
            let _ = writeln!(row, "W {name}.{}\t{}", field.name, field.len);
        }
        hash.update(row.as_bytes());
    }
    for &(name, value) in profile.constants {
        row.clear();
        let _ = writeln!(row, "C {name}\t{value}");
        hash.update(row.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

fn parse(text: &str) -> std::result::Result<Vec<(&str, Compat)>, &'static str> {
    let (header, rows) = text.split_once('\n').ok_or("missing header")?;
    let digest = header.strip_prefix("NVRM-MAP-1 ").ok_or("unknown format")?;
    if rows.is_empty() || !rows.ends_with('\n') || digest != format!("{:x}", Sha256::digest(rows)) {
        return Err("incomplete map or SHA-256 mismatch");
    }
    let mut entries = Vec::new();
    let mut verified = None;
    for row in rows.lines() {
        let mut words = row.split(' ');
        let (Some(version), Some(source), Some(base), Some(expected), None) = (
            words.next(),
            words.next(),
            words.next(),
            words.next(),
            words.next(),
        ) else {
            return Err("invalid record");
        };
        if version.len() >= 64
            || version.split('.').count() != 3
            || !version
                .split('.')
                .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
            || source.len() != 40
            || !source.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("invalid release or source commit");
        }
        if entries.last().is_some_and(|&(v, _)| v >= version)
            || data::VERSIONS.iter().any(|&(v, _)| v == version)
        {
            return Err("unsorted, duplicate or built-in release");
        }
        let compiled = Compat::for_version(base).map_err(|_| "unknown compiled release")?;
        if verified != Some((base, expected)) {
            if fingerprint(compiled.profile) != expected {
                return Err("compiled layout differs from measured ABI");
            }
            verified = Some((base, expected));
        }
        entries.push((version, compiled));
    }
    Ok(entries)
}

fn load() -> Result<String> {
    // The release gate runs bionic binaries on the host, outside the guest root.
    let path = if cfg!(target_os = "android") && std::path::Path::new("/vendor").exists() {
        "/vendor/etc/nvrm.map"
    } else {
        HOST
    };
    let mut text = String::new();
    File::open(path)
        .and_then(|f| f.take(LIMIT + 1).read_to_string(&mut text))
        .map_err(|e| Error::Io("read exact NVIDIA ABI map (install nvrm-abi-data)", e))?;
    if text.len() as u64 > LIMIT {
        return Err(Error::Contract("oversized NVIDIA ABI map".into()));
    }
    Ok(text)
}

/// Client owns the actual module version; Compat identifies the compiled wire contract.
pub(crate) fn runtime(version: &str) -> Result<Compat> {
    if let Ok(builtin) = Compat::for_version(version) {
        return Ok(builtin);
    }
    let text = load()?;
    parse(&text)
        .map_err(|why| Error::Contract(format!("NVIDIA ABI map: {why}")))?
        .into_iter()
        .find(|&(v, _)| v == version)
        .map(|(_, compiled)| compiled)
        .ok_or_else(|| {
            Error::Contract(format!(
                "NVIDIA {version}: no exact measured ABI; update nvrm-abi-data"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAP: &str = include_str!("../tools/abi.map");

    fn seal(rows: &str) -> String {
        format!("NVRM-MAP-1 {:x}\n{rows}", Sha256::digest(rows))
    }

    #[test]
    fn measured_releases_use_the_compiled_r620_layout() {
        let entries = parse(MAP).unwrap();
        let base = Compat::for_version("620.73.04").unwrap();
        for v in [
            "620.70.06",
            "620.70.10",
            "620.85.02",
            "621.73.03",
            "621.73.04",
        ] {
            let &(_, profile) = entries.iter().find(|&&(name, _)| name == v).unwrap();
            assert!(std::ptr::eq(profile.profile, base.profile));
        }
        assert!(!entries.iter().any(|&(v, _)| v == "620.85.03"));
    }

    #[test]
    fn rejects_damaged_or_conflicting_evidence() {
        let rows = MAP.split_once('\n').unwrap().1;
        for bad in [
            MAP.replace("MAP-1", "MAP-2"),
            MAP.trim_end().to_owned(),
            MAP.replace("620.85.02", "620.85.03"),
            seal(""),
            seal(&rows.repeat(2)),
            seal(&rows.replace("620.85.02", "620.73.04")),
            seal(&rows.replace("620.73.04", "615.78.08")),
            seal(&rows.replace("620.73.04", "620.73.05")),
            seal(&rows.replace("620.85.02", "620.*")),
        ] {
            assert!(parse(&bad).is_err());
        }
    }
}
