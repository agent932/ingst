use crate::{FileEvent, IngestOptions, IngestPlan, IngestResult, ProgressEvent};
use crate::ingest::logging::create_log_entry;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Maximum number of files copied concurrently.
const MAX_PARALLEL: usize = 4;

/// How often in-flight byte progress is pushed to the UI.
const TICK_MS: u64 = 200;

/// A file currently being transferred.
struct InFlightFile {
    /// Bytes written so far.
    bytes: Arc<AtomicU64>,
    /// Total size of the file.
    total: u64,
    /// Set once the write finishes and checksum verification begins.
    verifying: Arc<AtomicBool>,
    /// Bytes hashed during verification. The source is hashed while copying, so
    /// only the copy is read back and this counts up to `total`.
    hashed: Arc<AtomicU64>,
}

/// Files currently being transferred, keyed by source path.
type InFlight = Arc<Mutex<HashMap<String, InFlightFile>>>;

#[allow(clippy::too_many_arguments)]
fn emit_progress(
    app: &AppHandle,
    current_file: String,
    current_index: usize,
    total: usize,
    bytes_copied: u64,
    total_bytes: u64,
    current_file_bytes: u64,
    current_file_total: u64,
    elapsed_secs: u64,
    status: &str,
) {
    app.emit(
        "ingest-progress",
        &ProgressEvent {
            current_file,
            current_index,
            total,
            bytes_copied,
            total_bytes,
            current_file_bytes,
            current_file_total,
            elapsed_secs,
            status: status.to_string(),
        },
    )
    .ok();
}

fn emit_file(app: &AppHandle, index: usize, status: &str) {
    app.emit("ingest-file", &FileEvent { index, status: status.to_string() }).ok();
}

