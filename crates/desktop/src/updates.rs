use ring::digest::{digest, SHA256};
use serde_json::Value;
use std::{fs, io::Write, path::PathBuf, process::Command, sync::Arc, time::Duration};

const API: &str = "https://api.github.com/repos/billguocs/pxpaste/releases/latest";
const RELEASES: &str = "https://github.com/billguocs/pxpaste/releases/download";
const MAX_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    name: String,
    sha256: String,
    size: u64,
}

#[derive(Clone, Debug, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    Current,
    Available(Release),
    Downloading,
    Error(String),
}

#[derive(Debug)]
pub struct Package {
    dir: tempfile::TempDir,
    path: PathBuf,
}

fn version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let part = parts.next()?;
        *n = part.parse().ok()?;
        if n.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(numbers)
}

fn parse(json: &Value, current: &str, suffix: &str) -> Result<Option<Release>, String> {
    let tag = json["tag_name"]
        .as_str()
        .and_then(|s| s.strip_prefix('v'))
        .ok_or("Invalid release tag")?;
    if json["draft"] != false || json["prerelease"] != false {
        return Err("Not a stable release".into());
    }
    if version(tag).ok_or("Invalid version")? <= version(current).ok_or("Invalid app version")? {
        return Ok(None);
    }
    let name = format!("PxPaste_{tag}_{suffix}");
    let asset = json["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["name"] == name))
        .ok_or("Installer unavailable")?;
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Missing SHA-256")?;
    let size = asset["size"]
        .as_u64()
        .filter(|n| (1..=MAX_BYTES).contains(n))
        .ok_or("Invalid installer size")?;
    Ok(Some(Release {
        version: tag.into(),
        name,
        sha256: sha256.to_ascii_lowercase(),
        size,
    }))
}

// Automatic proxy mode follows the current Windows user's proxy, bypass and PAC rules.
#[cfg(windows)]
fn get(url: &str, seconds: u64, limit: u64) -> Result<Vec<u8>, String> {
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
        time::Instant,
    };
    use windows_sys::Win32::Networking::WinHttp::*;
    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
    fn handle(p: *mut c_void) -> Result<Handle, String> {
        if p.is_null() {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(Handle(p))
        }
    }
    fn check(ok: i32) -> Result<(), String> {
        if ok == 0 {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(())
        }
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }
    let (host, path) = url
        .strip_prefix("https://")
        .and_then(|s| s.split_once('/'))
        .ok_or("Invalid update URL")?;
    let timeout = Duration::from_secs(seconds);
    let start = Instant::now();
    let ms = timeout.as_millis() as i32;
    // Synchronous requests only. The handles stay alive in dependency order and
    // WinHTTP never retains our buffers after these calls return.
    unsafe {
        let session = handle(WinHttpOpen(
            wide(concat!("PxPaste/", env!("CARGO_PKG_VERSION"))).as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        check(WinHttpSetTimeouts(session.0, ms, ms, ms, ms))?;
        let connection = handle(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0))?;
        let request = handle(WinHttpOpenRequest(
            connection.0,
            null(),
            wide(&format!("/{path}")).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        check(WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0))?;
        check(WinHttpReceiveResponse(request.0, null_mut()))?;
        let mut status = 0u32;
        let mut length = 4u32;
        check(WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &mut length,
            null_mut(),
        ))?;
        if status != 200 {
            return Err(format!("GitHub HTTP {status}"));
        }
        let mut data = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            if start.elapsed() > timeout {
                return Err("Update request timed out".into());
            }
            let mut count = 0;
            check(WinHttpReadData(
                request.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut count,
            ))?;
            if count == 0 {
                return Ok(data);
            }
            if data.len() as u64 + u64::from(count) > limit {
                return Err("Update response too large".into());
            }
            data.extend_from_slice(&buf[..count as usize]);
        }
    }
}

#[cfg(not(windows))]
fn get(url: &str, seconds: u64, limit: u64) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .into();
    agent
        .get(url)
        .header("User-Agent", concat!("PxPaste/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
fn suffix() -> &'static str {
    use std::os::windows::process::CommandExt;
    // Keep MSI installations on the Windows Installer upgrade path.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            if parent.join("Uninstall.exe").is_file() {
                return "x64-setup.exe";
            }
            if Command::new(
                PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default())
                    .join(r"System32\reg.exe"),
            )
            .creation_flags(0x08000000)
            .args([
                "query",
                r"HKCU\Software\PxPaste\Install",
                "/v",
                "InstallDir",
                "/reg:64",
            ])
            .output()
            .is_ok_and(|r| {
                r.status.success()
                    && String::from_utf8_lossy(&r.stdout)
                        .to_lowercase()
                        .contains(&parent.to_string_lossy().to_lowercase())
            }) {
                return "x64.msi";
            }
        }
    }
    "x64-portable.zip"
}
#[cfg(not(windows))]
fn suffix() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64-apple-darwin.dmg"
    } else {
        "x86_64-apple-darwin.dmg"
    }
}

