use crate::{
    IngestOperation, IngestOptions, IngestPlan, LeftOutFile, LeftOutReason, ScannedFile, SourcePath,
};
use crate::ingest::{formats, scanner};
use crate::ingest::logging;
use crate::ingest::watch::Watch;
use crate::utils::hashing;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub async fn build_plan(
    sources: Vec<SourcePath>,
    options: &IngestOptions,
    watch: Watch<'static>,
) -> Result<IngestPlan, Box<dyn std::error::Error + Send + Sync>> {
    let sources_clone = sources.clone();
    let options_clone = options.clone();
    
    tokio::task::spawn_blocking(move || {
        build_plan_watched(sources_clone, &options_clone, &watch)
    }).await.map_err(|e| e.to_string())?
}

/// Files that belong to a clip and must travel with it.
const SIDECAR_EXTENSIONS: &[&str] = &["xmp", "srt", "lut", "xml", "edl"];

pub fn build_plan_sync(
    sources: Vec<SourcePath>,
    options: &IngestOptions,
) -> Result<IngestPlan, Box<dyn std::error::Error + Send + Sync>> {
    build_plan_watched(sources, options, &Watch::none())
}

/// Build a plan, reporting to `watch` and giving up as soon as it says to.
pub fn build_plan_watched(
    sources: Vec<SourcePath>,
    options: &IngestOptions,
    watch: &Watch,
) -> Result<IngestPlan, Box<dyn std::error::Error + Send + Sync>> {
    // Each file is paired with the label of the source it came from, so that a
    // file whose own metadata has no device name can fall back to the card or
    // folder it was read from.
    let mut all_files: Vec<(ScannedFile, String)> = Vec::new();
    let mut left_out: Vec<(LeftOutFile, String)> = Vec::new();

    let dest_root = Path::new(&options.dest_root);

    for source in &sources {
        let result = scanner::scan_directory_except(source, Some(dest_root), watch)?;
        let source_label = if source.label.trim().is_empty() {
            scanner::get_source_label(&source.path)
        } else {
            source.label.clone()
        };
        all_files.extend(result.files.into_iter().map(|f| (f, source_label.clone())));
        left_out.extend(result.left_out.into_iter().map(|f| (f, source_label.clone())));
    }

    // Many cameras write a device name onto stills but nothing onto video —
    // the Insta360 Luna Ultra writes full EXIF to .dng/.jpg and leaves .mp4
    // with only creation_time. Letting files that resolved a device lend it to
    // their neighbours keeps one shoot in one folder, instead of splitting it
    // between the camera name and the card name.
    let dir_device = infer_device_by_directory(&all_files);

    // A forced date replaces what the files claim, for cameras whose clock is
    // wrong. Validated once here rather than per file: a value that is not a
    // real year and month is ignored outright, so a bad override can never
    // produce a nonsense folder.
    let forced_date = options
        .force_date
        .clone()
        .filter(|d| parse_year_month(d).is_some());

    if options.force_date.is_some() && forced_date.is_none() {
        log::warn!(
            "Ignoring unusable force_date {:?}; filing by each file's own date instead",
            options.force_date
        );
    }

    // Companions are matched against names the scan really saw rather than by
    // probing constructed ones. Probing was wrong twice over on case-insensitive
    // filesystems (APFS, NTFS, exFAT): `A001.xmp` and `A001.XMP` both reported
    // as existing, so every sidecar was planned twice; and building the name
    // from a lower-cased stem broke the pairing an NLE relies on.
    let mut sidecars: HashMap<PathBuf, Vec<LeftOutFile>> = HashMap::new();
    for (file, _) in &left_out {
        let path = Path::new(&file.path);
        let is_sidecar = file.reason == LeftOutReason::Unrecognised
            && SIDECAR_EXTENSIONS.contains(&formats::extension_of(path).as_str());
        if let (true, Some(parent)) = (is_sidecar, path.parent()) {
            sidecars.entry(parent.to_path_buf()).or_default().push(file.clone());
        }
    }

    let mut planner = Planner {
        watch,
        options,
        dest_root,
        forced_date,
        dir_device,
        // Hashes from previous ingests, so re-reading a card is idempotent.
        seen_hashes: if options.skip_duplicates {
            logging::load_existing_hashes(&options.dest_root)
        } else {
            HashMap::new()
        },
        planned_here: HashMap::new(),
        claimed: HashSet::new(),
        operations: Vec::new(),
        unreadable: Vec::new(),
    };

    let mut paired: HashSet<String> = HashSet::new();
    for (index, (file, source_label)) in all_files.iter().enumerate() {
        watch.check()?;
        watch.comparing(index, all_files.len(), &file.name, 0, file.size);
        let clip = match planner.add_file(file, source_label) {
            Some(op) => op,
            None => continue,
        };

        // Straight after the clip, not at the end of the plan, so stopping an
        // ingest part-way cannot leave every companion behind. And for clips
        // that are already in the library too, so one that was missed by an
        // interrupted run is picked up by the next.
        let source = Path::new(&file.path);
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let nearby = source.parent().and_then(|p| sidecars.get(p));
        for sidecar in nearby.into_iter().flatten() {
            if is_sidecar_of(Path::new(&sidecar.path), &stem) && paired.insert(sidecar.path.clone())
            {
                planner.add_sidecar(sidecar, &stem, &clip);
            }
        }
    }

    // A check stopped part-way through its last file must not pass for a plan.
    watch.check()?;

    left_out.retain(|(file, _)| !paired.contains(&file.path));

    if options.include_unrecognised {
        let (unreadable, wanted): (Vec<_>, Vec<_>) = left_out
            .into_iter()
            .partition(|(file, _)| file.reason == LeftOutReason::Unreadable);
        left_out = unreadable;
        for (file, source_label) in wanted {
            watch.check()?;
            match describe_unrecognised(&file) {
                Ok(described) => {
                    planner.add_file(&described, &source_label);
                }
                Err(e) => {
                    log::warn!("Could not read {}: {}", file.path, e);
                    planner.unreadable.push(LeftOutFile { reason: LeftOutReason::Unreadable, ..file });
                }
            }
        }
    }

    let mut left_out: Vec<LeftOutFile> = left_out.into_iter().map(|(file, _)| file).collect();
    left_out.append(&mut planner.unreadable);

    let operations = planner.operations;
    let transfers = || operations.iter().filter(|o| o.action != "skip");
    let total_files = transfers().count();
    let total_size: u64 = transfers().map(|o| o.size).sum();
    let duplicate_count = operations.len() - total_files;

    log::info!(
        "Built plan: {} operations, {} total size, {} duplicates, {} left out",
        operations.len(),
        total_size,
        duplicate_count,
        left_out.len()
    );

    Ok(IngestPlan {
        operations,
        total_files,
        total_size,
        duplicate_count,
        left_out,
    })
}

