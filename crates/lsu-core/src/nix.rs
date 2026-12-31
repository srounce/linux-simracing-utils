//! Making the generic FHS Wine release run on NixOS, where neither its ELF
//! interpreter nor the system libraries it loads exist at the usual paths.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::layout::which_in;

const NIXPKGS_REV: &str = "dc5d91f840324650bac8c379428c7037a416959a";

/// One entry per soname the release binaries reference (DT_NEEDED plus dlopen
/// strings). Resolved against the pinned revision, since the system's own
/// Wine would track a library set the release was never built against.
const LIBS: &[&str] = &[
    "alsa-lib",
    "cups^lib",
    "dbus^lib",
    "fontconfig^lib",
    "freetype",
    "glib^out",
    "gnutls^out",
    "gst_all_1.gstreamer^out",
    "gst_all_1.gst-plugins-base",
    "krb5^lib",
    "libglvnd",
    "libgphoto2",
    "libpcap^lib",
    "libpulseaudio",
    "libusb1",
    "libv4l",
    "libxkbcommon",
    "ocl-icd",
    "pcsclite^lib",
    "SDL2",
    "systemdLibs",
    "unixODBC",
    "vulkan-loader",
    "wayland",
    "xorg.libX11",
    "xorg.libXcomposite",
    "xorg.libXcursor",
    "xorg.libXext",
    "xorg.libXfixes",
    "xorg.libXi",
    "xorg.libXinerama",
    "xorg.libXrandr",
    "xorg.libXrender",
    "xorg.libXxf86vm",
];

const LOADER: &str = "lib/ld-linux-x86-64.so.2";

/// The release links against Debian's libpcap soname, nixpkgs has this one.
const PCAP_DEBIAN: &str = "libpcap.so.0.8";
const PCAP: &str = "libpcap.so.1";

/// Whether `path` is a 64-bit ELF file, the only class the pinned set serves.
fn is_elf64(path: &Path) -> bool {
    let mut ident = [0u8; 5];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut ident))
        .is_ok()
        && ident == *b"\x7fELF\x02"
}

/// Every 64-bit ELF file under `dir`. Symlinks are not followed.
fn elf_files(dir: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            elf_files(&entry.path(), found)?;
        } else if kind.is_file() && is_elf64(&entry.path()) {
            found.push(entry.path());
        }
    }
    Ok(())
}

/// Whether `bytes` holds `soname` as a whole string, which covers DT_NEEDED
/// entries and the names passed to dlopen alike.
fn references(bytes: &[u8], mut soname: impl FnMut(&str) -> bool) -> bool {
    bytes
        .split(|b| *b == 0)
        .filter(|s| s.len() < 256)
        .any(|s| std::str::from_utf8(s).is_ok_and(&mut soname))
}

