//! Making the generic FHS Wine release run on NixOS, where neither its ELF
//! interpreter nor the system libraries it loads exist at the usual paths.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::symlink;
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

fn is_elf(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && magic == *b"\x7fELF"
}

/// Resolves the pinned library set plus glibc and patchelf, patches the
/// release executables' interpreter to the pinned glibc's loader, and returns
/// the library search path for the bin/ wrappers.
pub fn setup_wine_runtime(ctx: &Ctx) -> Result<String> {
    let nix = which_in("nix", &ctx.path_env()).context("nix is not on PATH")?;
    let flakeref = format!("github:NixOS/nixpkgs/{NIXPKGS_REV}");
    let rootdir = ctx.layout.var.join(".wine-libs");
    let compat = rootdir.join("compat");

    if rootdir.exists() {
        fs::remove_dir_all(&rootdir)?;
    }
    fs::create_dir_all(&compat)?;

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
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("dep"))
        })
        .collect();
    links.sort();

    let mut lib_dirs: Vec<String> = Vec::new();
    let mut loader = None;
    let mut patchelf = None;

    for link in links {
        let root = link.canonicalize()?;

        // glibc stays out of LD_LIBRARY_PATH: the patched loader finds its own
        // libc, and host programs spawned by wine keep the host's.
        if root.join(LOADER).exists() {
            loader = Some(root.join(LOADER));
            continue;
        }
        if root.join("bin/patchelf").is_file() {
            patchelf = Some(root.join("bin/patchelf"));
            continue;
        }

        let lib = root.join("lib");
        if !lib.is_dir() {
            continue;
        }

        // The release links against Debian's libpcap soname, which nixpkgs
        // does not provide.
        let pcap = lib.join("libpcap.so.1");
        if pcap.exists() {
            symlink(&pcap, compat.join("libpcap.so.0.8"))?;
        }
        lib_dirs.push(lib.display().to_string());
    }

    let (Some(loader), Some(patchelf)) = (loader, patchelf) else {
        bail!("glibc or patchelf missing from the nix build");
    };
    if lib_dirs.is_empty() {
        bail!("no libraries in the nix build");
    }

    for entry in fs::read_dir(ctx.layout.wine_dir().join("bin"))? {
        let file = entry?.path();
        if !file.is_file() || !is_elf(&file) {
            continue;
        }
        // patchelf grows the file on every pass, which ends in a binary that
        // crashes, so one that already has the loader is left alone.
        let current = ctx
            .cmd(&patchelf)
            .arg("--print-interpreter")
            .arg(&file)
            .output();
        if current.is_ok_and(|o| Path::new(String::from_utf8_lossy(&o.stdout).trim()) == loader) {
            continue;
        }
        let mut patch = ctx.cmd(&patchelf);
        patch.arg("--set-interpreter").arg(&loader).arg(&file);
        if !ctx.run(&mut patch) {
            bail!("patchelf failed on {}", file.display());
        }
    }

    Ok(format!("{}:{}", compat.display(), lib_dirs.join(":")))
}
