//! The srpls release Muxus runs (`server/src/sr-language/release.ts`). The program is downloaded
//! from its GitHub release on first use and checked against the digests below, so a changed or
//! swapped file is never run.
//!
//! `python3 hack/srpls-pin.py <version>` pins another release (`hack/srpls-pin.mjs` in the
//! TypeScript): it reads the digests from the release, checks them against the ones GitHub
//! keeps, and rewrites the version and the table below.

use muxus_core::platform::Platform;

pub const SRPLS_VERSION: &str = "0.1.8";

const SRPLS_SHA256: &[(&str, &str)] = &[
    (
        "srpls-darwin-amd64",
        "ef4535085ce326f847ce0f028e76a9187230cdd7c9b675afadcbf26a06f7034f",
    ),
    (
        "srpls-darwin-arm64",
        "f1048909b8966d8c5d0e05048852d1c0c2471d7305ce2d351902a4d3f8e74ade",
    ),
    (
        "srpls-linux-amd64",
        "c1a04a3a14fd3c4882e1357d5bb3000c5ca3bdeae85210bb5d4f3ffca81e94f1",
    ),
    (
        "srpls-linux-arm64",
        "21f053c9ac7a04bf577b116300827b5da37c36bca2f3324e945e65919758d54a",
    ),
    (
        "srpls-windows-amd64.exe",
        "506ce4fb384af75cbf0c68fffc12a8821c0f6a00845610e68d667a2ecbc564bf",
    ),
    (
        "srpls-windows-arm64.exe",
        "5a83b4afd19d864a146c72b4811f407384d130dfa6a07e8eebd1c8164eef191d",
    ),
];

/// A file of the srpls release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrplsAsset {
    pub name: String,
    pub url: String,
    pub sha256: String,
}

/// The release file for a system, or `None` when srpls has none. `arch` is Node's name for the
/// CPU (`x64`, `arm64`).
pub fn srpls_asset_for(platform: Platform, arch: &str) -> Option<SrplsAsset> {
    let os = match platform {
        Platform::MacOs => "darwin",
        Platform::Linux => "linux",
        Platform::Windows => "windows",
        Platform::FreeBsd | Platform::Other => return None,
    };
    let cpu = match arch {
        "x64" => "amd64",
        "arm64" => "arm64",
        _ => return None,
    };
    let name = format!(
        "srpls-{os}-{cpu}{}",
        if os == "windows" { ".exe" } else { "" }
    );
    let (_, sha256) = SRPLS_SHA256.iter().find(|(asset, _)| *asset == name)?;
    Some(SrplsAsset {
        url: format!("https://github.com/srl-labs/srpls/releases/download/v{SRPLS_VERSION}/{name}"),
        sha256: (*sha256).to_string(),
        name,
    })
}

/// The release file for this computer.
pub fn srpls_asset() -> Option<SrplsAsset> {
    srpls_asset_for(Platform::current(), crate::updater::feed::node_arch())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_release_file_of_every_system_muxus_is_built_for() {
        let linux = srpls_asset_for(Platform::Linux, "x64").unwrap();
        assert_eq!(linux.name, "srpls-linux-amd64");
        assert_eq!(
            linux.url,
            format!(
                "https://github.com/srl-labs/srpls/releases/download/v{SRPLS_VERSION}/srpls-linux-amd64"
            )
        );
        assert_eq!(linux.sha256.len(), 64);
        assert_eq!(
            srpls_asset_for(Platform::Windows, "arm64").unwrap().name,
            "srpls-windows-arm64.exe"
        );
        assert_eq!(
            srpls_asset_for(Platform::MacOs, "arm64").unwrap().name,
            "srpls-darwin-arm64"
        );
        assert_eq!(srpls_asset_for(Platform::FreeBsd, "x64"), None);
        assert_eq!(srpls_asset_for(Platform::Linux, "ia32"), None);
        for (name, digest) in SRPLS_SHA256 {
            assert!(
                digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{name}"
            );
        }
    }
}
