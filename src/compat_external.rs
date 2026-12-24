//! A package-owned map can name measured releases, never supply wire offsets.
//! Both Android ABIs and the host hash the same width-independent C probe rows.
use super::{data, Compat, Error, Profile, Result};
use sha2::{Digest, Sha256};
use std::{fmt::Write, fs::File, io::Read, path::Path};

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

// A match is never sufficient: even records after it must validate.
fn visit(text: &str, mut record: impl FnMut(&str, Compat)) -> std::result::Result<(), &'static str> {
    if text.len() as u64 > LIMIT {
        return Err("oversized NVIDIA ABI map");
    }
    let (header, rows) = text.split_once('\n').ok_or("missing header")?;
    let digest = header.strip_prefix("NVRM-MAP-1 ").ok_or("unknown format")?;
    if rows.is_empty() || !rows.ends_with('\n') || digest != format!("{:x}", Sha256::digest(rows)) {
        return Err("incomplete map or SHA-256 mismatch");
    }
    let mut previous = None;
    let mut verified = None;
    for row in rows.lines() {
        let mut words = row.split(' ');
        let [Some(version), Some(source), Some(base), Some(expected), None] =
            std::array::from_fn(|_| words.next())
        else {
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
        if previous.is_some_and(|v| v >= version)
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
        previous = Some(version);
        record(version, compiled);
    }
    Ok(())
}

fn resolve(text: &str, requested: &str) -> std::result::Result<Compat, &'static str> {
    let mut selected = None;
    visit(text, |version, compiled| {
        if version == requested {
            selected = Some(compiled);
        }
    })?;
    selected.ok_or("no exact measured ABI; update nvrm-abi-data")
}

fn installed_path() -> &'static Path {
    // The release gate runs bionic binaries on the host, outside the guest root.
    Path::new(if cfg!(target_os = "android") && Path::new("/vendor").exists() {
        "/vendor/etc/nvrm.map"
    } else {
        HOST
    })
}

fn load(path: &Path) -> Result<String> {
    let mut text = String::new();
    File::open(path)
        .and_then(|f| f.take(LIMIT + 1).read_to_string(&mut text))
        .map_err(|e| Error::Io("read exact NVIDIA ABI map (install nvrm-abi-data)", e))?;
    Ok(text)
}

#[cfg(feature = "diagnostics")]
pub(crate) fn releases(path: Option<&Path>, record: impl FnMut(&str, Compat)) -> Result<()> {
    let text = match load(path.unwrap_or_else(|| installed_path())) {
        Err(Error::Io(_, e)) if path.is_none() && e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(());
        }
        result => result?,
    };
    visit(&text, record).map_err(|why| Error::Contract(format!("NVIDIA ABI map: {why}")))
}

/// Client owns the actual module version; Compat identifies the compiled wire contract.
pub(crate) fn runtime(version: &str) -> Result<Compat> {
    if let Ok(builtin) = Compat::for_version(version) {
        return Ok(builtin);
    }
    let text = load(installed_path())?;
    resolve(&text, version).map_err(|why| Error::Contract(format!("NVIDIA {version}: {why}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAP: &str = include_str!("../tools/abi.map");

    fn seal(rows: &str) -> String {
        format!("NVRM-MAP-1 {:x}\n{rows}", Sha256::digest(rows))
    }

    #[test]
    fn measured_releases_use_their_exact_compiled_layouts() {
        for (version, reference) in [
            ("580.196.11", "580.196.07"),
            ("595.112.13", "595.112.07"),
            ("620.70.06", "620.73.04"),
            ("620.70.10", "620.73.04"),
            ("620.85.02", "620.73.04"),
            ("621.73.03", "620.73.04"),
            ("621.73.04", "620.73.04"),
            ("621.73.07", "620.73.04"),
        ] {
            assert_eq!(resolve(MAP, version).unwrap().version(), reference);
        }
    }

    #[test]
    fn exact_match_requires_a_complete_valid_map() {
        let row = MAP.lines().find(|r| r.starts_with("620.70.06 ")).unwrap();
        let map = seal(&format!("{row}\n"));
        for unknown in ["620.70", "620.70.6", "620.70.07", "620.70.06 ", "620.*"] {
            assert!(resolve(&map, unknown).is_err());
        }
        let damaged = seal(&format!("{row}\ninvalid\n"));
        assert_eq!(resolve(&damaged, "620.70.06").unwrap_err(), "invalid record");
        let oversized = seal(&format!("{row}\n{}\n", "x".repeat(LIMIT as usize)));
        assert_eq!(
            resolve(&oversized, "620.70.06").unwrap_err(),
            "oversized NVIDIA ABI map"
        );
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
            assert!(resolve(&bad, "620.70.06").is_err());
        }
    }
}
