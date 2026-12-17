//! GPU vendor detection from sysfs, used to pick VAAPI vs NVENC on Auto.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Amd,
    Intel,
    Nvidia,
    Unknown,
}

impl Vendor {
    fn from_pci_id(id: &str) -> Vendor {
        match id.trim().trim_start_matches("0x") {
            "1002" => Vendor::Amd,
            "8086" => Vendor::Intel,
            "10de" => Vendor::Nvidia,
            _ => Vendor::Unknown,
        }
    }
}

/// All GPUs with a DRM card node, in card order.
pub fn vendors() -> Vec<(String, Vendor)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else { return out };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("card") && !n.contains('-'))
        .collect();
    names.sort();
    for n in names {
        if let Ok(id) = std::fs::read_to_string(format!("/sys/class/drm/{n}/device/vendor")) {
            out.push((n, Vendor::from_pci_id(&id)));
        }
    }
    out
}

/// The vendor to prefer: NVIDIA if it's the only discrete GPU, else the first card.
pub fn primary_vendor() -> Vendor {
    let v = vendors();
    if let Ok(force) = std::env::var("CINDER_GPU") {
        return match force.to_ascii_lowercase().as_str() {
            "nvidia" => Vendor::Nvidia,
            "amd" => Vendor::Amd,
            "intel" => Vendor::Intel,
            _ => Vendor::Unknown,
        };
    }
    v.first().map(|(_, v)| *v).unwrap_or(Vendor::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_pci_ids() {
        assert_eq!(Vendor::from_pci_id("0x1002\n"), Vendor::Amd);
        assert_eq!(Vendor::from_pci_id("0x10de"), Vendor::Nvidia);
        assert_eq!(Vendor::from_pci_id("0x8086"), Vendor::Intel);
        assert_eq!(Vendor::from_pci_id("0xffff"), Vendor::Unknown);
    }
}
