use crate::oci::platform_for_triple;

pub const BRIDGE_TARGETS: &[&str] = &[
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-gnu",
];

pub fn canonical_target(host: &str) -> &str {
    match host {
        "x86_64-unknown-macos" => "x86_64-apple-darwin",
        "aarch64-unknown-macos" => "aarch64-apple-darwin",
        "x86_64-unknown-windows-msvc" => "x86_64-pc-windows-gnu",
        other => other,
    }
}

pub fn is_supported(target: &str) -> bool {
    BRIDGE_TARGETS.contains(&canonical_target(target))
}

pub fn platform(target: &str) -> Option<(String, String)> {
    if !is_supported(target) {
        return None;
    }
    platform_for_triple(target)
}

#[cfg(test)]
mod tests {
    use super::BRIDGE_TARGETS;

    #[test]
    fn target_list_matches_the_farm_checklist() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.github/scripts/bridge-targets.txt");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let listed: Vec<&str> = text.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
        assert_eq!(listed, BRIDGE_TARGETS);
    }

    #[test]
    fn every_target_has_an_oci_platform() {
        for target in BRIDGE_TARGETS {
            let platform = super::platform(target)
                .unwrap_or_else(|| panic!("no OCI platform for {target}"));
            assert!(!platform.0.is_empty() && !platform.1.is_empty());
        }
    }
}
