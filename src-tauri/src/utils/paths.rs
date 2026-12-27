use std::path::Path;

/// Resolve a bundled sidecar binary by name (no extension, no triple).
/// Checks next to the running executable first (production Tauri sidecar
/// naming: `{name}-{target_triple}[.exe]`), then falls back to PATH.
fn sidecar_path(name: &str) -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidates: &[&str] = if cfg!(target_os = "windows") {
                &[
                    concat!("-x86_64-pc-windows-msvc.exe"),
                    concat!("-aarch64-pc-windows-msvc.exe"),
                    ".exe",
                ]
            } else if cfg!(target_os = "macos") {
                &["-x86_64-apple-darwin", "-aarch64-apple-darwin", ""]
            } else {
                &["-x86_64-unknown-linux-gnu", ""]
            };
            for suffix in candidates {
                let p = dir.join(format!("{}{}", name, suffix));
                if p.exists() {
                    return p;
                }
            }
        }
    }
    std::path::PathBuf::from(if cfg!(windows) {
        format!("{}.exe", name)
    } else {
        name.to_string()
    })
}

/// A command that does not flash a console window on Windows, where launching
/// a console program from a windowed app opens one for every file scanned.
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut command = std::process::Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

pub fn ffprobe_path() -> std::path::PathBuf {
    sidecar_path("ffprobe")
}

pub fn ffmpeg_path() -> std::path::PathBuf {
    sidecar_path("ffmpeg")
}

/// Whether a sidecar is present *and* actually executes.
///
/// A bundled-but-broken binary — one dynamically linked against libraries that
/// do not exist on this machine — fails here exactly like a missing one, which
/// is the point: both leave the app without video metadata or thumbnails, and
/// both used to do so with no indication of why.
pub fn sidecar_works(name: &str) -> bool {
    quiet_command(sidecar_path(name))
        .arg("-version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

/// Log which optional sidecars are usable. Called once at startup so a user
/// reporting "no thumbnails" has something concrete in their log.
pub fn log_sidecar_status() {
    for tool in ["ffprobe", "ffmpeg"] {
        if sidecar_works(tool) {
            log::info!("sidecar {} ready at {:?}", tool, sidecar_path(tool));
        } else {
            log::warn!(
                "sidecar {} unavailable at {:?} — video capture dates, device names \
                 and thumbnails will be unavailable; photos are unaffected",
                tool,
                sidecar_path(tool)
            );
        }
    }
}

pub fn normalize_path(path: &str) -> String {
    let path = Path::new(path);
    path.to_string_lossy().to_string()
}

pub fn get_file_stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn get_extension(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn ensure_dir(path: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    std::fs::create_dir_all(Path::new(path))?;
    Ok(())
}
