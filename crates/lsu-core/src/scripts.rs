//! The bash helpers written into the install: the launch wrapper and its
//! companions in bin/, and the library the plugins source.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context as _, Result};

use crate::layout::Layout;

const COMMON_LIB: &str = include_str!("../../../lib/lsu-common.sh");

/// Scripts with the install's paths baked in, as `@NAME@` placeholders.
const TEMPLATES: &[(&str, &str)] = &[
    (
        "lsu-launch-wrapper",
        include_str!("../assets/lsu-launch-wrapper.sh"),
    ),
    (
        "lsu-winehub-manager",
        include_str!("../assets/lsu-winehub-manager.sh"),
    ),
    (
        "lsu-update-launchers",
        include_str!("../assets/lsu-update-launchers.sh"),
    ),
];

/// Finds its own paths at run time, so it is written as is.
const HIDRAW_DEVICE: &str = include_str!("../assets/hidraw-device.sh");

fn render(template: &str, layout: &Layout) -> String {
    let path = |p: &Path| p.display().to_string();

    template
        .replace("@WINEPREFIX@", &path(&layout.pfx))
        .replace("@BINDIR@", &path(&layout.bin))
        .replace("@TARGET_DIR@", &path(&layout.target))
        .replace("@LOGDIR@", &path(&layout.log))
        .replace("@VARDIR@", &path(&layout.var))
}

fn write_executable(path: &Path, content: &str) -> Result<()> {
    fs::write(path, content).with_context(|| format!("writing {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

pub fn install_bin_scripts(layout: &Layout) -> Result<()> {
    fs::create_dir_all(&layout.bin)?;
    for (name, template) in TEMPLATES {
        write_executable(&layout.bin.join(name), &render(template, layout))?;
    }
    write_executable(&layout.bin.join("hidraw-device"), HIDRAW_DEVICE)
}

pub fn common_lib() -> &'static str {
    COMMON_LIB
}

pub fn install_common_lib(layout: &Layout) -> Result<()> {
    fs::create_dir_all(&layout.lib)?;
    let path = layout.common_lib();
    fs::write(&path, COMMON_LIB).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_render_fully() {
        let layout = Layout::portable("/opt/lsu".into());
        for (name, template) in TEMPLATES {
            let script = render(template, &layout);
            let leftover = script.split('@').any(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            });
            assert!(!leftover, "{name} has an unknown placeholder");
            assert!(script.starts_with("#!/usr/bin/env bash\n"));
        }
        let wrapper = render(TEMPLATES[0].1, &layout);
        assert!(wrapper.contains(r#"export WINEPREFIX="/opt/lsu/pfx""#));
        assert!(wrapper.contains(r#"exec "/opt/lsu/bin/wine" "$@""#));
    }
}
