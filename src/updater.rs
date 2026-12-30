//! Self-update for the portable .exe, from this repo's GitHub releases.
use sha2::{Digest, Sha256};
use std::process::Command;

const RELEASES: &str = "https://github.com/q4uincy/segue/releases";
const ASSET: &str = "segue-x86_64-pc-windows-msvc.exe";

/// curl.exe ships with Windows, so no TLS library is needed.
fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-sSfL", "--max-time", "300"]).args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) }
}

fn parse(v: &str) -> Option<(u32, u32, u32)> {
    let mut p = v.trim().trim_start_matches('v').split('.').map(|n| n.parse().ok());
    Some((p.next()??, p.next()??, p.next()??))
}

fn expected<'a>(sums: &'a str, file: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| l.split_once(char::is_whitespace).filter(|x| x.1.trim().trim_start_matches('*') == file).map(|x| x.0))
}

/// The newer tag, if there is one. "latest" redirects to .../tag/vX.Y.Z.
#[tauri::command]
pub async fn check_update() -> Result<Option<String>, String> {
    if !cfg!(windows) {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(|| {
        let url = curl(&["-I", "-o", "NUL", "-w", "%{url_effective}", &format!("{RELEASES}/latest")])?;
        let tag = String::from_utf8_lossy(&url).rsplit('/').next().unwrap_or("").to_string();
        Ok((parse(&tag) > parse(env!("CARGO_PKG_VERSION"))).then_some(tag))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn install_update(app: tauri::AppHandle, tag: String) -> Result<(), String> {
    if parse(&tag).is_none() {
        return Err("bad version".into());
    }
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let (new, old) = (exe.with_extension("new"), exe.with_extension("old"));
        let base = format!("{RELEASES}/download/{tag}");
        let sums = String::from_utf8(curl(&[&format!("{base}/SHA256SUMS")])?).map_err(|e| e.to_string())?;
        curl(&["-o", &new.display().to_string(), &format!("{base}/{ASSET}")])?;
        let bytes = std::fs::read(&new).map_err(|e| e.to_string())?;
        let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if expected(&sums, ASSET) != Some(actual.as_str()) {
            let _ = std::fs::remove_file(&new);
            return Err("Download did not match its checksum; nothing was changed".into());
        }
        // Windows lets a running .exe be renamed, not overwritten.
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::rename(&new, &exe) {
            let _ = std::fs::rename(&old, &exe);
            return Err(e.to_string());
        }
        Command::new(&exe).args(std::env::args_os().skip(1)).spawn().map_err(|e| e.to_string())?;
        app.exit(0);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_and_reads_checksums() {
        assert!(parse("v0.27.0") > parse("0.9.3"));
        assert_eq!(parse("releases"), None);
        assert_eq!(expected("aa  x.exe\nbb  y.exe\n", "y.exe"), Some("bb"));
    }
}