/// `current` without the store paths of an earlier pass, then `lib_dirs`, so
/// that entries of Wine's own such as $ORIGIN are kept.
fn merged_rpath(current: &str, lib_dirs: &[String]) -> String {
    current
        .split(':')
        .filter(|entry| !entry.is_empty() && !entry.starts_with("/nix/store/"))
        .chain(lib_dirs.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(":")
}

/// What patchelf prints for `flag`, empty when the file has no such thing.
fn print(ctx: &Ctx, patchelf: &Path, flag: &str, file: &Path) -> Result<String> {
    let printed = ctx.stdout(ctx.cmd(patchelf).arg(flag).arg(file))?;
    Ok(printed.trim().to_owned())
}

/// Resolves the pinned library set plus glibc and patchelf, then points the
/// release at them: loader and rpath for its executables, rpath for the
/// modules that load system libraries.
pub fn setup_wine_runtime(ctx: &Ctx) -> Result<()> {
    let nix = which_in("nix", &ctx.path_env()).context("nix not found on PATH")?;
    let flakeref = format!("github:NixOS/nixpkgs/{NIXPKGS_REV}");
    let rootdir = ctx.layout.var.join(".wine-libs");

    if rootdir.exists() {
        fs::remove_dir_all(&rootdir)?;
    }
    fs::create_dir_all(&rootdir)?;

    // The out-links double as GC roots, so the store paths survive collection.
    let mut build = ctx.cmd(nix);
    build
        .args([
            "--extra-experimental-features",
            "nix-command flakes",
            "build",
        ])
        .arg("--out-link")
        .arg(rootdir.join("dep"));
    for attr in LIBS.iter().chain(&["glibc^out", "patchelf"]) {
        build.arg(format!("{flakeref}#{attr}"));
    }
    if !ctx.run(&mut build) {
        bail!("nix build failed");
    }

    let mut links: Vec<PathBuf> = fs::read_dir(&rootdir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    links.sort();

    let mut lib_dirs: Vec<String> = Vec::new();
    let mut sonames: HashSet<String> = HashSet::new();
    let mut loader = None;
    let mut patchelf = None;

    for link in links {
        let root = link.canonicalize()?;

        // glibc stays out of the rpath: the patched loader finds its own libc.
        if root.join(LOADER).exists() {
            loader = Some(root.join(LOADER));
            continue;
        }
        if root.join("bin/patchelf").is_file() {
            patchelf = Some(root.join("bin/patchelf"));
            continue;
        }

        let lib = root.join("lib");
        let Ok(entries) = fs::read_dir(&lib) else {
            continue;
        };
        sonames.extend(
            entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|name| name.contains(".so")),
        );
        lib_dirs.push(lib.display().to_string());
    }

    let (Some(loader), Some(patchelf)) = (loader, patchelf) else {
        bail!("glibc or patchelf not found in the nix build output");
    };
    if lib_dirs.is_empty() {
        bail!("no libraries found in the nix build output");
    }
    let rename_pcap = sonames.contains(PCAP);

    let mut files = Vec::new();
    elf_files(&ctx.layout.wine_dir(), &mut files)?;
    files.sort();

    for file in files {
        let interpreter = print(ctx, &patchelf, "--print-interpreter", &file)?;
        let executable = !interpreter.is_empty();
        let bytes = fs::read(&file)?;
        let wants_pcap = rename_pcap && references(&bytes, |s| s == PCAP_DEBIAN);
        if !executable && !wants_pcap && !references(&bytes, |s| sonames.contains(s)) {
            continue;
        }

        // patchelf grows the file on every pass, which ends in a binary that
        // crashes, so each file gets one pass and none once it is as wanted.
        let current = print(ctx, &patchelf, "--print-rpath", &file)?;
        let rpath = merged_rpath(&current, &lib_dirs);
        if current == rpath && (!executable || Path::new(&interpreter) == loader) {
            continue;
        }

        let mut patch = ctx.cmd(&patchelf);
        if executable {
            patch.arg("--set-interpreter").arg(&loader);
        }
        // DT_RPATH, as a module without a path of its own inherits the
        // executable's DT_RPATH for what it dlopens, but never its DT_RUNPATH.
        patch.args(["--force-rpath", "--set-rpath", &rpath]);
        if wants_pcap {
            patch.args(["--replace-needed", PCAP_DEBIAN, PCAP]);
        }
        if !ctx.run(patch.arg(&file)) {
            bail!("patchelf failed on {}", file.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> Vec<String> {
        vec![
            "/nix/store/aaa-alsa/lib".to_owned(),
            "/nix/store/bbb-x11/lib".to_owned(),
        ]
    }

    #[test]
    fn rpath_is_the_pinned_dirs_after_wines_own_entries() {
        assert_eq!(
            merged_rpath("", &dirs()),
            "/nix/store/aaa-alsa/lib:/nix/store/bbb-x11/lib"
        );
        assert_eq!(
            merged_rpath("$ORIGIN:$ORIGIN/../lib", &dirs()),
            "$ORIGIN:$ORIGIN/../lib:/nix/store/aaa-alsa/lib:/nix/store/bbb-x11/lib"
        );
    }

    #[test]
    fn a_patched_rpath_is_left_as_it_is() {
        for current in ["", "$ORIGIN"] {
            let once = merged_rpath(current, &dirs());
            assert_eq!(merged_rpath(&once, &dirs()), once);
        }
    }

    #[test]
    fn store_paths_of_another_pin_are_dropped() {
        assert_eq!(
            merged_rpath("$ORIGIN:/nix/store/old-alsa/lib", &dirs()),
            "$ORIGIN:/nix/store/aaa-alsa/lib:/nix/store/bbb-x11/lib"
        );
    }

    #[test]
    fn finds_a_soname_as_a_whole_string_only() {
        let x11 = |s: &str| s == "libX11.so.6";
        assert!(references(b"\x7fELF\0libc.so.6\0libX11.so.6\0", x11));
        assert!(!references(b"\x7fELF\0libX11.so.6.4\0libc.so.6\0", x11));
        assert!(!references(b"\x7fELF\0", x11));
    }

    #[test]
    fn collects_64_bit_elf_files_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let unix = dir.path().join("lib/wine/x86_64-unix");
        fs::create_dir_all(&unix).unwrap();
        fs::write(unix.join("ntdll.so"), b"\x7fELF\x02\x01").unwrap();
        fs::write(unix.join("old.so"), b"\x7fELF\x01\x01").unwrap();
        fs::write(dir.path().join("lib/kernel32.dll"), b"MZ\x90\0\x03").unwrap();
        std::os::unix::fs::symlink("ntdll.so", unix.join("link.so")).unwrap();

        let mut found = Vec::new();
        elf_files(dir.path(), &mut found).unwrap();
        assert_eq!(found, [unix.join("ntdll.so")]);
    }
}
