//! Stages only the stable Windows x64 release published to the official GitHub repository.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{self, Cursor, Read, Write};
#[cfg(all(windows, target_arch = "x86_64"))]
use std::path::Path;
#[cfg(all(windows, target_arch = "x86_64"))]
use std::time::Duration;
#[cfg(all(windows, target_arch = "x86_64"))]
use tempfile::TempDir;
#[cfg(all(windows, target_arch = "x86_64"))]
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const REPO: &str = "spoofer8/rewind";
#[cfg(all(windows, target_arch = "x86_64"))]
const MAX_ZIP: u64 = 128 * 1024 * 1024;
const MAX_EXE: u64 = 32 * 1024 * 1024;

fn version(s: &str) -> Option<[u32; 3]> {
    let mut fields = s.split('.');
    let mut v = [0; 3];
    for part in &mut v {
        let f = fields.next()?;
        let n: u32 = f.parse().ok()?;
        if f != n.to_string() {
            return None;
        }
        *part = n;
    }
    fields.next().is_none().then_some(v)
}

fn asset(release: &Value, current: &str) -> Result<Option<(String, String, String)>> {
    if release["draft"].as_bool() != Some(false) || release["prerelease"].as_bool() != Some(false) {
        return Ok(None);
    }
    let tag = release["tag_name"]
        .as_str()
        .context("Missing release tag")?;
    let Some(next) = tag.strip_prefix('v').and_then(version) else {
        return Ok(None);
    };
    if next <= version(current).context("Invalid running version")? {
        return Ok(None);
    }
    let filename = format!("rewind-{tag}-windows-x64.zip");
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{filename}");
    let mut matches = release["assets"]
        .as_array()
        .context("Missing release assets")?
        .iter()
        .filter(|a| a["name"] == filename);
    let a = matches
        .next()
        .context("Windows x64 release ZIP not published")?;
    ensure!(
        matches.next().is_none() && a["browser_download_url"] == url && a["state"] == "uploaded",
        "Unexpected release asset"
    );
    let hash = a["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("Missing GitHub SHA-256 digest")?;
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid release digest"
    );
    Ok(Some((tag.into(), url, hash.into())))
}

fn unpack(zip: &[u8], hash: &str, output: &mut impl Write) -> Result<()> {
    ensure!(
        format!("{:x}", Sha256::digest(zip)).eq_ignore_ascii_case(hash),
        "Release checksum did not match"
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(zip))?;
    let file = archive
        .by_name("rewind.exe")
        .context("Release missing rewind.exe")?;
    ensure!(
        file.is_file() && file.size() <= MAX_EXE,
        "Invalid executable entry"
    );
    let len = file.size();
    let mut file = file.take(MAX_EXE + 1);
    let mut header = [0; 2];
    file.read_exact(&mut header)?;
    ensure!(
        header == *b"MZ",
        "Release did not contain a Windows executable"
    );
    output.write_all(&header)?;
    ensure!(
        io::copy(&mut file, output)? + 2 == len,
        "Incorrect executable size"
    );
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) struct Staged {
    pub tag: String,
    dir: TempDir,
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn prepare(exe: &Path) -> Result<Option<Staged>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .https_only(true)
        .max_redirects(4)
        .timeout_global(Some(Duration::from_secs(180)))
        .build()
        .into();
    let json = agent
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/latest"
        ))
        .header("User-Agent", "rewind-updater")
        .header("Accept", "application/vnd.github+json")
        .call()?
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()?;
    let Some((tag, url, hash)) = asset(&serde_json::from_slice(&json)?, env!("CARGO_PKG_VERSION"))?
    else {
        return Ok(None);
    };
    let zip = agent
        .get(url)
        .header("User-Agent", "rewind-updater")
        .call()?
        .body_mut()
        .with_config()
        .limit(MAX_ZIP)
        .read_to_vec()?;
    let dir = tempfile::Builder::new()
        .prefix("rewind-update-")
        .tempdir_in(exe.parent().context("Missing installation folder")?)?;
    let mut file = std::fs::File::create_new(dir.path().join("new.exe"))?;
    unpack(&zip, &hash, &mut file)?;
    file.sync_all()?;
    Ok(Some(Staged { tag, dir }))
}

