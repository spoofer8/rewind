//! Uploads clips to Fireshare and returns their links.

use crate::export::{self, Edit};
use crate::{media, tags};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, SendBody};
use xxhash_rust::xxh3::xxh3_128;

/// Said when it is too late to cancel, because the clip is online then.
const TOO_LATE: &str = "Cancelled, but this clip had already been uploaded";

/// Counts bytes as they are sent, and stops the upload when cancelled.
struct Counted<'a, R, F> {
    from: R,
    sent: u64,
    total: u64,
    cancel: &'a AtomicBool,
    progress: F,
}

impl<R: Read, F: FnMut(f32)> Read for Counted<'_, R, F> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.sent < self.total && self.cancel.load(Relaxed) {
            return Err(io::Error::other("Cancelled"));
        }
        let n = self.from.read(buffer)?;
        self.sent += n as u64;
        (self.progress)(self.sent as f32 / self.total as f32);
        Ok(n)
    }
}

/// What sharing several clips needs.
pub struct Batch<'a> {
    pub base: &'a str,
    pub token: &'a str,
    pub ffmpeg: &'a Path,
    pub encoders: &'a [&'a [&'a str]],
    /// Which tracks were last turned on or off, by name. A muted one stays out of every clip.
    pub tracks: &'a BTreeMap<String, bool>,
    /// Where each clip is written for the time of its upload.
    pub out: &'a Path,
}

#[derive(Default)]
pub struct Shared {
    pub links: Vec<(PathBuf, String)>,
    /// Why the other clips have none.
    pub problems: Vec<String>,
}

impl Batch<'_> {
    /// Shares clips one after another. Without an [`Edit`] a clip is shared whole. One that fails does not stop the others.
    pub fn share(&self, clips: Vec<(PathBuf, Option<Edit>)>, cancel: &AtomicBool, report: &dyn Fn(String, f32)) -> Shared {
        let (total, mut shared) = (clips.len(), Shared::default());
        for (n, (path, edit)) in clips.into_iter().enumerate() {
            let step = |stage: &str, p| report(if total > 1 { format!("{}/{total} {stage}", n + 1) } else { stage.into() }, p);
            step("exporting", 0.0);
            // Asked before the slow part. A wrong token or a server that is down would fail every clip.
            if let Err(e) = find(&agent(), self.base, self.token, &"0".repeat(32)) {
                shared.problems.push(format!("{e:#}"));
                break;
            }
            let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            match self.one(&path, edit, &tags::plain(&title), cancel, &step) {
                Ok(link) => shared.links.push((path, link)),
                Err(e) if cancel.load(Relaxed) && e.to_string() != TOO_LATE => {}
                Err(e) if total > 1 => shared.problems.push(format!("{}: {e:#}", tags::Name::read(&title).heading())),
                Err(e) => shared.problems.push(format!("{e:#}")),
            }
            if cancel.load(Relaxed) && shared.links.len() < total {
                // First, unless this clip has more to say about it.
                let late = shared.problems.pop_if(|p| p.ends_with(TOO_LATE));
                shared.problems.insert(0, late.unwrap_or_else(|| "Cancelled".into()));
                break;
            }
        }
        shared
    }

    fn one(&self, path: &Path, edit: Option<Edit>, title: &str, cancel: &AtomicBool, step: &dyn Fn(&str, f32)) -> Result<String> {
        let edit = match edit {
            Some(edit) => edit,
            None => {
                let (end, names) = media::probe(self.ffmpeg, path)?;
                Edit { start: 0.0, end, gains: media::heard(&names, self.tracks).into_iter().map(|on| on as u8 as f32).collect() }
            }
        };
        export::run(self.ffmpeg, self.encoders, path, self.out, &edit, cancel, |p| step("exporting", p))?;
        let link = upload(self.base, self.token, self.out, title, cancel, |p| step("uploading", p));
        let _ = fs::remove_file(self.out);
        link
    }
}

fn agent() -> Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    // Redirects stay off, so the token only ever goes to the configured server.
    Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .build()
        .into()
}