pub async fn execute_plan<F, P>(
    app: &AppHandle,
    plan: &IngestPlan,
    options: &IngestOptions,
    is_cancelled: F,
    is_paused: P,
) -> Result<IngestResult, Box<dyn std::error::Error + Send + Sync>>
where
    F: Fn() -> bool + Send + Sync,
    P: Fn() -> bool + Send + Sync,
{
    let start_time = Instant::now();

    // Shared atomic counters updated by each task.
    let success_count  = Arc::new(AtomicUsize::new(0));
    let skipped_count  = Arc::new(AtomicUsize::new(0));
    let error_count    = Arc::new(AtomicUsize::new(0));
    let bytes_copied   = Arc::new(AtomicU64::new(0));
    let completed_count = Arc::new(AtomicUsize::new(0));

    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log_entries: Arc<Mutex<Vec<crate::ingest::logging::LogEntry>>> =
        Arc::new(Mutex::new(Vec::new()));

    let total       = plan.operations.len();
    let total_bytes = plan.total_size;

    let semaphore = Arc::new(Semaphore::new(MAX_PARALLEL));

    let in_flight: InFlight = Arc::new(Mutex::new(HashMap::new()));

    // Emit initial progress.
    emit_progress(
        app,
        "Starting...".to_string(),
        0,
        total,
        0,
        total_bytes,
        0,
        0,
        0,
        "starting",
    );

    // Ticker: pushes byte-level progress for whatever is currently copying.
    //
    // Events are emitted straight from `AppHandle`, which is `Send + Sync`.
    // The previous implementation funnelled them through a `std::sync::mpsc`
    // channel drained by `tokio::spawn`, where the blocking `recv()` parked a
    // runtime worker instead of yielding — the UI froze on "Starting..." for
    // the whole ingest while files copied normally underneath.
    let ticker_done = Arc::new(AtomicBool::new(false));
    {
        let app = app.clone();
        let in_flight = in_flight.clone();
        let completed_bytes = bytes_copied.clone();
        let completed_count = completed_count.clone();
        let done = ticker_done.clone();

        tokio::spawn(async move {
            while !done.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(TICK_MS)).await;
                if done.load(Ordering::SeqCst) {
                    break;
                }

                let snapshot = {
                    let map = in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    let live: u64 = map.values().map(|f| f.bytes.load(Ordering::SeqCst)).sum();
                    // With several copies in flight, report the largest as the
                    // "current" file — it is the one the user is waiting on.
                    map.iter()
                        .max_by_key(|(_, f)| f.total)
                        .map(|(path, f)| {
                            let verifying = f.verifying.load(Ordering::SeqCst);
                            // During verification report hashing progress instead.
                            let (bytes, of) = if verifying {
                                (f.hashed.load(Ordering::Relaxed), f.total)
                            } else {
                                (f.bytes.load(Ordering::SeqCst), f.total)
                            };
                            (path.clone(), bytes, of, verifying, live)
                        })
                };

                if let Some((path, file_bytes, file_total, verifying, live)) = snapshot {
                    emit_progress(
                        &app,
                        path,
                        completed_count.load(Ordering::SeqCst),
                        total,
                        completed_bytes.load(Ordering::SeqCst) + live,
                        total_bytes,
                        file_bytes,
                        file_total,
                        start_time.elapsed().as_secs(),
                        if verifying { "verifying" } else { "processing" },
                    );
                }
            }
        });
    }

    let mut join_set: JoinSet<()> = JoinSet::new();

    'outer: for (index, operation) in plan.operations.iter().enumerate() {
        // Acquire a semaphore slot with periodic cancel/pause checks.
        let permit = loop {
            if is_cancelled() {
                break 'outer;
            }
            while is_paused() && !is_cancelled() {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if is_cancelled() {
                break 'outer;
            }

            match tokio::time::timeout(
                Duration::from_millis(100),
                semaphore.clone().acquire_owned(),
            )
            .await
            {
                Ok(Ok(permit)) => break permit,
                Ok(Err(_))    => break 'outer, // semaphore closed (shouldn't happen)
                Err(_)        => continue,      // timeout — re-check cancel/pause
            }
        };

        // Clone everything the task needs.
        let op               = operation.clone();
        let bytes_copied_c   = bytes_copied.clone();
        let success_count_c  = success_count.clone();
        let skipped_count_c  = skipped_count.clone();
        let error_count_c    = error_count.clone();
        let completed_count_c = completed_count.clone();
        let log_entries_c    = log_entries.clone();
        let errors_c         = errors.clone();
        let app_c            = app.clone();
        let in_flight_c      = in_flight.clone();

        join_set.spawn(async move {
            let _permit = permit; // released when this scope exits

            let tracker = Arc::new(AtomicU64::new(0));
            let verifying = Arc::new(AtomicBool::new(false));
            let hashed = Arc::new(AtomicU64::new(0));
            let is_transfer = matches!(op.action.as_str(), "copy" | "move");

            // Register with the ticker so its bytes show up in live progress.
            if is_transfer {
                emit_file(&app_c, index, "copying");
                in_flight_c
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        op.source_path.clone(),
                        InFlightFile {
                            bytes: tracker.clone(),
                            total: op.size,
                            verifying: verifying.clone(),
                            hashed: hashed.clone(),
                        },
                    );
            }

            // Emit start-of-file progress.
            emit_progress(
                &app_c,
                op.source_path.clone(),
                completed_count_c.load(Ordering::SeqCst),
                total,
                bytes_copied_c.load(Ordering::SeqCst),
                total_bytes,
                0,
                if is_transfer { op.size } else { 0 },
                start_time.elapsed().as_secs(),
                "processing",
            );

            // Whole-file hash of anything actually transferred, recorded so a
            // later run can confirm a duplicate without re-reading the library.
            let mut full_hash: Option<String> = None;

            // Ok(true)  → bytes were actually transferred
            // Ok(false) → intentionally skipped, nothing written
            let result: Result<bool, Box<dyn std::error::Error + Send + Sync>> =
                match op.action.as_str() {
                    "skip" => Ok(false),
                    "copy" => {
                        let source  = op.source_path.clone();
                        let dest    = op.dest_path.clone();
                        let tracker = tracker.clone();
                        let verifying_c = verifying.clone();
                        let hashed_c = hashed.clone();

                        match tokio::task::spawn_blocking(move || {
                            copy_verified(&source, &dest, tracker, verifying_c, hashed_c)
                        })
                        .await
                        {
                            Ok(Ok(hash)) => {
                                full_hash = Some(hash);
                                Ok(true)
                            }
                            Ok(Err(e)) => Err(e),
                            Err(e)     => Err(Box::new(e) as Box<dyn std::error::Error + Send + Sync>),
                        }
                    }
                    "move" => {
                        let source  = op.source_path.clone();
                        let dest    = op.dest_path.clone();
                        let tracker = tracker.clone();
                        let verifying_c = verifying.clone();
                        let hashed_c = hashed.clone();

                        match tokio::task::spawn_blocking(move || {
                            move_file_with_progress(&source, &dest, tracker, verifying_c, hashed_c)
                        })
                        .await
                        {
                            Ok(Ok(hash)) => {
                                full_hash = hash;
                                Ok(true)
                            }
                            Ok(Err(e)) => Err(e),
                            Err(e)     => Err(Box::new(e) as Box<dyn std::error::Error + Send + Sync>),
                        }
                    }
                    _ => Ok(false),
                };

            if is_transfer {
                in_flight_c
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&op.source_path);
            }

            if is_transfer {
                emit_file(&app_c, index, if result.is_ok() { "done" } else { "error" });
            }

            match result {
                Ok(true) => {
                    success_count_c.fetch_add(1, Ordering::SeqCst);
                    bytes_copied_c.fetch_add(op.size, Ordering::SeqCst);
                    let mut entry = create_log_entry(
                        &op.source_path,
                        &op.dest_path,
                        op.size,
                        op.hash.clone(),
                        op.capture_date.clone(),
                        op.device_name.clone(),
                        "success",
                        None,
                    );
                    entry.full_hash = full_hash.clone();
                    log_entries_c
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(entry);
                }
                Ok(false) => {
                    skipped_count_c.fetch_add(1, Ordering::SeqCst);
                    log_entries_c
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(create_log_entry(
                            &op.source_path,
                            &op.dest_path,
                            op.size,
                            op.hash.clone(),
                            op.capture_date.clone(),
                            op.device_name.clone(),
                            "skipped",
                            None,
                        ));
                }
                Err(e) => {
                    error_count_c.fetch_add(1, Ordering::SeqCst);
                    let msg = format!("{}: {}", op.source_path, e);
                    errors_c
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(msg.clone());
                    log::error!("Error processing file: {}", msg);
                    log_entries_c
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(create_log_entry(
                            &op.source_path,
                            &op.dest_path,
                            op.size,
                            op.hash.clone(),
                            op.capture_date.clone(),
                            op.device_name.clone(),
                            "error",
                            Some(e.to_string()),
                        ));
                }
            }

            // Emit completion progress for this file.
            let done = completed_count_c.fetch_add(1, Ordering::SeqCst) + 1;
            emit_progress(
                &app_c,
                op.source_path.clone(),
                done,
                total,
                bytes_copied_c.load(Ordering::SeqCst),
                total_bytes,
                if is_transfer { op.size } else { 0 },
                if is_transfer { op.size } else { 0 },
                start_time.elapsed().as_secs(),
                "processing",
            );
        });
    }

    // Wait for all in-flight tasks to finish.
    while join_set.join_next().await.is_some() {}

    ticker_done.store(true, Ordering::SeqCst);

    // Cancelling breaks out of the dispatch loop, so operations never reached
    // are simply absent from the counts. Record it so the UI can say the run
    // was stopped rather than claiming it finished.
    let cancelled = is_cancelled();

    // The files are already in place by now. Failing the whole run because its
    // record did not save told the user nothing had been transferred, which is
    // false, and after a move dangerously so.
    let (log_path, log_warning) = match crate::ingest::logging::save_log(
        &options.dest_root,
        &plan
            .operations
            .iter()
            .map(|o| o.source_path.clone())
            .collect::<Vec<_>>(),
        options,
        &log_entries.lock().unwrap_or_else(|e| e.into_inner()),
    ) {
        Ok(path) => (path, None),
        Err(e) => {
            log::error!("{}", e);
            (String::new(), Some(e.to_string()))
        }
    };

    let final_bytes = bytes_copied.load(Ordering::SeqCst);

    emit_progress(
        app,
        if cancelled { "Cancelled" } else { "Complete" }.to_string(),
        completed_count.load(Ordering::SeqCst),
        total,
        final_bytes,
        total_bytes,
        0,
        0,
        start_time.elapsed().as_secs(),
        if cancelled { "cancelled" } else { "complete" },
    );

    let success = success_count.load(Ordering::SeqCst);
    let skipped = skipped_count.load(Ordering::SeqCst);
    let errors_n = error_count.load(Ordering::SeqCst);
    let final_errors = errors.lock().unwrap_or_else(|e| e.into_inner()).clone();

    log::info!(
        "Ingest {}: {} success, {} skipped, {} errors ({} of {} operations reached)",
        if cancelled { "cancelled" } else { "complete" },
        success,
        skipped,
        errors_n,
        completed_count.load(Ordering::SeqCst),
        total
    );

    Ok(IngestResult {
        success_count: success,
        skipped_count: skipped,
        error_count:   errors_n,
        errors:        final_errors,
        log_path,
        log_warning,
        cancelled,
        remaining_count: total.saturating_sub(completed_count.load(Ordering::SeqCst)),
    })
}

