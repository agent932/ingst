use crate::ingest::formats::{self, MediaKind};
use crate::ingest::watch::Watch;
use crate::{LeftOutFile, LeftOutReason, ScannedFile, SourcePath, SourceScanResult};
use chrono::{DateTime, Local};
use std::path::Path;
use std::time::SystemTime;
use walkdir::WalkDir;

pub async fn scan_directory(source: &SourcePath) -> Result<SourceScanResult, Box<dyn std::error::Error + Send + Sync>> {
    let source = source.clone();
    
    tokio::task::spawn_blocking(move || {
        scan_directory_sync(&source)
    }).await.map_err(|e| e.to_string())?
}

/// Decide whether WalkDir should skip an entry *and its children*.
///
/// This has to happen in `filter_entry`, not with `continue` inside the loop:
/// `continue` still lets WalkDir descend into a directory it just rejected.
fn should_prune(entry: &walkdir::DirEntry, exclusions: &[String]) -> bool {
    // Never prune the source root, even if the user picked a hidden folder.
    if entry.depth() == 0 {
        return false;
    }

    let name = entry.file_name().to_string_lossy().to_string();

    // macOS AppleDouble stubs (`._IMG_0001.DNG`) repeat the real file's
    // extension, so a filter that looks only at extensions would happily
    // ingest these 4 KB resource forks as if they were photos.
    if name.starts_with("._") || name == ".DS_Store" {
        return true;
    }

    let is_dir = entry.file_type().is_dir();

    // System directories: .Spotlight-V100, .fseventsd, .Trashes, .ingst …
    if is_dir && name.starts_with('.') {
        return true;
    }

    if is_dir {
        let lower = name.to_lowercase();
        if exclusions.iter().any(|e| lower.contains(e)) {
            return true;
        }
    }

    false
}

pub fn scan_directory_sync(source: &SourcePath) -> Result<SourceScanResult, Box<dyn std::error::Error + Send + Sync>> {
    scan_directory_except(source, None, &Watch::none())
}

/// Scan `source`, not descending into `skip_dir`.
///
/// The planner passes the library here, so choosing a destination inside the
/// source does not feed files that were already ingested back in.
pub fn scan_directory_except(
    source: &SourcePath,
    skip_dir: Option<&Path>,
    watch: &Watch,
) -> Result<SourceScanResult, Box<dyn std::error::Error + Send + Sync>> {
    let path = Path::new(&source.path);

    // Without this, a card pulled out before planning scanned as an empty one.
    std::fs::read_dir(path).map_err(|e| format!("Cannot read {}: {}", source.path, e))?;

    let skip_dir = skip_dir.and_then(|d| d.canonicalize().ok());

    // Canonicalize the source root so symlink targets can be safely compared.
    let canonical_root = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

    let mut files: Vec<ScannedFile> = Vec::new();
    let mut video_count = 0;
    let mut photo_count = 0;
    let mut audio_count = 0;
    let mut other_count = 0;
    let mut total_size: u64 = 0;
    let mut left_out: Vec<LeftOutFile> = Vec::new();

    let exclusions: Vec<String> = source.exclusions.iter()
        .map(|e| e.to_lowercase())
        .collect();

    for entry in WalkDir::new(path)
        .follow_links(true)
        .into_iter()
        .filter_entry(|e| {
            let is_library = e.depth() > 0
                && e.file_type().is_dir()
                && skip_dir.is_some()
                && e.path().canonicalize().ok() == skip_dir;
            !is_library && !should_prune(e, &exclusions)
        })
    {
        watch.check()?;
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                // A folder that cannot be opened hides everything inside it, so
                // it has to be reported rather than silently passed over.
                let at = e.path().unwrap_or(path).to_string_lossy().to_string();
                log::warn!("Could not read {}: {}", at, e);
                left_out.push(LeftOutFile { path: at, size: 0, reason: LeftOutReason::Unreadable });
                continue;
            }
        };

        // Symlink guard: reject any entry whose resolved path escapes the source root.
        if entry.path_is_symlink() {
            match entry.path().canonicalize() {
                Ok(real_path) if real_path.starts_with(&canonical_root) => {}
                _ => {
                    log::warn!("Skipping symlink that escapes source root: {:?}", entry.path());
                    left_out.push(LeftOutFile {
                        path: entry.path().to_string_lossy().to_string(),
                        size: 0,
                        reason: LeftOutReason::Unreadable,
                    });
                    continue;
                }
            }
        }
        if entry.file_type().is_dir() {
            continue;
        }

        let file_path = entry.path();
        
        if !file_path.is_file() {
            continue;
        }
        
        // Anything not in the format registry is left on the card.
        let format = match formats::classify(file_path) {
            Some(f) => f,
            None => {
                other_count += 1;
                left_out.push(LeftOutFile {
                    path: file_path.to_string_lossy().to_string(),
                    size: entry.metadata().map(|m| m.len()).unwrap_or(0),
                    reason: if formats::is_camera_preview(file_path) {
                        LeftOutReason::Preview
                    } else {
                        LeftOutReason::Unrecognised
                    },
                });
                continue;
            }
        };

        match format.kind {
            MediaKind::Video => video_count += 1,
            MediaKind::Photo => photo_count += 1,
            MediaKind::Audio => audio_count += 1,
        }
        let file_type = format.kind.as_str();

        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => {
                left_out.push(LeftOutFile {
                    path: file_path.to_string_lossy().to_string(),
                    size: 0,
                    reason: LeftOutReason::Unreadable,
                });
                continue;
            }
        };
        let size = metadata.len();
        total_size += size;
        
        let modified = metadata
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let modified_str = format_datetime(modified);
        
        let created = metadata
            .created()
            .ok()
            .map(format_datetime);
        
        let file_name = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        watch.reading(files.len(), &file_name);
        let (capture_date, device_name) = crate::ingest::metadata::extract_metadata_sync(
            file_path,
            modified,
        );

        // Cameras that write no usable metadata often still encode the local
        // capture time in the filename (VID_20260723_073020_002.mp4).
        let capture_date = capture_date
            .or_else(|| crate::ingest::metadata::timestamp_from_filename(&file_name));

        files.push(ScannedFile {
            path: file_path.to_string_lossy().to_string(),
            name: file_name,
            size,
            modified: modified_str,
            created,
            capture_date,
            device_name,
            file_type: file_type.to_string(),
            hash: None,
        });
    }
    
    log::info!("Scanned {} files from {}", files.len(), source.path);
    
    Ok(SourceScanResult {
        source: source.clone(),
        files,
        total_size,
        video_count,
        photo_count,
        audio_count,
        other_count,
        left_out,
    })
}