/// State carried from file to file while a plan is built.
struct Planner<'a> {
    watch: &'a Watch<'a>,
    options: &'a IngestOptions,
    dest_root: &'a Path,
    forced_date: Option<String>,
    dir_device: HashMap<String, String>,
    seen_hashes: HashMap<String, logging::IndexEntry>,
    /// Source path to destination, for files this plan is about to write. A
    /// duplicate of one of these is in the library only once it has been copied.
    planned_here: HashMap<String, String>,
    /// Destination paths already handed out during this plan. Without this, two
    /// source files with the same name landing in the same folder would both be
    /// assigned the same destination and the second would overwrite the first —
    /// `resolve_collision` alone can only see files already on disk.
    claimed: HashSet<String>,
    operations: Vec<IngestOperation>,
    unreadable: Vec<LeftOutFile>,
}

impl Planner<'_> {
    /// Plan one file, returning its operation, or `None` if it was not planned.
    fn add_file(&mut self, file: &ScannedFile, source_label: &str) -> Option<IngestOperation> {
        let capture_date = match &self.forced_date {
            // Midday, so the stored timestamp cannot land on a neighbouring
            // day if anything downstream shifts it by a timezone.
            Some(d) => Some(format!("{}T12:00:00", d)),
            None => file.capture_date.clone().or_else(|| Some(file.modified.clone())),
        };

        let device_name = file.device_name.clone()
            .filter(|d| !d.trim().is_empty())
            .or_else(|| {
                Path::new(&file.path)
                    .parent()
                    .and_then(|p| self.dir_device.get(p.to_string_lossy().as_ref()).cloned())
            })
            .unwrap_or_else(|| source_label.to_string());
        let device_name = sanitize_device_name(&device_name);

        // A date that can't be read is filed under a folder a user can recognise
        // and go looking through, rather than under whatever the string happened
        // to start with.
        let (year, month) = capture_date
            .as_ref()
            .and_then(|d| parse_year_month(d))
            .or_else(|| parse_year_month(&file.modified))
            .unwrap_or_else(|| ("UnknownDate".to_string(), "UnknownMonth".to_string()));

        let dest_dir = self.dest_root.join(&year).join(&month).join(&device_name);

        // Guard: reject any path that escapes dest_root after joining.
        if !dest_dir.starts_with(self.dest_root) {
            log::warn!("Skipping file with unsafe dest path: {:?}", dest_dir);
            self.leave_out(file);
            return None;
        }

        let hash = if self.options.skip_duplicates {
            match hashing::fast_hash(&file.path, file.size) {
                Ok(h) => Some(h),
                // One bad file used to abort the plan, so a single damaged clip
                // kept everything else on the card from being ingested.
                Err(e) => {
                    log::warn!("Could not read {}: {}", file.path, e);
                    self.leave_out(file);
                    return None;
                }
            }
        } else {
            None
        };

        // Where the library already holds these exact bytes, if it does.
        let existing = hash
            .as_ref()
            .and_then(|h| self.seen_hashes.get(h))
            .filter(|known| is_confirmed_duplicate(&file.path, known, self.watch))
            .map(|known| {
                self.planned_here
                    .get(&known.path)
                    .cloned()
                    .unwrap_or_else(|| known.path.clone())
            })
            // The index only knows what Ingst recorded, and may name a copy that
            // has since been removed. The same clip can still be sitting in the
            // folder this one is headed for, and was being copied in beside it.
            .or_else(|| {
                hash.as_ref()?;
                find_identical(&file.path, file.size, &dest_dir, &file.name, self.watch)
                    .map(|p| p.to_string_lossy().to_string())
            });

        let (action, dest_path) = match existing {
            Some(path) => ("skip".to_string(), path),
            None => {
                let dest = resolve_collision(&dest_dir, &file.name, &mut self.claimed)
                    .to_string_lossy()
                    .to_string();
                if let Some(h) = &hash {
                    self.seen_hashes.insert(
                        h.clone(),
                        logging::IndexEntry { path: file.path.clone(), full_hash: None },
                    );
                    self.planned_here.insert(file.path.clone(), dest.clone());
                }
                (self.options.operation.clone(), dest)
            }
        };

        let operation = IngestOperation {
            source_path: file.path.clone(),
            dest_path,
            action,
            size: file.size,
            capture_date,
            device_name,
            hash,
            is_sidecar: false,
        };
        self.operations.push(operation.clone());
        Some(operation)
    }

    /// Plan a companion file into the folder its clip is in.
    fn add_sidecar(&mut self, sidecar: &LeftOutFile, clip_stem: &str, clip: &IngestOperation) {
        let source = Path::new(&sidecar.path);
        let clip_dest = Path::new(&clip.dest_path);
        let dest_dir = clip_dest.parent().unwrap_or(self.dest_root);
        let file_name = source.file_name().unwrap_or_default().to_string_lossy();

        // An NLE pairs the two by name, so a clip that had to be renamed takes
        // its companions with it. Otherwise the on-disk name is kept exactly.
        let dest_stem = clip_dest.file_stem().unwrap_or_default().to_string_lossy();
        let name = match file_name.get(clip_stem.len()..) {
            Some(rest) if !dest_stem.eq_ignore_ascii_case(clip_stem) => {
                format!("{}{}", dest_stem, rest)
            }
            _ => file_name.to_string(),
        };

        let existing = if self.options.skip_duplicates {
            find_identical(&sidecar.path, sidecar.size, dest_dir, &name, self.watch)
        } else {
            None
        };
        let (action, dest_path) = match existing {
            Some(path) => ("skip", path),
            // Always copied, even in a move.
            None => ("copy", resolve_collision(dest_dir, &name, &mut self.claimed)),
        };

        self.operations.push(IngestOperation {
            source_path: sidecar.path.clone(),
            dest_path: dest_path.to_string_lossy().to_string(),
            action: action.to_string(),
            size: sidecar.size,
            capture_date: clip.capture_date.clone(),
            device_name: clip.device_name.clone(),
            hash: None,
            is_sidecar: true,
        });
    }

    fn leave_out(&mut self, file: &ScannedFile) {
        self.unreadable.push(LeftOutFile {
            path: file.path.clone(),
            size: file.size,
            reason: LeftOutReason::Unreadable,
        });
    }
}

/// Whether `candidate` is a companion of the clip called `clip_stem`.
///
/// Usually that means the same name with another extension. Sony is the
/// exception: `C0001.MP4` keeps its metadata in `C0001M01.XML`.
fn is_sidecar_of(candidate: &Path, clip_stem: &str) -> bool {
    let stem = candidate.file_stem().unwrap_or_default().to_string_lossy();
    let rest = match (stem.get(..clip_stem.len()), stem.get(clip_stem.len()..)) {
        (Some(start), Some(rest)) if start.eq_ignore_ascii_case(clip_stem) => rest.as_bytes(),
        _ => return false,
    };
    match rest {
        [] => true,
        [m, a, b] => {
            m.eq_ignore_ascii_case(&b'M')
                && a.is_ascii_digit()
                && b.is_ascii_digit()
                && formats::extension_of(candidate) == "xml"
        }
        _ => false,
    }
}

/// Describe a file the scanner did not recognise well enough to plan it.
fn describe_unrecognised(
    file: &LeftOutFile,
) -> Result<ScannedFile, Box<dyn std::error::Error + Send + Sync>> {
    let path = Path::new(&file.path);
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
    let modified = std::fs::metadata(path)?.modified()?;

    Ok(ScannedFile {
        path: file.path.clone(),
        size: file.size,
        modified: scanner::format_datetime(modified),
        created: None,
        capture_date: crate::ingest::metadata::timestamp_from_filename(&name),
        device_name: None,
        file_type: "other".to_string(),
        hash: None,
        name,
    })
}