pub fn check() -> Result<Option<Release>, String> {
    let data = get(API, 15, 2 * 1024 * 1024)?;
    let json = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    parse(&json, env!("CARGO_PKG_VERSION"), suffix())
}

fn verify(r: &Release, bytes: &[u8]) -> Result<(), String> {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for b in digest(&SHA256, bytes).as_ref() {
        write!(hex, "{b:02x}").unwrap();
    }
    if bytes.len() as u64 != r.size || hex != r.sha256 {
        return Err("SHA-256 mismatch".into());
    }
    Ok(())
}

pub fn download(r: Release) -> Result<Arc<Package>, String> {
    let bytes = get(
        &format!("{RELEASES}/v{}/{}", r.version, r.name),
        180,
        r.size + 1,
    )?;
    verify(&r, &bytes)?;
    let dir = tempfile::Builder::new()
        .prefix("PxPaste-update-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let path = dir.path().join(r.name);
    let mut file = fs::File::create_new(&path).map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())?;
    drop(file);
    #[cfg(windows)]
    {
        Ok(Arc::new(Package { dir, path }))
    }
    #[cfg(not(windows))]
    prepare_mac(&dir, &path)
}
#[cfg(not(windows))]
fn prepare_mac(dir: &tempfile::TempDir, path: &std::path::Path) -> Result<Arc<Package>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let app = exe
        .ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|s| s == "app"))
        .ok_or("Move PxPaste.app to Applications first")?;
    let parent = app.parent().ok_or("Invalid app path")?;
    if parent.starts_with("/Volumes") || !app.join("Contents/MacOS/pxpaste").is_file() {
        return Err("Move PxPaste.app to Applications first".into());
    }
    let stage = tempfile::Builder::new()
        .prefix(".pxpaste-")
        .tempdir_in(parent)
        .map_err(|e| e.to_string())?;
    let mount = dir.path().join("mount");
    fs::create_dir(&mount).map_err(|e| e.to_string())?;
    let status = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-readonly", "-nobrowse", "-mountpoint"])
        .arg(&mount)
        .arg(path)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("Cannot mount DMG".into());
    }
    let source = if mount.join("PxPaste.app").is_dir() {
        mount.join("PxPaste.app")
    } else {
        mount.clone()
    };
    let staged = stage.path().join("PxPaste.app");
    let copied = Command::new("/usr/bin/ditto")
        .arg(source)
        .arg(&staged)
        .status();
    let _ = Command::new("/usr/bin/hdiutil")
        .arg("detach")
        .arg(&mount)
        .status();
    if !copied.is_ok_and(|s| s.success())
        || !staged.join("Contents/MacOS/pxpaste").is_file()
        || !Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&staged)
            .status()
            .is_ok_and(|s| s.success())
    {
        return Err("Invalid application bundle".into());
    }

    Ok(Arc::new(Package {
        dir: stage,
        path: app.to_path_buf(),
    }))
}

// Only hand off verified assets. Child processes receive paths as data, never as code.
pub fn install(package: Arc<Package>) -> Result<(), String> {
    let package = Arc::try_unwrap(package).map_err(|_| "Update still in use")?;
    #[cfg(windows)]
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let pid = std::process::id().to_string();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let shell = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        Command::new(shell)
            .creation_flags(0x08000000)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("install-update.ps1"),
            ])
            .env("PX_PARENT", pid)
            .env("PX_EXE", exe)
            .env("PX_PACKAGE", &package.path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        let app = &package.path;
        let stage = package.dir;
        Command::new("/bin/sh")
            .args(["-c", include_str!("install-update.sh"), "pxpaste", &pid])
            .arg(app)
            .arg(stage.path())
            .spawn()
            .map_err(|e| e.to_string())?;
        let _ = stage.keep();
    }
    #[cfg(windows)]
    let _ = package.dir.keep();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_release_and_download() {
        let mut data = serde_json::json!({"tag_name":"v0.1.10","draft":false,"prerelease":false,"assets":[{"name":"PxPaste_0.1.10_x64-setup.exe","size":3,"digest":"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}]});
        let r = parse(&data, "0.1.9", "x64-setup.exe").unwrap().unwrap();
        assert!(verify(&r, b"abc").is_ok());
        assert!(verify(&r, b"abd").is_err());
        assert!(parse(&data, "0.1.10", "x64-setup.exe").unwrap().is_none());
        assert!(parse(&data, "0.2.0", "x64-setup.exe").unwrap().is_none());
        assert!(parse(&data, "0.1.9", "x64.msi").is_err());
        data["tag_name"] = Value::from("v1.0.0/../evil");
        assert!(parse(&data, "0.1.9", "x64-setup.exe").is_err());
    }
}
