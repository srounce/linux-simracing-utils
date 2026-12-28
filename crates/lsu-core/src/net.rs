//! Downloads, archive extraction and upstream version lookups.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use anyhow::{bail, Context as _, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn get_string(url: &str) -> Result<String> {
    Ok(ureq::get(url).call()?.into_string()?)
}

pub fn download(url: &str, dest: &Path) -> Result<()> {
    let mut reader = ureq::get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?
        .into_reader();
    let mut file = File::create(dest).with_context(|| format!("creating {}", dest.display()))?;
    io::copy(&mut reader, &mut file).with_context(|| format!("downloading {url}"))?;
    Ok(())
}

/// The HTTP status a HEAD request for `url` ends on, `None` when offline.
pub fn head_status(url: &str) -> Option<u16> {
    match ureq::head(url).call() {
        Ok(response) => Some(response.status()),
        Err(ureq::Error::Status(code, _)) => Some(code),
        Err(_) => None,
    }
}

fn get_json(url: &str) -> Option<Value> {
    serde_json::from_str(&get_string(url).ok()?).ok()
}

fn tag_name(release: &Value) -> Option<String> {
    release["tag_name"].as_str().map(str::to_owned)
}

// Each lookup gives `None` when the release data cannot be fetched, which
// callers treat as "version unknown" rather than fatal.

/// The newest full release.
pub fn github_latest_tag(repo: &str) -> Option<String> {
    tag_name(&get_json(&format!(
        "https://api.github.com/repos/{repo}/releases/latest"
    ))?)
}

/// The newest release of any kind, prereleases included.
pub fn github_newest_tag(repo: &str) -> Option<String> {
    let releases = get_json(&format!("https://api.github.com/repos/{repo}/releases"))?;
    tag_name(releases.get(0)?)
}

/// The first asset of the release tagged `tag`.
pub fn github_release_asset_url(repo: &str, tag: &str) -> Option<String> {
    let release = get_json(&format!(
        "https://api.github.com/repos/{repo}/releases/tags/{tag}"
    ))?;
    release["assets"][0]["browser_download_url"]
        .as_str()
        .map(str::to_owned)
}

pub fn sha256_hex(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The hash a `sha256sum`-style listing gives for `name`.
pub fn checksum_for<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then_some(hash)
    })
}

pub enum Compression {
    Gzip,
    Xz,
}

/// Unpacks a tarball into `dest` without its top-level directory, like
/// `tar --strip-components=1`. It is unpacked whole next to `dest` first, so
/// links inside the archive resolve, then moved into place.
pub fn extract_stripped(archive: &Path, compression: Compression, dest: &Path) -> Result<()> {
    let file = File::open(archive)?;
    let reader: Box<dyn Read> = match compression {
        Compression::Gzip => Box::new(flate2::read::GzDecoder::new(file)),
        Compression::Xz => Box::new(xz2::read::XzDecoder::new(file)),
    };

    let parent = dest.parent().context("extraction target has no parent")?;
    fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".lsu-extract.")
        .tempdir_in(parent)?;

    tar::Archive::new(reader)
        .unpack(staging.path())
        .with_context(|| format!("extracting {}", archive.display()))?;

    fs::create_dir_all(dest)?;
    for top in fs::read_dir(staging.path())? {
        let top = top?.path();
        if !top.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&top)? {
            let entry = entry?;
            let target = dest.join(entry.file_name());
            if target.is_dir() && !target.is_symlink() {
                fs::remove_dir_all(&target)?;
            }
            fs::rename(entry.path(), &target)
                .with_context(|| format!("moving {} into place", target.display()))?;
        }
    }
    Ok(())
}

/// Fails unless `file` matches its entry in the `sha256sum` listing `sums`.
pub fn verify_checksum(file: &Path, sums: &str) -> Result<()> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .context("file has no name")?;
    let Some(expected) = checksum_for(sums, name) else {
        bail!("no checksum listed for {name}");
    };
    let actual = sha256_hex(file)?;
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("checksum mismatch for {name}: expected {expected}, got {actual}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_checksum_line() {
        let sums = "aaa  other.tar.xz\nbbb  wine-x-amd64.tar.xz\nccc *star.bin\n";
        assert_eq!(checksum_for(sums, "wine-x-amd64.tar.xz"), Some("bbb"));
        assert_eq!(checksum_for(sums, "star.bin"), Some("ccc"));
        assert_eq!(checksum_for(sums, "x-amd64.tar.xz"), None);
    }

    #[test]
    fn extracts_without_top_level() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src/pkg-1.0");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::write(src.join("bin/tool"), "x").unwrap();
        fs::write(src.join("README"), "y").unwrap();

        let archive = dir.path().join("pkg.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        tar.append_dir_all("pkg-1.0", &src).unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let dest = dir.path().join("out");
        fs::create_dir_all(dest.join("bin")).unwrap();
        fs::write(dest.join("bin/stale"), "z").unwrap();
        fs::write(dest.join("keep"), "k").unwrap();

        extract_stripped(&archive, Compression::Gzip, &dest).unwrap();
        assert_eq!(fs::read_to_string(dest.join("bin/tool")).unwrap(), "x");
        assert_eq!(fs::read_to_string(dest.join("README")).unwrap(), "y");
        assert!(dest.join("keep").exists());
        assert!(!dest.join("bin/stale").exists());
    }
}