/// Find a byte-identical copy of `source` already in `dir`, under `filename` or
/// one of the numbered names `resolve_collision` would have given it.
fn find_identical(
    source: &str,
    size: u64,
    dir: &Path,
    filename: &str,
    watch: &Watch,
) -> Option<PathBuf> {
    let mut wanted: Option<String> = None;

    for counter in 0..=9999 {
        let candidate = dir.join(numbered_name(filename, counter));
        let found = std::fs::metadata(&candidate).ok()?;
        if !found.is_file() || found.len() != size {
            continue;
        }
        if wanted.is_none() {
            wanted = Some(hashing::full_hash_while(source, |n| watch.read_more(n)).ok()?);
        }
        watch.expect_more(size);
        let found = hashing::full_hash_while(&candidate.to_string_lossy(), |n| watch.read_more(n));
        if found.ok() == wanted {
            return Some(candidate);
        }
    }
    None
}

/// Confirm a fingerprint hit by comparing whole files.
///
/// `fast_hash` samples only the head, the tail and the length, so a match is a
/// candidate rather than proof — two files agreeing on all three but differing
/// in between produce the same fingerprint. Skipping on that alone silently
/// drops footage the user believes was imported, so the bytes are compared in
/// full before anything is declared a duplicate.
///
/// Anything that cannot be confirmed is treated as new: copying a redundant
/// file wastes space, failing to copy one loses it.
fn is_confirmed_duplicate(source: &str, known: &logging::IndexEntry, watch: &Watch) -> bool {
    // The index remembers what was copied, not what is still there. A clip
    // deleted from the library since is on this card and nowhere else.
    let still_there = match (std::fs::metadata(&known.path), std::fs::metadata(source)) {
        (Ok(copy), Ok(original)) => copy.is_file() && copy.len() == original.len(),
        _ => false,
    };
    if !still_there {
        return false;
    }

    let source_full = match hashing::full_hash_while(source, |n| watch.read_more(n)) {
        Ok(h) => h,
        Err(e) => {
            log::warn!("Could not hash {} to confirm duplicate: {}", source, e);
            return false;
        }
    };

    // Entries recorded since full hashes were stored need no second read.
    if let Some(recorded) = &known.full_hash {
        return &source_full == recorded;
    }

    // Older entries, and same-volume moves that renamed without reading the
    // bytes, fall back to hashing the file the index points at.
    watch.expect_more(std::fs::metadata(&known.path).map(|m| m.len()).unwrap_or(0));
    match hashing::full_hash_while(&known.path, |n| watch.read_more(n)) {
        Ok(other) => source_full == other,
        Err(_) => false,
    }
}

/// Map each directory to the device name most commonly reported by the files
/// inside it, so files in that directory with no device metadata can adopt it.
///
/// Ties break on name so the result is stable across runs. A directory holding
/// files from two cameras resolves to whichever appears more often, which is
/// the best available guess without per-file grouping.
fn infer_device_by_directory(files: &[(ScannedFile, String)]) -> HashMap<String, String> {
    let mut counts: HashMap<String, HashMap<String, usize>> = HashMap::new();

    for (file, _) in files {
        let device = match file.device_name.as_ref().map(|d| d.trim()) {
            Some(d) if !d.is_empty() => d.to_string(),
            _ => continue,
        };
        let dir = match Path::new(&file.path).parent() {
            Some(p) => p.to_string_lossy().to_string(),
            None => continue,
        };
        *counts.entry(dir).or_default().entry(device).or_insert(0) += 1;
    }

    counts
        .into_iter()
        .filter_map(|(dir, devices)| {
            let mut ranked: Vec<(String, usize)> = devices.into_iter().collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            ranked.into_iter().next().map(|(device, _)| (dir, device))
        })
        .collect()
}

/// Strip characters from a camera/device name that are unsafe in file paths.
/// Keeps alphanumeric, spaces, hyphens, and underscores; collapses runs of
/// spaces; falls back to "UnknownDevice" if nothing remains.
fn sanitize_device_name(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    if sanitized.is_empty() {
        "UnknownDevice".to_string()
    } else {
        sanitized
    }
}

/// Split a timestamp into the year and month folder names it belongs under.
///
/// Capture dates come from ffprobe and EXIF, which promise neither zero padding
/// nor a sane value, so the month is padded and both halves are validated here:
/// callers get either a well-formed pair or nothing, never a half-parsed string
/// they have to slice.
pub fn parse_year_month(date_str: &str) -> Option<(String, String)> {
    let date_part = date_str.split('T').next()?;
    let mut parts = date_part.split('-');
    let year = parts.next()?.trim();
    let month = parts.next()?.trim();

    if year.len() != 4 || !year.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if month.is_empty() || month.len() > 2 || !month.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }

    let month_num: u32 = month.parse().ok()?;
    if !(1..=12).contains(&month_num) {
        return None;
    }

    Some((year.to_string(), format!("{:02}", month_num)))
}

/// The "YYYY/MM" form of [`parse_year_month`], for callers that want one string.
pub fn parse_date_for_path(date_str: &str) -> Option<String> {
    parse_year_month(date_str).map(|(year, month)| format!("{}/{}", year, month))
}

/// `clip.mp4` for 0, then `clip_1.mp4`, `clip_2.mp4` and so on.
fn numbered_name(filename: &str, counter: u128) -> String {
    if counter == 0 {
        return filename.to_string();
    }
    let path = Path::new(filename);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    match path.extension() {
        Some(ext) => format!("{}_{}.{}", stem, counter, ext.to_string_lossy()),
        None => format!("{}_{}", stem, counter),
    }
}

