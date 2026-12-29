//! The bash library plugins source, and what earlier versions left behind in
//! an install.

use std::fs;
use std::path::{Path, PathBuf};

use crate::layout::Layout;

const COMMON_LIB: &str = include_str!("../../../lib/lsu-common.sh");

/// Scripts install.sh and earlier versions wrote, which the `run`, `fix` and
/// `hidraw` commands replace.
const RETIRED: &[&str] = &[
    "lsu-launch-wrapper",
    "lsu-winehub-manager",
    "lsu-update-launchers",
    "hidraw-device",
];

/// Removes what no longer belongs in an install. In a git clone that was
/// used as the install folder, lib/ is part of the checkout and stays.
pub fn remove_retired(layout: &Layout) {
    for name in RETIRED {
        let _ = fs::remove_file(layout.bin.join(name));
    }
    if !layout.target.join(".git").exists() {
        let lib = layout.target.join("lib");
        let _ = fs::remove_file(lib.join("lsu-common.sh"));
        let _ = fs::remove_dir(lib);
    }
}

pub fn common_lib() -> &'static str {
    COMMON_LIB
}

/// The library as a file in `dir`, for API 1 modules, which source `LSU_LIB`.
pub fn common_lib_file(dir: &Path) -> PathBuf {
    let path = dir.join("lsu-common.sh");
    if !path.exists() {
        let _ = fs::write(&path, COMMON_LIB);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_library_goes_unless_it_is_a_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        let lib = dir.path().join("lib/lsu-common.sh");
        fs::create_dir_all(lib.parent().unwrap()).unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(&lib, "").unwrap();

        remove_retired(&layout);
        assert!(lib.exists());

        fs::remove_dir(dir.path().join(".git")).unwrap();
        remove_retired(&layout);
        assert!(!dir.path().join("lib").exists());
    }
}
