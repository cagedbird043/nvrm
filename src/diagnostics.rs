//! Hardware-invariant diagnostics for the vast.ai harness (feature
//! `diagnostics` only; production bridges never compile this module).
//! Read-only queries of the same public RM controls the backend itself uses.
//! Nothing here relaxes a contract: every value is reported exactly, and
//! decisions remain those of `capabilities`, `fences` and `compat`.
use crate::{
    compat::{external, Compat},
    rm::{Client, Device, Error, Result},
};
use std::path::Path;

/// Exact semaphore-surface reply (NV2080_CTRL_CMD_FB_GET_SEMAPHORE_SURFACE_LAYOUT)
/// plus the payload mode `fences::payload_mode` derives from it.
#[derive(Debug, Clone)]
pub struct SemaphoreLayout {
    pub max_submitted_offset: u64,
    pub monitored_offset: u64,
    pub stride: u64,
    pub caps: u32,
    /// "native64", "tracked32@<offset>", or the named contract error.
    pub mode: std::result::Result<String, String>,
}

pub fn semaphore_layout(device: &Device) -> Result<SemaphoreLayout> {
    let raw = crate::fences::query_layout(device)?;
    Ok(SemaphoreLayout {
        max_submitted_offset: raw.0,
        monitored_offset: raw.1,
        stride: raw.2,
        caps: raw.3,
        mode: crate::fences::layout_mode(raw).map_err(|e| e.to_string()),
    })
}

/// The exact driver release and the compiled layout used for its predicates.
pub struct VersionFacts {
    pub version: String,
    pub abi_reference: &'static str,
    pub client_abi: std::result::Result<(), String>,
    pub semsurf_fences: std::result::Result<(), String>,
    pub semsurf_bind: bool,
    pub kind_override: bool,
    pub external_memory: bool,
    pub identify_object: bool,
}

fn facts(version: &str, compat: Compat) -> VersionFacts {
    VersionFacts {
        version: version.to_owned(),
        abi_reference: compat.version(),
        client_abi: compat.require_client_abi().map_err(|e| e.to_string()),
        semsurf_fences: crate::fences::validate_compat(compat).map_err(|e| e.to_string()),
        semsurf_bind: compat.supports_semsurf_bind(),
        kind_override: compat.supports_kind_override(),
        external_memory: compat.supports_external_memory(),
        identify_object: compat.supports_identify_object(),
    }
}

pub fn client_facts(client: &Client) -> VersionFacts {
    facts(&client.version, client.compat)
}

pub fn recognized_versions(map: Option<&Path>) -> Result<Vec<VersionFacts>> {
    let mut all: Vec<_> = crate::compat::measured_versions()
        .map(|c| facts(c.version(), c))
        .collect();
    external::releases(map, |v, c| all.push(facts(v, c)))?;
    all.sort_unstable_by(|a, b| a.version.cmp(&b.version));
    Ok(all)
}

/// Without an explicit map, apply exactly the same resolution as Client::open.
pub fn version_facts(version: &str, map: Option<&Path>) -> Result<VersionFacts> {
    let Some(path) = map else {
        return external::runtime(version).map(|c| facts(version, c));
    };
    let mut selected = Compat::for_version(version).ok();
    external::releases(Some(path), |v, c| {
        if v == version {
            selected = Some(c);
        }
    })?;
    selected
        .map(|c| facts(version, c))
        .ok_or_else(|| Error::Contract(format!("NVIDIA {version}: no exact measured ABI")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_driver_keeps_its_identity_and_reference() {
        let map = Some(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tools/abi.map"
        )));
        let all = recognized_versions(map).unwrap();
        for (version, reference) in [("620.73.04", "620.73.04"), ("621.73.07", "620.73.04")] {
            let f = version_facts(version, map).unwrap();
            assert_eq!(f.version, version);
            assert_eq!(f.abi_reference, reference);
            assert!(all
                .iter()
                .any(|v| v.version == version && v.abi_reference == reference));
        }
        assert!(version_facts("621.73.*", map).is_err());
        assert!(version_facts("620.73.04", Some(Path::new(""))).is_err());
    }
}