pub fn upload(base: &str, token: &str, file: &Path, title: &str, cancel: &AtomicBool, progress: impl FnMut(f32)) -> Result<String> {
    let agent = agent();
    let id = video_id(file)?;
    if let Some(link) = find(&agent, base, token, &id)? {
        return Ok(link);
    }

    let title: String = title.chars().filter(|c| !matches!(c, '"' | '\r' | '\n')).collect();
    let boundary = format!("----rewind{:x}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
    let head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\n{title}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{title}.mp4\"\r\nContent-Type: video/mp4\r\n\r\n"
    );
    let tail = format!("\r\n--{boundary}--\r\n");
    let file = File::open(file)?;
    let total = head.len() as u64 + file.metadata()?.len() + tail.len() as u64;
    let mut body = Counted { from: head.as_bytes().chain(file).chain(tail.as_bytes()), sent: 0, total, cancel, progress };
    let status = agent
        .post(format!("{base}/api/upload/token"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .header("Content-Length", total.to_string())
        .send(SendBody::from_reader(&mut body))
        .context("The upload failed")?
        .status()
        .as_u16();
    // 409: Fireshare already has this file.
    if status != 201 && status != 409 {
        bail!("Fireshare answered {status} to the upload");
    }
    // The link works only once Fireshare has scanned the file.
    let started = Instant::now();
    let mut wait = Duration::from_millis(250);
    while started.elapsed() < Duration::from_secs(120) && !cancel.load(Relaxed) {
        if let Some(link) = find(&agent, base, token, &id)? {
            return Ok(link);
        }
        sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(2));
    }
    if cancel.load(Relaxed) {
        bail!(TOO_LATE);
    }
    bail!("Uploaded, but Fireshare has not listed the clip yet")
}

/// Fireshare names a video by the xxh3-128 of its first 16 MB.
fn video_id(file: &Path) -> Result<String> {
    let mut start = Vec::new();
    File::open(file)?.take(16 << 20).read_to_end(&mut start)?;
    Ok(format!("{:032x}", xxh3_128(&start)))
}

fn find(agent: &Agent, base: &str, token: &str, id: &str) -> Result<Option<String>> {
    let mut answer = agent
        .get(format!("{base}/api/upload/token/exists?video_id={id}"))
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .context("Could not reach Fireshare")?;
    match answer.status().as_u16() {
        200 => {}
        401 => bail!("Fireshare rejected the upload token. Check it in Settings"),
        status => bail!("Fireshare answered {status} when checking for the clip"),
    }
    let answer: serde_json::Value = serde_json::from_str(&answer.body_mut().read_to_string()?)?;
    let short = format!("/w/{id}");
    let page = if answer["url"] == short.as_str() { short } else { format!("/watch/{id}") };
    Ok((answer["exists"] == true).then(|| format!("{base}{page}")))
}

/// The upload token, encrypted by Windows for the current user.
#[cfg(windows)]
pub mod token {
    use crate::config;
    use anyhow::{Context, Result};
    use std::{fs, slice};
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
    use windows::core::PCWSTR;

    pub fn save(token: &str) -> Result<()> {
        let secret = convert(token.trim().as_bytes(), |from, to| unsafe {
            CryptProtectData(from, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, to)
        })?;
        Ok(config::replace(&config::dir().join("fireshare.token"), &secret)?)
    }

    pub fn load() -> Result<String> {
        let secret = fs::read(config::dir().join("fireshare.token")).ok().context("Add your Fireshare upload token in Settings first")?;
        let token = convert(&secret, |from, to| unsafe { CryptUnprotectData(from, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, to) })?;
        Ok(String::from_utf8(token)?)
    }

    fn convert(data: &[u8], call: impl FnOnce(&CRYPT_INTEGER_BLOB, &mut CRYPT_INTEGER_BLOB) -> windows::core::Result<()>) -> Result<Vec<u8>> {
        let from = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut to = CRYPT_INTEGER_BLOB::default();
        call(&from, &mut to)?;
        unsafe {
            let copy = slice::from_raw_parts(to.pbData, to.cbData as usize).to_vec();
            LocalFree(Some(HLOCAL(to.pbData as *mut _)));
            Ok(copy)
        }
    }
}