#[cfg(all(windows, target_arch = "x86_64"))]
impl Staged {
    /// Windows allows renaming a mapped executable but can refuse replacing or deleting it.
    pub fn install(self, exe: &Path) -> Result<()> {
        let old = self.dir.path().join("rewind.exe");
        std::fs::rename(exe, &old).context("Could not move the current executable")?;
        if let Err(error) = std::fs::rename(self.dir.path().join("new.exe"), exe) {
            if let Err(rollback) = std::fs::rename(&old, exe) {
                let _ = self.dir.keep();
                anyhow::bail!(
                    "Update failed ({error}); restore {} manually ({rollback})",
                    old.display()
                );
            }
            return Err(error)
                .context("Could not install the new executable; restored the original");
        }
        // Keep the previous executable as a manual rollback copy.
        let _ = self.dir.keep();
        crate::background::log(&format!(
            "Installed {}. Previous executable: {}",
            self.tag,
            old.display()
        ));
        Ok(())
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[derive(Default)]
pub(crate) struct Check {
    pending: Option<std::sync::mpsc::Receiver<Result<Option<Staged>>>>,
    ready: Option<Staged>,
    status: &'static str,
}

#[cfg(all(windows, target_arch = "x86_64"))]
impl Check {
    fn poll(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(ch) = &self.pending else { return };
        match ch.try_recv() {
            Ok(Ok(update)) => {
                self.ready = update;
                self.status = "Up to date";
            }
            Ok(Err(e)) => {
                crate::background::log(&format!("Update check failed: {e:#}"));
                self.failed();
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => self.failed(),
        }
        self.pending = None;
    }

    pub fn start(&mut self) {
        self.poll();
        if self.pending.is_some() || self.ready.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let result = std::env::current_exe()
                .map_err(Into::into)
                .and_then(|exe| prepare(&exe));
            let _ = tx.send(result);
        });
    }

    pub fn state(&mut self) -> isize {
        self.poll();
        if self.ready.is_some() { 4 }
        else if self.pending.is_some() { 2 }
        else if self.status == "Up to date" { 3 }
        else if self.status.is_empty() { 1 }
        else { 5 }
    }

    pub fn menu(&mut self) -> (String, bool) {
        self.poll();
        if let Some(update) = &self.ready {
            return (format!("Install {} and quit", update.tag), true);
        }
        let label = if self.pending.is_some() {
            "Checking for updates…"
        } else if self.status == "" {
            "Check for updates"
        } else {
            self.status
        };
        (label.into(), false)
    }

    pub fn install(&mut self) -> Result<()> {
        let exe = std::env::current_exe()?;
        self.ready.take().context("No staged update")?.install(&exe)
    }

    pub fn failed(&mut self) {
        self.status = "Update failed — retry";
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_accepts_newer_stable_official_assets() {
        let mut release = json!({"draft":false,"prerelease":false,"tag_name":"v0.10.0","assets":[{
            "name":"rewind-v0.10.0-windows-x64.zip","state":"uploaded",
            "browser_download_url":"https://github.com/spoofer8/rewind/releases/download/v0.10.0/rewind-v0.10.0-windows-x64.zip",
            "digest": format!("sha256:{}", "a".repeat(64))
        }]});
        assert!(asset(&release, "0.9.0").unwrap().is_some());
        assert!(asset(&release, "0.10.0").unwrap().is_none());
        release["assets"][0]["browser_download_url"] = json!("https://example.invalid/rewind.exe");
        assert!(asset(&release, "0.9.0").is_err());
        release["prerelease"] = json!(true);
        assert!(asset(&release, "0.9.0").unwrap().is_none());
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn installs_and_restores_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("rewind.exe");
        std::fs::write(&exe, b"old").unwrap();
        let staged = || Staged {
            tag: "v1.0.0".into(),
            dir: tempfile::tempdir_in(root.path()).unwrap(),
        };
        assert!(staged().install(&exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        let update = staged();
        let backup = update.dir.path().join("rewind.exe");
        std::fs::write(update.dir.path().join("new.exe"), b"new").unwrap();
        update.install(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(std::fs::read(backup).unwrap(), b"old");
    }

    #[test]
    fn checks_digest_and_copies_only_executable() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("rewind.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"MZfixture").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let mut out = Vec::new();
        assert!(unpack(&bytes, &"0".repeat(64), &mut out).is_err());
        assert!(out.is_empty());
        unpack(&bytes, &format!("{:x}", Sha256::digest(&bytes)), &mut out).unwrap();
        assert_eq!(out, b"MZfixture");
    }
}
