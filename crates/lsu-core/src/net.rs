//! Downloads, archive extraction and upstream version lookups.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use anyhow::{bail, Context as _, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::frontend::Cancelled;
use crate::stop::Stop;

// A request blocks in the network where no signal reaches it, so each runs
// off the caller's thread and a stop returns without waiting for it.

pub fn get_string(url: &str, stop: &Stop) -> Result<String> {
    let address = url.to_owned();
    stop.off_thread(move || -> Result<String> { Ok(ureq::get(&address).call()?.into_string()?) })?
}

/// Downloads `url` to `dest`, which is removed again when it fails or the
/// run is stopped.
pub fn download(url: &str, dest: &Path, stop: &Stop) -> Result<()> {
    // Opened here: a request left behind by a stop must not create it later.
    let mut file = File::create(dest).with_context(|| format!("creating {}", dest.display()))?;
    let (address, reading) = (url.to_owned(), stop.clone());
    let fetched = stop.off_thread(move || -> Result<()> {
        let body = ureq::get(&address).call()?.into_reader();
        io::copy(&mut reading.reader(body), &mut file)?;
        Ok(())
    });
    let fetched = match fetched {
        Ok(_) if stop.raised() => Err(Cancelled.into()),
        Ok(result) => result.with_context(|| format!("downloading {url}")),
        Err(Cancelled) => Err(Cancelled.into()),
    };
    if fetched.is_err() {
        let _ = fs::remove_file(dest);
    }
    fetched
}

/// The HTTP status a HEAD request for `url` ends on, `None` when offline.
pub fn head_status(url: &str, stop: &Stop) -> Option<u16> {
    let address = url.to_owned();
    stop.off_thread(move || match ureq::head(&address).call() {
        Ok(response) => Some(response.status()),
        Err(ureq::Error::Status(code, _)) => Some(code),
        Err(_) => None,
    })
    .ok()
    .flatten()
}

fn get_json(url: &str, stop: &Stop) -> Option<Value> {
    serde_json::from_str(&get_string(url, stop).ok()?).ok()
}

fn tag_name(release: &Value) -> Option<String> {
    release["tag_name"].as_str().map(str::to_owned)
}

// Each lookup gives `None` when the release data cannot be fetched, which
// callers treat as "version unknown" rather than fatal. A stopped run gets
// `None` too, and ends at its next check.

/// The newest full release.
pub fn github_latest_tag(repo: &str, stop: &Stop) -> Option<String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    tag_name(&get_json(&url, stop)?)
}

/// The newest release of any kind, prereleases included.
pub fn github_newest_tag(repo: &str, stop: &Stop) -> Option<String> {
    let url = format!("https://api.github.com/repos/{repo}/releases");
    tag_name(get_json(&url, stop)?.get(0)?)
}

/// The first asset of the release tagged `tag`.
pub fn github_release_asset_url(repo: &str, tag: &str, stop: &Stop) -> Option<String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/tags/{tag}");
    let release = get_json(&url, stop)?;
    release["assets"][0]["browser_download_url"]
        .as_str()
        .map(str::to_owned)
}

pub fn sha256_hex(path: &Path) -> Result<String> {
    hash(path, &Stop::never())
}

fn hash(path: &Path, stop: &Stop) -> Result<String> {
    let mut file = stop.reader(File::open(path)?);
    let mut hasher = Sha256::new();
    let read = io::copy(&mut file, &mut hasher);
    stop.check()?;
    read?;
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
/// links inside the archive resolve, then moved into place. A stop ends the
/// unpacking, and nothing has reached `dest` by then.
pub fn extract_stripped(
    archive: &Path,
    compression: Compression,
    dest: &Path,
    stop: &Stop,
) -> Result<()> {
    let file = stop.reader(File::open(archive)?);
    let reader: Box<dyn Read> = match compression {
        Compression::Gzip => Box::new(flate2::read::GzDecoder::new(file)),
        Compression::Xz => Box::new(xz2::read::XzDecoder::new(file)),
    };

    let parent = dest.parent().context("extraction target has no parent")?;
    fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".lsu-extract.")
        .tempdir_in(parent)?;

    let unpacked = tar::Archive::new(reader).unpack(staging.path());
    stop.check()?;
    unpacked.with_context(|| format!("extracting {}", archive.display()))?;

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
pub fn verify_checksum(file: &Path, sums: &str, stop: &Stop) -> Result<()> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .context("file has no name")?;
    let Some(expected) = checksum_for(sums, name) else {
        bail!("no checksum listed for {name}");
    };
    let actual = hash(file, stop)?;
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("checksum mismatch for {name}: expected {expected}, got {actual}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::frontend::is_cancel;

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

        let stopped = Stop::new();
        stopped.raise();
        let cut_short = extract_stripped(&archive, Compression::Gzip, &dest, &stopped);
        assert!(is_cancel(&cut_short.unwrap_err()));
        assert!(dest.join("bin/stale").exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);

        extract_stripped(&archive, Compression::Gzip, &dest, &Stop::never()).unwrap();
        assert_eq!(fs::read_to_string(dest.join("bin/tool")).unwrap(), "x");
        assert_eq!(fs::read_to_string(dest.join("README")).unwrap(), "y");
        assert!(dest.join("keep").exists());
        assert!(!dest.join("bin/stale").exists());
    }

    /// A server that sends the start of a large body and then stalls for as
    /// long as the test runs.
    fn stalling_server() -> (String, mpsc::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let (release, held) = mpsc::channel::<()>();
        thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = peer.read(&mut request);
            let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n";
            let _ = peer.write_all(head.as_bytes());
            let _ = peer.write_all(&[b'x'; 4096]);
            let _ = peer.flush();
            let _ = held.recv();
        });
        (url, release)
    }

    #[test]
    fn a_stop_ends_a_stalled_download_and_removes_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("file");
        let (url, _release) = stalling_server();

        let stop = Stop::new();
        let raiser = stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            raiser.raise();
        });
        let started = Instant::now();
        let stopped = download(&url, &dest, &stop).unwrap_err();
        assert!(is_cancel(&stopped), "{stopped:#}");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!dest.exists());

        assert!(is_cancel(&get_string(&url, &stop).unwrap_err()));
        assert_eq!(head_status(&url, &stop), None);
    }

    #[test]
    fn a_download_that_fails_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("file");
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", closed.local_addr().unwrap());
        drop(closed);

        for stop in [Stop::never(), Stop::new()] {
            let failed = download(&url, &dest, &stop).unwrap_err();
            assert!(!is_cancel(&failed));
            assert!(!dest.exists());
        }
    }
}
