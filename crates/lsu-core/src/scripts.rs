//! The bash library plugins source, and what earlier versions left behind in
//! an install.

use std::fs;
use std::path::PathBuf;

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
    if layout.target.join(".git").exists() {
        return;
    }
    let lib = layout.target.join("lib");
    let _ = fs::remove_file(lib.join("lsu-common.sh"));
    let _ = fs::remove_dir(lib);

    // The modules install.sh downloaded. The user's own, in modules/local/,
    // are theirs to remove.
    let modules = layout.target.join("modules");
    for file in fs::read_dir(&modules).into_iter().flatten().flatten() {
        let path = file.path();
        if path.is_file()
            && (path.extension().is_some_and(|e| e == "sh") || file.file_name() == "index")
        {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir(modules);
}

/// The user's own bash modules from before plugins, which no longer run.
pub fn old_local_modules(layout: &Layout) -> Vec<PathBuf> {
    fs::read_dir(layout.target.join("modules/local"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "sh"))
        .collect()
}

pub fn common_lib() -> &'static str {
    COMMON_LIB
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

    #[test]
    fn downloaded_modules_go_and_the_users_own_stay() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        let modules = dir.path().join("modules");
        fs::create_dir_all(modules.join("local")).unwrap();
        for name in ["index", "simhub.sh", "local/mine.sh"] {
            fs::write(modules.join(name), "").unwrap();
        }

        remove_retired(&layout);
        assert!(!modules.join("index").exists() && !modules.join("simhub.sh").exists());
        assert_eq!(old_local_modules(&layout), [modules.join("local/mine.sh")]);
    }
}
