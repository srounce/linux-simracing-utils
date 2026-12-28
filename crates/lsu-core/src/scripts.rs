//! The bash library plugins source, and what is left to clear out of bin/.

use std::fs;

use anyhow::{Context as _, Result};

use crate::layout::Layout;

const COMMON_LIB: &str = include_str!("../../../lib/lsu-common.sh");

/// Scripts install.sh and earlier versions wrote, which the `run`,
/// `launchers` and `hidraw` commands replace.
const RETIRED: &[&str] = &[
    "lsu-launch-wrapper",
    "lsu-winehub-manager",
    "lsu-update-launchers",
    "hidraw-device",
];

pub fn remove_retired_scripts(layout: &Layout) {
    for name in RETIRED {
        let _ = fs::remove_file(layout.bin.join(name));
    }
}

pub fn common_lib() -> &'static str {
    COMMON_LIB
}

pub fn install_common_lib(layout: &Layout) -> Result<()> {
    fs::create_dir_all(&layout.lib)?;
    let path = layout.common_lib();
    fs::write(&path, COMMON_LIB).with_context(|| format!("writing {}", path.display()))
}