/// Pick a destination path for `filename` inside `dir` that collides with
/// neither an existing file on disk nor a path already claimed earlier in this
/// plan. The chosen path is recorded in `claimed`.
///
/// Keys are lower-cased because the common targets (APFS, exFAT, NTFS) are
/// case-insensitive, so `IMG_1.JPG` and `img_1.jpg` are the same file there.
pub fn resolve_collision(
    dir: &Path,
    filename: &str,
    claimed: &mut HashSet<String>,
) -> std::path::PathBuf {
    let take = |path: std::path::PathBuf, claimed: &mut HashSet<String>| {
        claimed.insert(path.to_string_lossy().to_lowercase());
        path
    };

    let is_free = |path: &Path, claimed: &HashSet<String>| {
        !path.exists() && !claimed.contains(&path.to_string_lossy().to_lowercase())
    };

    let dest_path = dir.join(filename);
    if is_free(&dest_path, claimed) {
        return take(dest_path, claimed);
    }

    for counter in 1..=9999 {
        let new_path = dir.join(numbered_name(filename, counter));
        if is_free(&new_path, claimed) {
            return take(new_path, claimed);
        }
    }

    // Pathological case (10k same-named files in one folder): fall back to a
    // timestamp suffix rather than returning a path that would clobber another.
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(u128::MAX);
    take(dir.join(numbered_name(filename, unique)), claimed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmpdir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_file(dir: &Path, name: &str, contents: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, contents).unwrap();
        p
    }

    /// Pin a file's modified time so date-routing assertions do not depend on
    /// when the test happens to run.
    fn set_mtime(path: &Path, epoch_secs: u64) {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(epoch_secs);
        let f = fs::File::options().write(true).open(path).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(t)).unwrap();
    }

    fn source(path: &Path, label: &str) -> SourcePath {
        SourcePath {
            path: path.to_string_lossy().to_string(),
            label: label.to_string(),
            exclusions: vec![],
        }
    }

    fn options(dest: &Path, skip_duplicates: bool) -> IngestOptions {
        IngestOptions {
            operation: "copy".to_string(),
            skip_duplicates,
            dest_root: dest.to_string_lossy().to_string(),
            force_date: None,
            include_unrecognised: false,
        }
    }

    fn scanned(path: &str, device: Option<&str>) -> (ScannedFile, String) {
        (
            ScannedFile {
                path: path.to_string(),
                name: Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                size: 0,
                modified: "2026-01-01T00:00:00".to_string(),
                created: None,
                capture_date: None,
                device_name: device.map(|d| d.to_string()),
                file_type: "video".to_string(),
                hash: None,
            },
            "CardLabel".to_string(),
        )
    }

    fn rel<'a>(op: &'a IngestOperation, dest: &Path) -> String {
        Path::new(&op.dest_path)
            .strip_prefix(dest)
            .unwrap_or_else(|_| Path::new(&op.dest_path))
            .to_string_lossy()
            .replace('\\', "/")
    }

    // --- date / device routing -------------------------------------------

    /// Footage must land in the folder for the month it was *shot*, under the
    /// name of the card it came from. Getting this wrong scatters one shoot
    /// across several month folders, where the editor never finds it again.
    #[test]
    fn plan_routes_files_by_capture_date_and_device() {
        let root = tmpdir("ingst_plan_routing");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");

        write_file(&src, "VID_20260723_073020_002.mp4", b"video-bytes");
        write_file(&src, "IMG_20241105_101112_001.jpg", b"not-a-real-jpeg");

        let plan = build_plan_sync(
            vec![source(&src, "Sony A7S")],
            &options(&dest, false),
        )
        .unwrap();

        let mut paths: Vec<String> = plan.operations.iter().map(|o| rel(o, &dest)).collect();
        paths.sort();

        assert_eq!(
            paths,
            vec![
                "2024/11/Sony A7S/IMG_20241105_101112_001.jpg".to_string(),
                "2026/07/Sony A7S/VID_20260723_073020_002.mp4".to_string(),
            ],
            "capture date from the filename must drive the YYYY/MM folders"
        );
        assert_eq!(plan.total_files, 2);

        fs::remove_dir_all(&root).ok();
    }

    /// A clip with no metadata and no timestamp in its name must still be
    /// filed by its modification time, not dumped in "UnknownDate" — the
    /// month folder is the only index this app gives the user.
    #[test]
    fn plan_falls_back_to_modified_time_when_no_capture_date() {
        let root = tmpdir("ingst_plan_mtime_fallback");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");

        let f = write_file(&src, "takeone.wav", b"audio");
        set_mtime(&f, 1_551_700_800); // 2019-03-04T12:00:00Z

        let plan = build_plan_sync(vec![source(&src, "Zoom H6")], &options(&dest, false)).unwrap();

        assert_eq!(plan.operations.len(), 1);
        assert_eq!(rel(&plan.operations[0], &dest), "2019/03/Zoom H6/takeone.wav");

        fs::remove_dir_all(&root).ok();
    }

    /// Two cards holding the same camera-generated filename (cameras restart
    /// their counters) must never be assigned the same destination. If they
    /// were, the executor would copy one file over the other and one take
    /// would be gone with no error shown.
    #[test]
    fn plan_never_assigns_two_sources_the_same_destination() {
        let root = tmpdir("ingst_plan_same_name");
        let a = root.join("card_a");
        let b = root.join("card_b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let dest = root.join("library");

        // Same name, same shoot date, same device label — different content.
        write_file(&a, "VID_20260723_073020_002.mp4", b"take one");
        write_file(&b, "VID_20260723_073020_002.mp4", b"take two - different");

        let plan = build_plan_sync(
            vec![source(&a, "RED KOMODO"), source(&b, "RED KOMODO")],
            &options(&dest, false),
        )
        .unwrap();

        assert_eq!(plan.operations.len(), 2);
        let d0 = &plan.operations[0].dest_path;
        let d1 = &plan.operations[1].dest_path;
        assert_ne!(
            d0.to_lowercase(),
            d1.to_lowercase(),
            "identically named files from two cards must not share a destination"
        );
        assert!(
            d1.contains("VID_20260723_073020_002_1.mp4"),
            "second file should be de-duplicated by suffix, got {}",
            d1
        );

        fs::remove_dir_all(&root).ok();
    }

    /// With dedup on, a byte-identical file already recorded in the library
    /// index is skipped — and, just as important, a *different* file is not.
    /// A false positive here silently drops footage that was never imported.
    #[test]
    fn plan_skips_only_true_duplicates() {
        let root = tmpdir("ingst_plan_dedup");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");

        let payload = vec![7u8; 200 * 1024];
        let mut other = payload.clone();
        other[0] ^= 0xFF; // differs in the hashed header

        write_file(&src, "VID_20260723_073020_001.mp4", &payload);
        write_file(&src, "VID_20260723_073020_002.mp4", &payload);
        write_file(&src, "VID_20260723_073020_003.mp4", &other);

        let plan = build_plan_sync(vec![source(&src, "Card")], &options(&dest, true)).unwrap();

        assert_eq!(plan.duplicate_count, 1, "the second identical file is the duplicate");
        assert_eq!(plan.total_files, 2, "both distinct files must still be ingested");
        let skipped: Vec<&IngestOperation> =
            plan.operations.iter().filter(|o| o.action == "skip").collect();
        assert_eq!(skipped.len(), 1);
        assert!(
            plan.operations.iter().all(|o| o.hash.is_some()),
            "dedup mode must record a hash for every operation, for the log index"
        );

        fs::remove_dir_all(&root).ok();
    }

    // --- sanitize_device_name --------------------------------------------

    /// A device name comes from EXIF, i.e. from the file — untrusted input.
    /// Any separator or dot-segment that survives would turn one folder name
    /// into a path and could write outside the chosen library.
    #[test]
    fn sanitize_device_name_cannot_produce_a_path() {
        let hostile = [
            "Canon/EOS:R5",
            "../../etc",
            "..",
            "C:\\Windows\\System32",
            "/absolute/name",
            "name\nwith\tcontrol",
            "*?<>|\"",
        ];

        let root = Path::new("/library");
        for name in hostile {
            let s = sanitize_device_name(name);
            assert!(!s.is_empty(), "{name:?} sanitized to an empty name");
            assert!(
                !s.contains('/') && !s.contains('\\') && !s.contains(':'),
                "{name:?} still contains a path separator: {s:?}"
            );
            assert_ne!(s, "..", "{name:?} sanitized to a parent-directory hop");
            let joined = root.join("2026").join("07").join(&s);
            assert!(
                joined.starts_with(root) && joined.components().count() == 5,
                "{name:?} produced extra path components: {joined:?}"
            );
        }

        assert_eq!(sanitize_device_name("Canon/EOS:R5"), "Canon EOS R5");
        assert_eq!(sanitize_device_name("DJI Mini 4 Pro"), "DJI Mini 4 Pro");
        assert_eq!(sanitize_device_name("Insta360   Luna  Ultra"), "Insta360 Luna Ultra");
    }

    /// A camera that reports a name made only of punctuation must still get a
    /// folder. An empty name would make the destination `YYYY/MM/` itself and
    /// mix every device's files together.
    #[test]
    fn sanitize_device_name_falls_back_when_nothing_survives() {
        for empty in ["", "   ", "///", "..", "!!!", "\u{0}"] {
            assert_eq!(
                sanitize_device_name(empty),
                "UnknownDevice",
                "{empty:?} should fall back to UnknownDevice"
            );
        }
    }

    // --- parse_date_for_path ---------------------------------------------

    /// The date-only form (no `T`) has to work too: `capture_date` can arrive
    /// from EXIF or ffprobe without a time component, and returning None there
    /// would file a dated file under the wrong month via the mtime fallback.
    #[test]
    fn parse_date_for_path_handles_date_only_and_rejects_garbage() {
        assert_eq!(parse_date_for_path("2026-07-23"), Some("2026/07".to_string()));
        assert_eq!(parse_date_for_path("2026-07-23T07:30:20"), Some("2026/07".to_string()));
        assert_eq!(parse_date_for_path("2026-07-23T07:30:20+02:00"), Some("2026/07".to_string()));
        assert_eq!(parse_date_for_path("20260723"), None);
        assert_eq!(parse_date_for_path(""), None);
        assert_eq!(parse_date_for_path("T07:30:20"), None);
    }

    /// KNOWN BUG — currently fails, hence #[ignore]; run with
    /// `cargo test -- --ignored` to see it.
    ///
    /// `build_plan_sync` slices this function's output with `[0..4]` and
    /// `[5..7]`. A camera that writes an unpadded EXIF date ("2024:1:5
    /// 10:00:00") reaches here as "2024-1-5T10:00:00" and yields "2024/1" —
    /// six bytes, so `[5..7]` panics and the *entire* ingest aborts before a
    /// single file is copied. Every accepted input must be safe to slice that
    /// way, i.e. exactly `YYYY/MM`.
    #[test]
    fn parse_date_for_path_output_is_always_well_formed() {
        let inputs = [
            "2024-1-5T10:00:00",  // unpadded EXIF date, via parse_exif_datetime
            "2024-1",             // unpadded, no day
            "99-1T00:00:00",      // two-digit year from a mis-set camera clock
            "2026-07-23T07:30:20",
            "UnknownDate",
            "2024-13-01",         // month out of range
            "",
        ];

        for input in inputs {
            if let Some(date_path) = parse_date_for_path(input) {
                assert_eq!(
                    date_path.len(),
                    7,
                    "{input:?} -> {date_path:?} must be exactly YYYY/MM"
                );
                let (year, month) = date_path.split_once('/').expect("must contain one slash");
                assert!(year.chars().all(|c| c.is_ascii_digit()), "{input:?} -> year {year:?}");
                assert!(month.chars().all(|c| c.is_ascii_digit()), "{input:?} -> month {month:?}");
                assert_eq!(month.len(), 2, "{input:?} -> month {month:?} must be padded");
            }
        }
    }

    /// The two halves are joined as folder names directly, so an unreadable
    /// date must produce something a person can find rather than a fragment of
    /// the failed input. Before, "UnknownDate" was sliced into "Unkn" and "wn".
    /// A camera whose clock is wrong scatters one shoot across folders named
    /// for whatever year it thinks it is. Forcing a date must collapse all of
    /// them into that one date's folder, whatever the files claim.
    #[test]
    fn forced_date_overrides_what_the_files_claim() {
        let src = std::env::temp_dir().join("ingst_force_src");
        let dest = std::env::temp_dir().join("ingst_force_dest");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::create_dir_all(&src).unwrap();

        // Names carrying wildly different dates, which the filename parser reads.
        std::fs::write(src.join("VID_20160101_120000_001.mp4"), vec![1u8; 64]).unwrap();
        std::fs::write(src.join("VID_20240715_090000_002.mp4"), vec![2u8; 64]).unwrap();

        let plan = build_plan_sync(
            vec![crate::SourcePath {
                path: src.to_string_lossy().to_string(),
                label: "CARD".into(),
                exclusions: vec![],
            }],
            &crate::IngestOptions {
                operation: "copy".into(),
                skip_duplicates: false,
                dest_root: dest.to_string_lossy().to_string(),
                force_date: Some("2026-08-04".into()),
                include_unrecognised: false,
            },
        )
        .unwrap();

        assert_eq!(plan.operations.len(), 2);
        for op in &plan.operations {
            assert!(
                rel(op, &dest).starts_with("2026/08/"),
                "every file must land under the forced date, got {}",
                op.dest_path
            );
            assert!(!rel(op, &dest).contains("2016/"), "stale date leaked: {}", op.dest_path);
            assert!(!rel(op, &dest).contains("2024/"), "stale date leaked: {}", op.dest_path);
        }

        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dest).ok();
    }

    /// A forced date must never rename anything. It moves which folder a file
    /// lands in; the filename is what an NLE and the user recognise.
    #[test]
    fn forced_date_leaves_filenames_untouched() {
        let src = std::env::temp_dir().join("ingst_force_names_src");
        let dest = std::env::temp_dir().join("ingst_force_names_dest");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("A001_C002.MP4"), vec![3u8; 64]).unwrap();

        let plan = build_plan_sync(
            vec![crate::SourcePath {
                path: src.to_string_lossy().to_string(),
                label: "CARD".into(),
                exclusions: vec![],
            }],
            &crate::IngestOptions {
                operation: "copy".into(),
                skip_duplicates: false,
                dest_root: dest.to_string_lossy().to_string(),
                force_date: Some("2026-08-04".into()),
                include_unrecognised: false,
            },
        )
        .unwrap();

        assert!(plan.operations[0].dest_path.ends_with("A001_C002.MP4"));

        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dest).ok();
    }

    /// A malformed override must be ignored rather than producing a folder
    /// named out of the broken value — the same hazard the date-slicing panic
    /// came from.
    #[test]
    fn unusable_forced_date_falls_back_to_the_files() {
        let src = std::env::temp_dir().join("ingst_force_bad_src");
        let dest = std::env::temp_dir().join("ingst_force_bad_dest");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("VID_20240715_090000_002.mp4"), vec![4u8; 64]).unwrap();

        for bad in ["not-a-date", "2026-13-01", "", "2026"] {
            let plan = build_plan_sync(
                vec![crate::SourcePath {
                    path: src.to_string_lossy().to_string(),
                    label: "CARD".into(),
                    exclusions: vec![],
                }],
                &crate::IngestOptions {
                    operation: "copy".into(),
                    skip_duplicates: false,
                    dest_root: dest.to_string_lossy().to_string(),
                    force_date: Some(bad.into()),
                    include_unrecognised: false,
                },
            )
            .unwrap();

            let p = rel(&plan.operations[0], &dest);
            assert!(
                p.starts_with("2024/07/"),
                "override {bad:?} should have been ignored, got {p}"
            );
            assert!(!p.contains(bad) || bad.is_empty(), "override {bad:?} leaked into {p}");
        }

        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dest).ok();
    }

    #[test]
    fn unreadable_dates_file_under_a_nameable_folder() {
        let src = std::env::temp_dir().join("ingst_unknown_date_src");
        let dest = std::env::temp_dir().join("ingst_unknown_date_dest");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::create_dir_all(&src).unwrap();

        // No metadata, and a name carrying no parseable stamp, so both the
        // capture date and the filename fallback come up empty.
        std::fs::write(src.join("CLIP.mp4"), vec![0u8; 32]).unwrap();

        let plan = build_plan_sync(
            vec![crate::SourcePath {
                path: src.to_string_lossy().to_string(),
                label: "CARD".into(),
                exclusions: vec![],
            }],
            &crate::IngestOptions {
                operation: "copy".into(),
                skip_duplicates: false,
                dest_root: dest.to_string_lossy().to_string(),
            force_date: None,
            include_unrecognised: false,
        },
        )
        .unwrap();

        for op in &plan.operations {
            assert!(
                !op.dest_path.contains("/Unkn/") && !op.dest_path.contains("/wn/"),
                "a failed parse must not be sliced into folder names: {}",
                op.dest_path
            );
        }

        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dest).ok();
    }

    // --- infer_device_by_directory ---------------------------------------

    /// Cameras that tag stills but not video (Insta360 writes EXIF to .dng and
    /// nothing to .mp4) would otherwise split one shoot between the camera name
    /// and the card name. The directory adopts the name most files report.
    #[test]
    fn infer_device_by_directory_uses_the_majority_name() {
        let files = vec![
            scanned("/cards/A/one.dng", Some("Canon EOS R5")),
            scanned("/cards/A/two.dng", Some("Canon EOS R5")),
            scanned("/cards/A/three.mp4", Some("DJI Mini 4 Pro")),
            scanned("/cards/A/four.mp4", None),
        ];

        let map = infer_device_by_directory(&files);
        assert_eq!(map.get("/cards/A").map(String::as_str), Some("Canon EOS R5"));
    }

    /// A tie must resolve the same way on every run. An unstable tie-break
    /// files the same card under a different device folder each time it is
    /// re-ingested, which quietly duplicates a whole shoot.
    #[test]
    fn infer_device_by_directory_breaks_ties_stably() {
        let forward = vec![
            scanned("/cards/B/one.mp4", Some("Beta Cam")),
            scanned("/cards/B/two.mp4", Some("Alpha Cam")),
        ];
        let reverse: Vec<_> = forward.iter().cloned().rev().collect();

        // Repeated because HashMap iteration order varies per process/run.
        for _ in 0..20 {
            assert_eq!(
                infer_device_by_directory(&forward).get("/cards/B").map(String::as_str),
                Some("Alpha Cam")
            );
            assert_eq!(
                infer_device_by_directory(&reverse).get("/cards/B").map(String::as_str),
                Some("Alpha Cam"),
                "tie-break must not depend on the order files were scanned"
            );
        }
    }

    /// Blank device names are what a camera writes when the field exists but is
    /// unset. Treating "" as a real vote would name the folder after nothing
    /// and hide the card-label fallback.
    #[test]
    fn infer_device_by_directory_ignores_blank_names() {
        let files = vec![
            scanned("/cards/C/one.mp4", Some("")),
            scanned("/cards/C/two.mp4", Some("   ")),
            scanned("/cards/C/three.mp4", None),
        ];

        assert!(
            infer_device_by_directory(&files).get("/cards/C").is_none(),
            "a directory with no real device names must not be assigned one"
        );
    }

    /// End-to-end: a file with no device metadata inherits the name its
    /// neighbours reported, instead of falling back to the card label and
    /// landing in a second folder for the same shoot.
    #[test]
    fn plan_lends_a_directorys_device_name_to_files_without_one() {
        let root = tmpdir("ingst_plan_dir_device");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");
        write_file(&src, "VID_20260723_073020_002.mp4", b"clip");

        // The clip has no device of its own; the still beside it carried EXIF.
        let files = vec![
            scanned(
                &src.join("VID_20260723_073020_002.mp4").to_string_lossy(),
                None,
            ),
            scanned(&src.join("IMG_0001.dng").to_string_lossy(), Some("Insta360 Luna Ultra")),
        ];

        let dir_device = infer_device_by_directory(&files);
        assert_eq!(
            dir_device.get(src.to_string_lossy().as_ref()).map(String::as_str),
            Some("Insta360 Luna Ultra")
        );

        // And the real planner reaches the card-label fallback when nothing in
        // the directory reported a device at all.
        let plan = build_plan_sync(vec![source(&src, "SDXC 128")], &options(&dest, false)).unwrap();
        assert_eq!(plan.operations[0].device_name, "SDXC 128");

        fs::remove_dir_all(&root).ok();
    }

    // --- sidecars ---------------------------------------------------------

    /// Sidecars carry the grade and the subtitles; leaving them on the card
    /// loses work that cannot be recovered from the footage. They must follow
    /// their clip into the same folder, and nothing else may be swept up.
    #[test]
    fn plan_pairs_every_sidecar_extension_with_its_clip() {
        let root = tmpdir("ingst_plan_sidecars");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");

        write_file(&src, "a001.mp4", b"clip-bytes");
        for ext in ["xmp", "srt", "lut", "xml", "edl"] {
            write_file(&src, &format!("a001.{}", ext), b"sidecar");
        }
        write_file(&src, "a001.txt", b"notes - not a sidecar");
        write_file(&src, "b002.xmp", b"orphan - no clip of its own");

        let plan = build_plan_sync(vec![source(&src, "Card")], &options(&dest, false)).unwrap();

        let names: std::collections::HashSet<String> = plan
            .operations
            .iter()
            .map(|o| {
                Path::new(&o.dest_path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_lowercase()
            })
            .collect();

        for ext in ["xmp", "srt", "lut", "xml", "edl"] {
            assert!(
                names.contains(&format!("a001.{}", ext)),
                ".{} sidecar was not paired with its clip; plan was {:?}",
                ext,
                names
            );
        }
        assert!(!names.contains("a001.txt"), "arbitrary files must not be treated as sidecars");
        assert!(!names.contains("b002.xmp"), "a sidecar with no clip must not be ingested");

        let clip_dir = plan
            .operations
            .iter()
            .find(|o| o.dest_path.ends_with("a001.mp4"))
            .map(|o| Path::new(&o.dest_path).parent().unwrap().to_path_buf())
            .expect("clip must be in the plan");
        for op in plan.operations.iter().filter(|o| !o.dest_path.ends_with("a001.mp4")) {
            assert_eq!(
                Path::new(&op.dest_path).parent().unwrap(),
                clip_dir,
                "sidecar must land beside its clip, not in its own folder"
            );
            assert_eq!(op.action, "copy", "sidecars are always copied, never moved");
        }

        assert!(
            plan.operations.iter().all(|o| Path::new(&o.source_path).exists()),
            "every planned source path must be a file the executor can actually open"
        );
        assert_eq!(
            plan.total_size,
            plan.operations.iter().map(|o| o.size).sum::<u64>(),
            "sidecar bytes must be counted, or the free-space check under-reads"
        );

        fs::remove_dir_all(&root).ok();
    }

    /// KNOWN BUG — currently fails, hence #[ignore]; run with
    /// `cargo test -- --ignored` to see it.
    ///
    /// The sidecar pass probes both `a001.xmp` and `a001.XMP`. On the case-
    /// insensitive filesystems this app actually runs on (APFS, NTFS, exFAT)
    /// *both* `exists()`, so every sidecar is planned twice and the library
    /// gains a bogus `a001_1.XMP` next to every real sidecar on every ingest.
    /// It also inflates `total_files`/`total_size`, so the progress bar and the
    /// free-space check are both wrong.
    #[test]
    fn each_sidecar_is_planned_exactly_once() {
        let root = tmpdir("ingst_plan_sidecar_once");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");

        write_file(&src, "a001.mp4", b"clip-bytes");
        for ext in ["xmp", "srt", "lut", "xml", "edl"] {
            write_file(&src, &format!("a001.{}", ext), b"sidecar");
        }

        let plan = build_plan_sync(vec![source(&src, "Card")], &options(&dest, false)).unwrap();

        assert_eq!(
            plan.operations.len(),
            6,
            "expected clip + 5 sidecars, got: {:?}",
            plan.operations.iter().map(|o| o.dest_path.clone()).collect::<Vec<_>>()
        );
        assert_eq!(plan.total_files, 6);

        fs::remove_dir_all(&root).ok();
    }

    /// Cameras write upper-case names (A001.MP4 / A001.XMP). The sidecar has to
    /// be discovered at all — this part holds today on a case-insensitive
    /// filesystem, and is the reason the bug below stays hidden in testing.
    #[test]
    fn plan_discovers_uppercase_sidecars() {
        let root = tmpdir("ingst_plan_sidecar_case");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");

        write_file(&src, "A001.MP4", b"clip-bytes");
        write_file(&src, "A001.XMP", b"sidecar");

        let plan = build_plan_sync(vec![source(&src, "Card")], &options(&dest, false)).unwrap();

        assert!(
            plan.operations.iter().any(|o| o.dest_path.to_lowercase().ends_with(".xmp")),
            "an upper-case sidecar next to an upper-case clip must be ingested"
        );

        fs::remove_dir_all(&root).ok();
    }

    /// KNOWN BUG — currently fails, hence #[ignore]; run with
    /// `cargo test -- --ignored` to see it.
    ///
    /// The sidecar search lower-cases the clip's stem, so `A001.MP4` is filed
    /// as `A001.MP4` while its `A001.XMP` is filed as `a001.xmp`. An NLE pairs
    /// a sidecar to its clip by name, and on a case-sensitive destination
    /// (Linux, a NAS share, case-sensitive APFS) the grade/subtitles silently
    /// stop being linked. The same lower-casing means that on a case-sensitive
    /// *source* the sidecar is never found at all.
    #[test]
    fn sidecar_destination_keeps_the_clips_name_case() {
        let root = tmpdir("ingst_plan_sidecar_case_kept");
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let dest = root.join("library");

        write_file(&src, "A001.MP4", b"clip-bytes");
        write_file(&src, "A001.XMP", b"sidecar");

        let plan = build_plan_sync(vec![source(&src, "Card")], &options(&dest, false)).unwrap();

        let sidecar = plan
            .operations
            .iter()
            .find(|o| o.dest_path.to_lowercase().ends_with(".xmp"))
            .expect("sidecar must be in the plan");

        let name = Path::new(&sidecar.dest_path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert_eq!(
            name, "A001.XMP",
            "sidecar must keep the on-disk name it had beside the clip"
        );

        fs::remove_dir_all(&root).ok();
    }

    // --- what must never be reported as safely ingested ------------------

    /// Run a plan the way the executor does and record it, without a window.
    fn ingest(plan: &IngestPlan, options: &IngestOptions, stop_after: usize) {
        let mut entries = Vec::new();
        for op in plan.operations.iter().take(stop_after) {
            let status = if op.action == "skip" {
                "skipped"
            } else {
                let dest = Path::new(&op.dest_path);
                fs::create_dir_all(dest.parent().unwrap()).unwrap();
                fs::copy(&op.source_path, dest).unwrap();
                "success"
            };
            let mut entry = logging::create_log_entry(
                &op.source_path,
                &op.dest_path,
                op.size,
                op.hash.clone(),
                op.capture_date.clone(),
                op.device_name.clone(),
                status,
                None,
            );
            if status == "success" {
                entry.full_hash = hashing::full_hash(&op.source_path).ok();
            }
            entries.push(entry);
        }
        logging::save_log(&options.dest_root, &[], options, &entries).unwrap();
    }

    fn setup(name: &str) -> (PathBuf, PathBuf, IngestOptions) {
        let root = tmpdir(name);
        let src = root.join("card");
        fs::create_dir_all(&src).unwrap();
        let options = options(&root.join("library"), true);
        (root, src, options)
    }

    /// The index remembers a clip that has since been deleted from the library.
    /// Skipping it would leave the card holding the only copy.
    #[test]
    fn a_clip_deleted_from_the_library_is_copied_again() {
        let (root, src, options) = setup("ingst_plan_deleted");
        write_file(&src, "A001.mp4", b"footage");

        let first = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        ingest(&first, &options, usize::MAX);
        let again = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        assert_eq!(again.operations[0].action, "skip", "still there, so a duplicate");
        assert_eq!(again.operations[0].dest_path, first.operations[0].dest_path);

        fs::remove_file(&first.operations[0].dest_path).unwrap();
        let after = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        assert_eq!(after.operations[0].action, "copy");

        fs::remove_dir_all(&root).ok();
    }

    /// Re-reading a card repeatedly must keep recognising it. A skip used to
    /// repoint the index at a file that was never written.
    #[test]
    fn repeated_ingests_keep_recognising_the_same_clip() {
        let (root, src, options) = setup("ingst_plan_repeat");
        write_file(&src, "A001.mp4", b"footage");
        write_file(&src, "A001.srt", b"captions");

        for run in 0..4 {
            let plan = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
            let expected = if run == 0 { 2 } else { 0 };
            assert_eq!(plan.total_files, expected, "run {run}: {:?}", plan.operations);
            ingest(&plan, &options, usize::MAX);
        }

        fs::remove_dir_all(&root).ok();
    }

    /// Stopping after the clip must not strand its captions: the next run has
    /// to notice they never arrived, even though the clip did.
    #[test]
    fn a_sidecar_missed_by_a_cancelled_run_is_picked_up() {
        let (root, src, options) = setup("ingst_plan_cancelled_sidecar");
        write_file(&src, "A001.mp4", b"footage");
        write_file(&src, "A001.srt", b"captions");
        write_file(&src, "B001.mp4", b"other footage");

        let first = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        let clip = first.operations.iter().position(|o| o.source_path.ends_with("A001.mp4")).unwrap();
        assert!(
            first.operations[clip + 1].source_path.ends_with("A001.srt"),
            "a companion must be copied straight after its clip"
        );
        ingest(&first, &options, clip + 1);

        let second = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        let srt = second.operations.iter().find(|o| o.source_path.ends_with("A001.srt")).unwrap();
        assert_eq!(srt.action, "copy");
        assert_eq!(srt.dest_path, first.operations[clip + 1].dest_path);

        fs::remove_dir_all(&root).ok();
    }

    /// Two cards both holding A001 give the second clip a new name, and its
    /// captions have to follow or an editor attaches them to the wrong take.
    #[test]
    fn a_renamed_clip_renames_its_sidecars() {
        let (root, src, options) = setup("ingst_plan_renamed_sidecar");
        let other = root.join("card_b");
        fs::create_dir_all(&other).unwrap();
        for (dir, clip) in [(&src, &b"take one"[..]), (&other, &b"take two"[..])] {
            set_mtime(&write_file(dir, "C0001.MP4", clip), 1_551_700_800);
            write_file(dir, "C0001M01.XML", clip);
        }

        let plan =
            build_plan_sync(vec![source(&src, "Cam"), source(&other, "Cam")], &options).unwrap();
        let names: Vec<String> = plan
            .operations
            .iter()
            .map(|o| Path::new(&o.dest_path).file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, ["C0001.MP4", "C0001M01.XML", "C0001_1.MP4", "C0001_1M01.XML"]);

        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sony_metadata_pairs_only_with_its_own_clip() {
        assert!(is_sidecar_of(Path::new("C0001M01.XML"), "C0001"));
        assert!(is_sidecar_of(Path::new("c0001.xmp"), "C0001"));
        assert!(!is_sidecar_of(Path::new("C0001M01.XML"), "C000"));
        assert!(!is_sidecar_of(Path::new("C0001M01.SRT"), "C0001"));
        assert!(!is_sidecar_of(Path::new("C00012.XML"), "C0001"));
        assert!(!is_sidecar_of(Path::new("é.xml"), "C"));
    }

    /// Whatever is not going to be copied has to be named, and copied on request.
    #[test]
    fn files_left_on_the_card_are_reported_and_can_be_included() {
        let (root, src, mut options) = setup("ingst_plan_left_out");
        write_file(&src, "A001.mp4", b"footage");
        write_file(&src, "A001.LRV", b"preview");
        write_file(&src, "SHOTLIST.TXT", b"notes");

        let plan = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        assert_eq!(plan.operations.len(), 1);
        let mut left: Vec<_> = plan.left_out.iter().map(|f| (f.size, f.reason)).collect();
        left.sort_by_key(|f| f.0);
        assert_eq!(left, [(5, LeftOutReason::Unrecognised), (7, LeftOutReason::Preview)]);

        options.include_unrecognised = true;
        let plan = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        assert_eq!(plan.operations.len(), 3);
        assert!(plan.left_out.is_empty());

        fs::remove_dir_all(&root).ok();
    }

    /// Choosing a library inside the source must not ingest the library.
    #[test]
    fn a_library_inside_the_source_is_not_scanned() {
        let (root, src, mut options) = setup("ingst_plan_nested_library");
        write_file(&src, "A001.mp4", b"footage");
        let library = src.join("library");
        fs::create_dir_all(library.join("2026")).unwrap();
        write_file(&library.join("2026"), "old.mp4", b"already ingested");
        options.dest_root = library.to_string_lossy().to_string();

        let plan = build_plan_sync(vec![source(&src, "Cam")], &options).unwrap();
        assert_eq!(plan.operations.len(), 1, "{:?}", plan.operations);

        fs::remove_dir_all(&root).ok();
    }

    /// A card pulled out mid-way must be an error, not an empty card.
    #[test]
    fn a_missing_source_is_an_error() {
        let (root, src, options) = setup("ingst_plan_missing_source");
        assert!(build_plan_sync(vec![source(&src.join("gone"), "Cam")], &options).is_err());
        fs::remove_dir_all(&root).ok();
    }

    /// A card that was ingested before is read in full, so the check has to show
    /// it is moving within a clip and stop inside one.
    #[test]
    fn a_long_check_reports_progress_and_can_be_stopped() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        let dir = tmpdir("ingst_long_check");
        let (src, lib) = (dir.join("card"), dir.join("lib"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(lib.join(".ingst")).unwrap();
        let bytes = vec![7u8; 5 * 1024 * 1024];
        std::fs::write(src.join("A001.MP4"), &bytes).unwrap();
        let copy = lib.join("A001.MP4");
        std::fs::write(&copy, &bytes).unwrap();

        let clip = src.join("A001.MP4").to_string_lossy().to_string();
        let known = logging::IndexEntry {
            path: copy.to_string_lossy().to_string(),
            full_hash: hashing::full_hash(&clip).ok(),
        };

        let seen = Mutex::new(Vec::new());
        let watch = Watch::new(|p| seen.lock().unwrap().push(p.clone()), || false);
        watch.comparing(0, 1, "A001.MP4", 0, bytes.len() as u64);
        assert!(is_confirmed_duplicate(&clip, &known, &watch));
        let seen = seen.lock().unwrap();
        assert!(seen.len() > 3, "a big clip must report along the way");
        assert_eq!(seen.last().unwrap().bytes_read, bytes.len() as u64);

        let chunks = AtomicUsize::new(0);
        let stopping = Watch::new(
            |_| { chunks.fetch_add(1, Ordering::SeqCst); },
            || chunks.load(Ordering::SeqCst) >= 2,
        );
        assert!(!is_confirmed_duplicate(&clip, &known, &stopping));
        assert_eq!(chunks.load(Ordering::SeqCst), 2, "must stop inside the clip, not after it");
    }

    #[test]
    fn a_stopped_check_never_passes_for_a_plan() {
        let dir = tmpdir("ingst_stopped_check");
        let src = dir.join("card");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("A001.MP4"), b"clip").unwrap();
        let options = options(&dir.join("lib"), true);
        let sources = || vec![source(&src, "Cam")];

        assert!(build_plan_watched(sources(), &options, &Watch::none()).is_ok());
        assert!(build_plan_watched(sources(), &options, &Watch::new(|_| {}, || true)).is_err());
    }

    /// The index named a numbered copy that had been removed, so clips were
    /// copied in again beside the identical original in the same folder.
    #[test]
    fn an_identical_clip_in_the_destination_folder_is_not_copied_again() {
        let dir = tmpdir("ingst_unindexed_copy");
        let (src, dest) = (dir.join("card"), dir.join("lib"));
        fs::create_dir_all(&src).unwrap();
        let clip = write_file(&src, "A001.MP4", b"same bytes");
        set_mtime(&clip, 1_750_000_000);
        let opts = options(&dest, true);
        let build = || build_plan_sync(vec![source(&src, "Cam")], &opts).unwrap();

        let original = PathBuf::from(&build().operations[0].dest_path);
        fs::create_dir_all(original.parent().unwrap()).unwrap();
        fs::write(&original, b"same bytes").unwrap();
        let plan = build();
        assert_eq!(plan.operations[0].action, "skip");
        assert_eq!(Path::new(&plan.operations[0].dest_path), original);

        // Same name and size is not enough: different footage is still copied.
        fs::write(&original, b"other byte").unwrap();
        let plan = build();
        assert_eq!(plan.operations[0].action, "copy");
        assert!(plan.operations[0].dest_path.ends_with("A001_1.MP4"));
    }
}
