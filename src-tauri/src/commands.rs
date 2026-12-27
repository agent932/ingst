use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use crate::ingest::watch::Watch;

static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);
static PAUSE_FLAG: AtomicBool = AtomicBool::new(false);
/// Newest plan the interface has asked for. Any older one still running stops.
static LATEST_PLAN: AtomicU64 = AtomicU64::new(0);

const PLAN_PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourcePath {
    pub path: String,
    pub label: String,
    pub exclusions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedFile {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub modified: String,
    pub created: Option<String>,
    pub capture_date: Option<String>,
    pub device_name: Option<String>,
    pub file_type: String,
    pub hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceScanResult {
    pub source: SourcePath,
    pub files: Vec<ScannedFile>,
    pub total_size: u64,
    pub video_count: usize,
    pub photo_count: usize,
    pub audio_count: usize,
    pub other_count: usize,
    /// Everything found on the source that a default ingest would not copy.
    #[serde(default)]
    pub left_out: Vec<LeftOutFile>,
}

/// Why a file on the source is not part of the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeftOutReason {
    /// Not a media format Ingst knows, and not a companion of one.
    Unrecognised,
    /// A low-resolution preview the camera regenerates by itself.
    Preview,
    /// Could not be read at all, so it cannot be copied either.
    Unreadable,
}

/// A file that would still exist only on the source after the ingest.
///
/// These are reported rather than dropped: the user is deciding whether a card
/// is safe to format, and a file nobody mentioned is a file nobody saved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeftOutFile {
    pub path: String,
    pub size: u64,
    pub reason: LeftOutReason,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DestInfo {
    pub path: String,
    pub exists: bool,
    pub writable: bool,
    /// `None` when it could not be determined, which is not the same as full.
    pub free_space: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestOptions {
    pub operation: String,
    pub skip_duplicates: bool,
    pub dest_root: String,
    /// `YYYY-MM-DD` to file everything under, ignoring what the files claim.
    ///
    /// Camera clocks are wrong constantly — a flat battery resets them, and
    /// plenty are never set at all — which scatters one shoot across folders
    /// named for whatever year the camera thinks it is. This is the escape
    /// hatch for that, and it is deliberately explicit rather than something
    /// the app guesses at.
    #[serde(default)]
    pub force_date: Option<String>,
    /// Also ingest files that are not a recognised media format.
    #[serde(default)]
    pub include_unrecognised: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestOperation {
    pub source_path: String,
    pub dest_path: String,
    pub action: String,
    pub size: u64,
    pub capture_date: Option<String>,
    pub device_name: String,
    pub hash: Option<String>,
    /// A companion file, copied even when its clip is moved.
    pub is_sidecar: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestPlan {
    pub operations: Vec<IngestOperation>,
    pub total_files: usize,
    pub total_size: u64,
    pub duplicate_count: usize,
    #[serde(default)]
    pub left_out: Vec<LeftOutFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub current_file: String,
    pub current_index: usize,
    pub total: usize,
    pub bytes_copied: u64,
    pub total_bytes: u64,
    pub current_file_bytes: u64,
    pub current_file_total: u64,
    pub elapsed_secs: u64,
    pub status: String,
}

/// One operation changing state, so the UI can track every file individually.
/// `ProgressEvent` only ever names the largest file in flight.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEvent {
    /// Position in `IngestPlan::operations`.
    pub index: usize,
    /// `copying`, `done`, or `error`.
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestResult {
    pub success_count: usize,
    pub skipped_count: usize,
    pub error_count: usize,
    pub errors: Vec<String>,
    /// Empty when the log could not be written; see `log_warning`.
    pub log_path: String,
    /// Set when files transferred but the log or duplicate index did not save.
    pub log_warning: Option<String>,
    /// True when the user stopped the run before every operation was reached.
    pub cancelled: bool,
    /// Operations never started, non-zero only when `cancelled`.
    pub remaining_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub last_destination: Option<String>,
    pub default_operation: String,
    pub skip_duplicates_default: bool,
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_destination: None,
            default_operation: "copy".to_string(),
            skip_duplicates_default: true,
            theme: "system".to_string(),
        }
    }
}

#[tauri::command]
pub async fn scan_source(source: SourcePath) -> Result<SourceScanResult, String> {
    log::info!("Scanning source: {}", source.path);
    crate::ingest::scanner::scan_directory(&source).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_dest_info(path: String) -> Result<DestInfo, String> {
    log::info!("Getting destination info: {}", path);
    crate::ingest::scanner::get_destination_info(&path).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn build_ingest_plan(
    app: AppHandle,
    sources: Vec<SourcePath>,
    options: IngestOptions,
    request: u64,
) -> Result<IngestPlan, String> {
    log::info!("Building ingest plan for {} sources", sources.len());
    LATEST_PLAN.fetch_max(request, Ordering::SeqCst);

    let last_sent = std::cell::Cell::new(None::<std::time::Instant>);
    let watch = Watch::new(
        move |progress| {
            if last_sent.get().map_or(true, |at| at.elapsed() >= PLAN_PROGRESS_INTERVAL) {
                last_sent.set(Some(std::time::Instant::now()));
                app.emit("plan-progress", progress).ok();
            }
        },
        move || LATEST_PLAN.load(Ordering::SeqCst) > request,
    );
    crate::ingest::plan::build_plan(sources, &options, watch).await.map_err(|e| e.to_string())
}

/// Stop every check asked for before `request`.
#[tauri::command]
pub fn stop_older_plans(request: u64) {
    LATEST_PLAN.fetch_max(request, Ordering::SeqCst);
}

#[tauri::command]
pub async fn execute_ingest(
    app: AppHandle,
    plan: IngestPlan,
    options: IngestOptions,
) -> Result<IngestResult, String> {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    PAUSE_FLAG.store(false, Ordering::SeqCst);
    log::info!("Executing ingest plan with {} operations", plan.operations.len());

    let result = crate::ingest::executor::execute_plan(
        &app,
        &plan,
        &options,
        || CANCEL_FLAG.load(Ordering::SeqCst),
        || PAUSE_FLAG.load(Ordering::SeqCst),
    ).await;

    CANCEL_FLAG.store(false, Ordering::SeqCst);
    PAUSE_FLAG.store(false, Ordering::SeqCst);
    result.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn cancel_ingest() -> Result<(), String> {
    log::info!("Cancel requested");
    CANCEL_FLAG.store(true, Ordering::SeqCst);
    PAUSE_FLAG.store(false, Ordering::SeqCst); // unblock any pause so the loop can exit
    Ok(())
}

#[tauri::command]
pub fn pause_ingest() -> Result<(), String> {
    log::info!("Pause requested");
    PAUSE_FLAG.store(true, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub fn resume_ingest() -> Result<(), String> {
    log::info!("Resume requested");
    PAUSE_FLAG.store(false, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub fn get_settings() -> Result<Settings, String> {
    let config_dir = dirs::config_dir()
        .ok_or("Could not find config directory")?
        .join("ingst");
    
    let settings_file = config_dir.join("settings.json");
    
    if settings_file.exists() {
        let content = std::fs::read_to_string(&settings_file)
            .map_err(|e| e.to_string())?;
        serde_json::from_str(&content).map_err(|e| e.to_string())
    } else {
        Ok(Settings::default())
    }
}

#[tauri::command]
pub fn save_settings(settings: Settings) -> Result<(), String> {
    let config_dir = dirs::config_dir()
        .ok_or("Could not find config directory")?
        .join("ingst");
    
    std::fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;
    
    let settings_file = config_dir.join("settings.json");
    let content = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    std::fs::write(&settings_file, content).map_err(|e| e.to_string())?;
    
    log::info!("Settings saved to {:?}", settings_file);
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountedVolume {
    pub path: String,
    pub name: String,
    pub is_removable: bool,
    pub total_space: u64,
    pub free_space: u64,
}

/// Returns a base64 `data:image/jpeg;base64,…` thumbnail, or `null` for formats
/// with no thumbnail source. See `ingest::formats::MEDIA_FORMATS` for which is
/// which.
#[tauri::command]
pub async fn get_thumbnail(path: String) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || generate_thumbnail(&path))
        .await
        .map_err(|e| e.to_string())?
}

fn generate_thumbnail(path: &str) -> Result<Option<String>, String> {
    use crate::ingest::formats::{self, ThumbnailSource};

    let format = formats::classify(std::path::Path::new(path));

    match format.map(|f| f.thumbnail) {
        Some(ThumbnailSource::Image) => generate_photo_thumbnail(path),
        Some(ThumbnailSource::VideoFrame) => generate_video_thumbnail(path),
        // RAW stills, audio, and non-media files get the type icon instead.
        _ => Ok(None),
    }
}

fn generate_photo_thumbnail(path: &str) -> Result<Option<String>, String> {
    use base64::{engine::general_purpose, Engine as _};
    use std::io::Cursor;

    let img = image::open(path).map_err(|e| e.to_string())?;
    let thumb = img.thumbnail(160, 160);

    let mut buf: Vec<u8> = Vec::new();
    thumb
        .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;

    let b64 = general_purpose::STANDARD.encode(&buf);
    Ok(Some(format!("data:image/jpeg;base64,{}", b64)))
}

/// Longest side of a generated thumbnail, in pixels.
const THUMBNAIL_MAX_DIM: u32 = 160;

fn generate_video_thumbnail(path: &str) -> Result<Option<String>, String> {
    use base64::{engine::general_purpose, Engine as _};

    // No frame is an ordinary outcome, not an error: the clip may be shorter
    // than the seek point, or the backend may not decode this codec. The UI
    // falls back to a file-type icon.
    let frame = crate::ingest::video::backend()
        .thumbnail(std::path::Path::new(path), THUMBNAIL_MAX_DIM);

    Ok(frame.map(|jpeg| {
        format!(
            "data:image/jpeg;base64,{}",
            general_purpose::STANDARD.encode(&jpeg)
        )
    }))
}

/// Extract the mount point from a `df -k` line.
///
/// The mount point is the 9th field but may contain spaces — "/Volumes/SD Card"
/// is an ordinary volume name. Splitting the whole line on whitespace and taking
/// field 8 truncates it to "/Volumes/SD", which then scans as an empty source.
/// Skip the first 8 fields and take the remainder of the line verbatim.
#[cfg(target_os = "macos")]
fn mount_point_from_df_line(line: &str) -> Option<&str> {
    let mut rest = line;

    for _ in 0..8 {
        let trimmed = rest.trim_start();
        let end = trimmed.find(char::is_whitespace)?;
        rest = &trimmed[end..];
    }

    let mount_point = rest.trim_start();
    if mount_point.is_empty() {
        None
    } else {
        Some(mount_point)
    }
}

/// Reveal a folder in Finder or Explorer.
///
/// The shell plugin's `open` only accepts web, mail and phone links by default,
/// so handing it a path was rejected and the buttons did nothing. Limited to
/// existing directories so it can never be used to launch a file.
#[tauri::command]
pub async fn open_folder(path: String) -> Result<(), String> {
    let dir = std::path::PathBuf::from(&path);
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", path));
    }

    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };

    std::process::Command::new(program)
        .arg(&dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Async so that a slow or disconnected drive cannot freeze the window.
#[tauri::command]
pub async fn get_mounted_volumes() -> Result<Vec<MountedVolume>, String> {
    tokio::task::spawn_blocking(list_volumes)
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(target_os = "macos")]
fn list_volumes() -> Result<Vec<MountedVolume>, String> {
    use std::path::Path;

    let output = std::process::Command::new("df")
        .arg("-k")
        .output()
        .map_err(|e| e.to_string())?;
    let listing = String::from_utf8_lossy(&output.stdout);

    let mut volumes = Vec::new();
    for line in listing.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let mount_point = match mount_point_from_df_line(line) {
            Some(mp) if mp.starts_with("/Volumes/") => mp,
            _ => continue,
        };
        let name = Path::new(mount_point)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() || name.starts_with("Macintosh HD") {
            continue;
        }

        let kilobytes = |i: usize| parts.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        volumes.push(MountedVolume {
            path: mount_point.to_string(),
            name,
            is_removable: true,
            total_space: kilobytes(1) * 1024,
            free_space: kilobytes(3) * 1024,
        });
    }

    volumes.sort_by(|a, b| a.path.cmp(&b.path));
    volumes.dedup_by(|a, b| a.path == b.path);
    Ok(volumes)
}

/// Asks Windows directly. This used to parse the output of `wmic`, which
/// Microsoft has removed from current Windows 11, and which also truncated any
/// volume name containing a space.
#[cfg(target_os = "windows")]
fn list_volumes() -> Result<Vec<MountedVolume>, String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn SetThreadErrorMode(mode: u32, old: *mut u32) -> i32;
        fn GetVolumeInformationW(
            root: *const u16,
            name: *mut u16,
            name_len: u32,
            serial: *mut u32,
            max_component: *mut u32,
            flags: *mut u32,
            fs_name: *mut u16,
            fs_name_len: u32,
        ) -> i32;
        fn GetDiskFreeSpaceExW(
            root: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const SEM_FAILCRITICALERRORS: u32 = 1;

    let system_drive = std::env::var("SystemDrive")
        .unwrap_or_else(|_| "C:".to_string())
        .to_uppercase();
    let mut volumes = Vec::new();

    // SAFETY: every pointer refers to a live local buffer whose length is
    // passed alongside it, and `root` is NUL-terminated.
    unsafe {
        // An empty card reader otherwise pops up a "please insert a disk" box.
        SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut());

        let mask = GetLogicalDrives();
        for bit in 0..26u8 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let drive = format!("{}:", (b'A' + bit) as char);
            if drive == system_drive {
                continue;
            }
            let path = format!("{}\\", drive);
            let root: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();

            let kind = GetDriveTypeW(root.as_ptr());
            if kind != DRIVE_REMOVABLE && kind != DRIVE_FIXED {
                continue;
            }

            let mut label = [0u16; 261];
            let ready = GetVolumeInformationW(
                root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
            if ready == 0 {
                continue; // a reader slot with no card in it
            }

            let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
            GetDiskFreeSpaceExW(root.as_ptr(), &mut available, &mut total, &mut free);

            let end = label.iter().position(|c| *c == 0).unwrap_or(label.len());
            let label = String::from_utf16_lossy(&label[..end]);
            volumes.push(MountedVolume {
                path,
                name: if label.is_empty() { drive } else { label },
                is_removable: kind == DRIVE_REMOVABLE,
                total_space: total,
                free_space: available,
            });
        }
    }
    Ok(volumes)
}

/// Linux is not a supported target, but the crate has to build there for its
/// tests to run. Folders can still be picked by hand.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn list_volumes() -> Result<Vec<MountedVolume>, String> {
    Ok(Vec::new())
}
