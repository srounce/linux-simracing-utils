//! Programs lsu keeps in the install's bin/ at one pinned version, so nothing
//! depends on a copy from the system.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::layout::Layout;
use crate::net;
use crate::tr;

pub struct Tool {
    /// The name shown to the user.
    pub label: &'static str,
    /// The file name in bin/.
    pub file: &'static str,
    pub version: &'static str,
    pub sha256: &'static str,
}

impl Tool {
    fn path(&self, layout: &Layout) -> PathBuf {
        layout.bin.join(self.file)
    }

    fn is_pinned(&self, file: &Path) -> bool {
        net::sha256_hex(file).is_ok_and(|actual| actual.eq_ignore_ascii_case(self.sha256))
    }

    /// The copy in the install, which installs made before lsu shipped one lack.
    pub fn require(&self, layout: &Layout) -> Result<PathBuf> {
        let path = self.path(layout);
        if !path.is_file() {
            bail!(tr!(
                "The bundled {file} was not found in {dir}. Run `lsu install` to install it.",
                file = self.file,
                dir = layout.bin.display()
            ));
        }
        Ok(path)
    }

    /// The pinned version when the copy in the install is that release.
    pub fn installed_version(&self, layout: &Layout) -> Option<String> {
        self.is_pinned(&self.path(layout))
            .then(|| self.version.to_owned())
    }

    /// Downloads `url` to `dest`, executable, unless `dest` is already the
    /// pinned file. True when it was written. A download that differs is refused.
    fn ensure(&self, dest: &Path, url: &str, ctx: &Ctx) -> Result<bool> {
        if self.is_pinned(dest) {
            return Ok(false);
        }
        let dir = dest
            .parent()
            .context("the program has no parent directory")?;
        // Staged next to dest so the rename cannot cross filesystems.
        let staged = tempfile::NamedTempFile::new_in(dir)?;
        net::download(url, staged.path(), &ctx.stop)?;

        let actual = net::sha256_hex(staged.path())?;
        if !actual.eq_ignore_ascii_case(self.sha256) {
            bail!("checksum mismatch: expected {}, got {actual}", self.sha256);
        }
        fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o755))?;
        staged.persist(dest).map_err(|err| err.error)?;
        Ok(true)
    }

    /// Installs the pinned release from `url`, or replaces a copy that is not it.
    pub fn install(&self, ctx: &Ctx, url: &str) -> Result<()> {
        let (label, version) = (self.label, self.version);
        ctx.info(tr!("Checking for {label}...", label));
        let dest = self.path(&ctx.layout);
        let updating = dest.is_file();

        let written = self
            .ensure(&dest, url, ctx)
            .with_context(|| format!("installing {label} {version} from {url}"))?;

        ctx.success(match (written, updating) {
            (false, _) => tr!("{label} {version} is already installed.", label, version),
            (true, true) => tr!("Updated {label} to {version}.", label, version),
            (true, false) => tr!("Installed {label} {version}.", label, version),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    use super::*;
    use crate::frontend::testing::Scripted;

    /// Pinned to the sha256 of "hello".
    const TOOL: Tool = Tool {
        label: "Tool",
        file: "tool",
        version: "1",
        sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
    };

    /// Serves `body` to every request, and counts them.
    fn serve(body: &'static str) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/tool", listener.local_addr().unwrap());
        let served = Arc::new(AtomicUsize::new(0));
        let count = served.clone();
        thread::spawn(move || {
            for peer in listener.incoming() {
                let mut peer = peer.unwrap();
                let mut request = [0u8; 1024];
                let _ = peer.read(&mut request);
                count.fetch_add(1, Ordering::SeqCst);
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = peer.write_all(head.as_bytes());
                let _ = peer.write_all(body.as_bytes());
            }
        });
        (url, served)
    }

    fn files(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn installs_once_and_replaces_a_stale_copy() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::new([]);
        let ctx = Ctx::for_test(dir.path(), &ui);
        fs::create_dir_all(&ctx.layout.bin).unwrap();
        let dest = ctx.layout.bin.join("tool");
        let (url, served) = serve("hello");

        assert!(TOOL.require(&ctx.layout).is_err());
        assert_eq!(TOOL.installed_version(&ctx.layout), None);

        TOOL.install(&ctx, &url).unwrap();
        let installed = fs::metadata(&dest).unwrap();
        assert_eq!(installed.permissions().mode() & 0o777, 0o755);
        assert_eq!(TOOL.require(&ctx.layout).unwrap(), dest);
        assert_eq!(TOOL.installed_version(&ctx.layout).as_deref(), Some("1"));

        // The current copy is not fetched again or rewritten.
        TOOL.install(&ctx, &url).unwrap();
        assert_eq!(served.load(Ordering::SeqCst), 1);
        assert_eq!(fs::metadata(&dest).unwrap().ino(), installed.ino());

        fs::write(&dest, "older release").unwrap();
        assert_eq!(TOOL.installed_version(&ctx.layout), None);
        TOOL.install(&ctx, &url).unwrap();
        assert_eq!(served.load(Ordering::SeqCst), 2);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "hello");
    }

    #[test]
    fn refuses_a_checksum_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::new([]);
        let ctx = Ctx::for_test(dir.path(), &ui);
        fs::create_dir_all(&ctx.layout.bin).unwrap();
        let dest = ctx.layout.bin.join("tool");
        let (url, _) = serve("tampered");

        let err = TOOL.install(&ctx, &url).unwrap_err();
        assert!(format!("{err:#}").contains("checksum mismatch"), "{err:#}");
        assert_eq!(files(&ctx.layout.bin), 0);

        fs::write(&dest, "older release").unwrap();
        assert!(TOOL.install(&ctx, &url).is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "older release");
        assert_eq!(files(&ctx.layout.bin), 1);
    }

    #[test]
    fn a_failed_download_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::new([]);
        let ctx = Ctx::for_test(dir.path(), &ui);
        fs::create_dir_all(&ctx.layout.bin).unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/tool", closed.local_addr().unwrap());
        drop(closed);

        let err = TOOL.install(&ctx, &url).unwrap_err();
        assert!(format!("{err:#}").contains(&url), "{err:#}");
        assert_eq!(files(&ctx.layout.bin), 0);
    }

    #[test]
    fn missing_copy_points_at_lsu_install() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        let err = TOOL.require(&layout).unwrap_err().to_string();
        assert!(err.contains("lsu install"), "{err}");
    }
}
