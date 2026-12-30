//! The bundled cabextract, which winetricks unpacks installers with: a static
//! build that .github/workflows/tools.yml publishes as a release of this repo.

use std::path::PathBuf;

use anyhow::Result;

use crate::bundled::Tool;
use crate::context::Ctx;
use crate::layout::Layout;
use crate::self_update;

// tools.yml reads TAG and SHA256 from these lines and refuses to publish a
// build that differs.
pub const VERSION: &str = "1.11";
const TAG: &str = "tools-cabextract-1.11";
const SHA256: &str = "0895809f827a864fd5b3cd9df937ea31f53c20806c06f5be371b33c4a161082c";
const ASSET: &str = "cabextract-x86_64-linux";

const TOOL: Tool = Tool {
    label: "cabextract",
    file: "cabextract",
    version: VERSION,
    sha256: SHA256,
};

/// Where the pinned build is published.
pub fn url() -> String {
    let repo = self_update::repo();
    format!("https://github.com/{repo}/releases/download/{TAG}/{ASSET}")
}

/// The bundled cabextract, which installs made before lsu shipped one lack.
pub fn bundled(layout: &Layout) -> Result<PathBuf> {
    TOOL.require(layout)
}

/// The pinned version when the copy in the install is that build.
pub fn installed_version(ctx: &Ctx) -> Option<String> {
    TOOL.installed_version(&ctx.layout)
}

/// Installs the pinned cabextract from `url`, or replaces a copy that is not it.
pub fn install(ctx: &Ctx, url: &str) -> Result<()> {
    TOOL.install(ctx, url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tag_names_the_version() {
        assert!(TAG.starts_with(&format!("tools-cabextract-{VERSION}")));
        assert!(url().ends_with(&format!("/releases/download/{TAG}/{ASSET}")));
    }
}