pub async fn get_destination_info(path: &str) -> Result<crate::DestInfo, Box<dyn std::error::Error + Send + Sync>> {
    let path = path.to_string();
    
    tokio::task::spawn_blocking(move || {
        get_destination_info_sync(&path)
    }).await.map_err(|e| e.to_string())?
}

fn get_destination_info_sync(path: &str) -> Result<crate::DestInfo, Box<dyn std::error::Error + Send + Sync>> {
    let path = Path::new(path);
    let exists = path.exists();
    
    let writable = if exists {
        std::fs::metadata(path)
            .map(|m| m.permissions().readonly())
            .unwrap_or(true) == false
    } else {
        if let Some(parent) = path.parent() {
            parent.exists() && std::fs::metadata(parent)
                .map(|m| m.permissions().readonly())
                .unwrap_or(true) == false
        } else {
            false
        }
    };
    
    // The library may not exist yet; its nearest existing parent is on the
    // same volume, and asking about a missing path just fails.
    let free_space = path
        .ancestors()
        .find(|p| p.exists())
        .and_then(get_free_space);
    
    Ok(crate::DestInfo {
        path: path.to_string_lossy().to_string(),
        exists,
        writable,
        free_space,
    })
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(unused_variables))]
fn get_free_space(path: &Path) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        let output = Command::new("df")
            .arg("-k")
            .arg(path)
            .output()
            .ok()?;
        
        let output_str = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = output_str.lines().collect();
        
        if lines.len() >= 2 {
            let parts: Vec<&str> = lines[1].split_whitespace().collect();
            if parts.len() >= 4 {
                return parts[3].parse::<u64>().ok().map(|v| v * 1024);
            }
        }
        None
    }
    
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        
        let path_wide: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        
        let mut free_bytes: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free_bytes: u64 = 0;
        
        unsafe {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetDiskFreeSpaceExW(
                    lpDirectoryName: *const u16,
                    lpFreeBytesAvailableToCaller: *mut u64,
                    lpTotalNumberOfBytes: *mut u64,
                    lpTotalNumberOfFreeBytes: *mut u64,
                ) -> i32;
            }
            
            if GetDiskFreeSpaceExW(
                path_wide.as_ptr(),
                &mut free_bytes,
                &mut total_bytes,
                &mut total_free_bytes,
            ) != 0 {
                return Some(free_bytes);
            }
        }
        None
    }
    
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Local wall-clock time, matching EXIF and filename stamps. In UTC, a clip
/// recorded late on the last evening of a month was filed under the next one.
pub(crate) fn format_datetime(time: SystemTime) -> String {
    let datetime: DateTime<Local> = time.into();
    datetime.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Human-readable label for a *source root* — a card, drive, or folder.
///
/// Note this expects the source root, not a path to a file inside it: passing a
/// file path yields the file's own name, which is never a useful device name.
pub fn get_source_label(path: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        // Cards and external drives mount at /Volumes/<NAME>; that name is the
        // volume label the user sees in Finder.
        if let Some(rest) = path.strip_prefix("/Volumes/") {
            let name = rest.split('/').next().unwrap_or_default();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }

    let p = Path::new(path);

    if let Some(name) = p.file_name().map(|n| n.to_string_lossy().to_string()) {
        if !name.is_empty() {
            return name;
        }
    }

    // Bare drive roots (Windows `D:\`, Unix `/`) have no file_name component.
    let fallback: String = path.chars().filter(|c| c.is_alphanumeric()).collect();
    if fallback.is_empty() {
        "UnknownSource".to_string()
    } else {
        fallback
    }
}