/// Sidecar path a copy is written to before it is verified: `IMG_0001.jpg`
/// becomes `IMG_0001.jpg.part`.
fn part_path(dest: &Path) -> std::path::PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Copy through a `.part` sidecar, verify it, then rename into place.
///
/// Writing straight to the final path meant an interrupted copy — crash, force
/// quit, drive unplugged — left a truncated file under a real media name that
/// nothing marked as bad, and which the next ingest treated as an existing file
/// and wrote a `_1` beside instead of repairing. Because rename is atomic, a
/// file at its final path is now always complete and checksum-verified.
fn copy_verified(
    source: &str,
    dest: &str,
    bytes_tracker: Arc<AtomicU64>,
    verifying: Arc<AtomicBool>,
    hashed: Arc<AtomicU64>,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let dest_path = Path::new(dest);

    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let temp_path = part_path(dest_path);
    let temp = temp_path.to_string_lossy().to_string();

    // Discard any leftover .part from an earlier interrupted run.
    let _ = std::fs::remove_file(&temp_path);

    // Hash of the source, computed during the copy rather than by re-reading it.
    let src_hash = match copy_file_hashing(source, &temp, bytes_tracker) {
        Ok(h) => h,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    verifying.store(true, Ordering::SeqCst);

    // Read the copy back and compare. This catches a truncated or corrupted
    // write; it cannot vouch for the physical media, since the read may be
    // served from the page cache.
    let dst_hash = match crate::utils::hashing::full_hash_with_progress(&temp, Some(&hashed)) {
        Ok(h) => h,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    if src_hash != dst_hash {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "Checksum mismatch after copy — source: {} dest: {}",
            src_hash, dst_hash
        )
        .into());
    }

    if let Err(e) = refuse_overwrite(dest_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    std::fs::rename(&temp_path, dest_path)?;
    sync_parent_dir(dest_path);

    // Returned so the log and dedup index can record it: a stored whole-file
    // hash lets a later run confirm a duplicate by reading only the source.
    Ok(src_hash)
}

/// The plan picked a free name, but time has passed since. Rename replaces
/// silently, so anything that has appeared there meanwhile would be lost.
fn refuse_overwrite(dest: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if dest.exists() {
        return Err(format!(
            "{} appeared after the plan was made, so it was left alone",
            dest.display()
        )
        .into());
    }
    Ok(())
}

/// Make the rename itself durable. Best effort: some network and FAT volumes
/// refuse it, and the file's own contents are already flushed by this point.
fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
            log::debug!("Could not sync {:?}: {}", dir, e);
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Copy `source` to `dest`, returning the SHA-256 of the bytes as they stream past.
///
/// The copy already reads every byte of the source, so folding them into a hash
/// here is nearly free and removes an entire re-read during verification. That
/// read was the expensive one: the source is typically a card, the slowest
/// device in the chain. Verification then only has to read back the copy.
fn copy_file_hashing(
    source: &str,
    dest: &str,
    bytes_tracker: Arc<AtomicU64>,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    use sha2::{Digest, Sha256};

    let source_path = Path::new(source);
    let dest_path   = Path::new(dest);

    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut bytes_written: u64 = 0;
    let chunk_size: usize = 4 * 1024 * 1024; // 4 MB

    let mut source_file = std::fs::File::open(source_path)?;
    let mut dest_file   = std::fs::File::create(dest_path)?;

    let mut buffer = vec![0u8; chunk_size];
    let mut hasher = Sha256::new();

    loop {
        let bytes_read = std::io::Read::read(&mut source_file, &mut buffer)?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
        std::io::Write::write_all(&mut dest_file, &buffer[..bytes_read])?;
        bytes_written += bytes_read as u64;
        bytes_tracker.store(bytes_written, Ordering::SeqCst);
    }

    // Keep the original's modified time. Audio and camera-raw video carry no
    // other date, so without this the day it was recorded is lost for good once
    // the card is formatted.
    let modified = source_file.metadata().and_then(|m| m.modified());
    if let Err(e) = modified
        .and_then(|t| dest_file.set_times(std::fs::FileTimes::new().set_modified(t)))
    {
        log::warn!("Could not keep the original date on {}: {}", dest, e);
    }

    // Force the bytes to the drive, not just to the OS cache: a move deletes
    // the original next, and a card may be formatted or a drive unplugged the
    // moment the app says it is done. Then close it for verification.
    dest_file.sync_all()?;
    drop(dest_file);

    Ok(hex::encode(hasher.finalize()))
}

fn move_file_with_progress(
    source: &str,
    dest: &str,
    bytes_tracker: Arc<AtomicU64>,
    verifying: Arc<AtomicBool>,
    hashed: Arc<AtomicU64>,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    let source_path = Path::new(source);
    let dest_path   = Path::new(dest);

    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    refuse_overwrite(dest_path)?;

    // Try rename first (fast, same volume, and already atomic). Nothing is read,
    // so there is no whole-file hash to report.
    if std::fs::rename(source_path, dest_path).is_ok() {
        let size = dest_path.metadata().map(|m| m.len()).unwrap_or(0);
        bytes_tracker.store(size, Ordering::SeqCst);
        return Ok(None);
    }

    // Cross-volume: copy through .part and verify before touching the original,
    // so a failure anywhere leaves the source intact.
    let hash = copy_verified(source, dest, bytes_tracker, verifying, hashed)?;
    std::fs::remove_file(source_path)
        .map_err(|e| format!("Copied and verified, but the original could not be removed: {}", e))?;

    Ok(Some(hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// The digest computed while streaming must equal a plain full-file hash,
    /// otherwise every verification would fail on a perfectly good copy.
    #[test]
    fn streamed_hash_matches_full_hash() {
        let dir = tmpdir("ingst_stream_hash");
        let src = dir.join("src.bin");
        let dst = dir.join("dst.bin");

        // Larger than the 4 MB copy chunk, so several updates are folded in.
        let data: Vec<u8> = (0..10_u32 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();

        let tracker = Arc::new(AtomicU64::new(0));
        let streamed = copy_file_hashing(
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
            tracker.clone(),
        )
        .unwrap();

        let reference = crate::utils::hashing::full_hash(src.to_str().unwrap()).unwrap();
        assert_eq!(streamed, reference, "streamed digest must match full_hash");

        let copied = crate::utils::hashing::full_hash(dst.to_str().unwrap()).unwrap();
        assert_eq!(streamed, copied, "copy must be byte-identical to source");

        // The ticker reports this counter as the file's progress, so it has to
        // hold the running total, not the size of the last chunk.
        assert_eq!(
            tracker.load(Ordering::SeqCst),
            data.len() as u64,
            "progress tracker must end at the full file size"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A successful copy leaves a byte-identical file at its final path and no
    /// .part behind. The content check matters as much as the path: a copy of
    /// the right length holding the wrong bytes is the silent corruption the
    /// whole verify step exists to prevent.
    #[test]
    fn copy_verified_renames_and_leaves_no_part() {
        let dir = tmpdir("ingst_copy_verified");
        let src = dir.join("clip.mp4");
        let dst = dir.join("out").join("clip.mp4");

        // Varying bytes across a chunk boundary, so a copy that repeated or
        // dropped a chunk would not still hash equal.
        let data: Vec<u8> = (0..5_u32 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();

        copy_verified(
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        )
        .unwrap();

        assert!(dst.exists(), "file must land at its final path");
        assert!(!part_path(&dst).exists(), ".part must not survive a successful copy");
        assert_eq!(std::fs::metadata(&dst).unwrap().len(), data.len() as u64);
        assert_eq!(
            crate::utils::hashing::full_hash(src.to_str().unwrap()).unwrap(),
            crate::utils::hashing::full_hash(dst.to_str().unwrap()).unwrap(),
            "the file at the final path must be byte-identical to the source"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A copy that fails must leave nothing at the destination. A file sitting
    /// at the final path is the app's only proof that a transfer completed and
    /// verified: the next ingest treats it as footage already safely ingested,
    /// and `resolve_collision` writes a `_1` beside it rather than repairing it.
    #[test]
    fn failed_copy_leaves_nothing_at_the_destination() {
        let dir = tmpdir("ingst_copy_failure");
        let missing = dir.join("card").join("never_written.mp4");
        let dst = dir.join("out").join("clip.mp4");

        let result = copy_verified(
            missing.to_str().unwrap(),
            dst.to_str().unwrap(),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        );

        assert!(result.is_err(), "an unreadable source must fail the copy");
        assert!(!dst.exists(), "a failed copy must not leave a file at the final path");
        assert!(
            !part_path(&dst).exists(),
            "a failed copy must not leave a .part behind — the destination is \
             only ever created after the source opens"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    fn copy(src: &Path, dst: &Path) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        copy_verified(
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        )
    }

    /// For audio and camera raw the modified time is the only record of when
    /// the file was made. Losing it is permanent once the card is formatted.
    #[test]
    fn a_copy_keeps_the_original_modified_time() {
        let dir = tmpdir("ingst_copy_mtime");
        let (src, dst) = (dir.join("a.wav"), dir.join("out.wav"));
        std::fs::write(&src, b"audio").unwrap();
        let shot = std::time::UNIX_EPOCH + Duration::from_secs(1_551_700_800);
        std::fs::File::options().write(true).open(&src).unwrap().set_modified(shot).unwrap();

        copy(&src, &dst).unwrap();

        assert_eq!(dst.metadata().unwrap().modified().unwrap(), shot);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Something that turned up at the destination after planning is not ours
    /// to replace, whether the file is being copied or moved.
    #[test]
    fn an_existing_file_is_never_overwritten() {
        let dir = tmpdir("ingst_no_overwrite");
        let (src, dst) = (dir.join("a.mp4"), dir.join("b.mp4"));
        std::fs::write(&src, b"new").unwrap();
        std::fs::write(&dst, b"older footage").unwrap();

        assert!(copy(&src, &dst).is_err());
        assert!(move_file_with_progress(
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        )
        .is_err());

        assert_eq!(std::fs::read(&dst).unwrap(), b"older footage");
        assert!(src.exists() && !part_path(&dst).exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
