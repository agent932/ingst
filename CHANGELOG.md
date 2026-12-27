# Changelog

## v0.2.0 (unreleased)

A correctness release. Every fix below was verified against real camera media,
mostly an Insta360 Luna Ultra card.

### New — one screen

- **The six-step wizard is now a single console.** The card, the library, the
  options and the plan are visible together, and one button starts the ingest.
- **Every file on the card is shown**, and the screen says whether the card is
  safe to format. Unrecognised and unreadable files are listed rather than
  silently passed over, and unrecognised ones can be included.
- **An ingest that will not fit is stopped before it starts.**
- **Checking a card shows its progress**, file by file and inside large clips.
  A card that was ingested before is read in full, which looked like a freeze.
- **Changing an option stops the check it replaces**, and switching between Copy
  and Move no longer repeats the check at all.

### Fixed — data loss

- **A clip deleted from the library is copied again.** The duplicate check
  trusted its history without looking for the file, so the card could be left
  holding the only copy.
- **A clip already in the destination folder is not copied in beside itself**
  when Ingst's own record of it is missing or out of date.
- **Companion files survive a cancelled ingest.** They were copied last, and the
  next run skipped them along with their already-copied clip. They now follow
  their clip directly, and are checked on their own.
- **Copies are forced to disk before a move deletes the original.**
- **Original modified dates are kept.** For audio and camera raw video this is
  the only record of when they were recorded.
- **A file that appears at a destination after planning is not overwritten.**
- **A log that cannot be saved no longer reports the ingest as failed**, or
  claims that nothing was moved.
- **One unreadable file no longer stops the whole card from being planned.**
- **Same-named files no longer overwrite each other.** Destination names were
  checked against the disk, but at plan time nothing has been written yet, so
  two files with the same name bound for the same folder were given the same
  destination and the second replaced the first. Camera folder rollover
  (`100CANON/IMG_0001.JPG` and `101CANON/IMG_0001.JPG`) hit this every time.
  Destinations are now reserved as the plan is built.
- **Duplicates are confirmed before being skipped.** The duplicate check
  sampled a file's head, tail and length; two files agreeing on those but
  differing in between were treated as identical and the second was never
  copied. A match is now confirmed against a whole-file hash.
- **Files of 64–128 KiB were fingerprinted from their first 64 KiB alone**,
  making the rest of the file — including its last byte — invisible to the
  duplicate check.
- **A malformed date no longer aborts the entire ingest.** The year and month
  were carved out of a parsed string by byte offset, which panicked on an
  unpadded month such as `2024-1-15` — reachable from ordinary EXIF. Because
  planning runs on a worker thread, one bad file failed the whole run with no
  explanation and nothing copied. Dates that cannot be read now file under
  `UnknownDate/UnknownMonth` instead of folders named from fragments of the
  failed value.
- **Interrupted copies no longer leave corrupt files.** Copies were written
  straight to their final path, so a crash or an unplugged drive left a
  truncated file under a real media name that nothing marked as bad, and that
  the next ingest duplicated rather than repaired. Copies now go to a `.part`
  sidecar and are renamed into place only after verifying.

### Fixed — organisation

- **Sony's `C0001M01.XML` metadata travels with its clip.**
- **Companions are renamed with their clip** when its name was already taken.
- **Files dated only by modified time use local time**, not UTC, which put late
  evening recordings in the wrong month.
- **Video no longer lands in a folder named after the file.** The QuickTime
  metadata key was misspelled, so no video ever resolved a device name, and the
  fallback used the file's own path — every clip got its own folder. Files now
  inherit a device name from others in the same directory, which is how a
  camera that tags stills but not video (like the Luna Ultra) keeps one shoot
  in one folder.
- **Stills and clips from the same moment file together.** Container
  timestamps are UTC while EXIF is local, so an evening shoot near a month
  boundary put video in the following month. Container timestamps are now
  converted to local time, and camera filename stamps are read as a fallback.
- **EXIF make and model are combined**, so an ambiguous "Luna Ultra" becomes
  "Insta360 Luna Ultra" without turning "Canon EOS R5" into "Canon Canon
  EOS R5".
- **Sidecars are planned once, keeping their clip's filename case.** On
  case-insensitive filesystems every companion file was planned twice, the
  second landing as `a001_1.xmp`, and names were lower-cased so an NLE could no
  longer pair `A001.MP4` with `a001.xmp`. On a case-sensitive source they were
  missed entirely and left on the card.
- **macOS AppleDouble stubs are no longer ingested as media.** `._IMG_0001.DNG`
  carries a real extension and was being copied in as a 4 KB photo.

### Fixed — counts, progress and state

- **Skipped files are no longer counted as successes**, which had inflated the
  ingested total, pushed the byte progress past 100%, and written two log
  entries per skip.
- **Progress updates during a transfer.** Events were funnelled through a
  blocking channel read inside an async task, which parked a worker; the
  interface sat on "Starting…" for an entire ingest while files copied
  normally underneath.
- **Checksum verification is visible**, with live hashing progress, so a large
  file no longer looks stalled while it is being verified.
- **Cancelling reports that it cancelled**, along with how many files were
  never started, instead of claiming the ingest completed.
- **The ingest no longer re-runs** when returning to that step.
- **Settings are loaded at startup.** They were saved after every ingest and
  never read back, so theme, default operation and last destination were
  discarded on every launch.

### Fixed — devices and packaging

- **Card detection works on current Windows 11**, where the tool it relied on
  has been removed, and handles drive names with spaces.
- **Opening the library and log folders works.**
- **Settings are saved when changed**, not only after an ingest.
- **Tests run on macOS and Windows for every pull request.**
- **Volumes whose name contains a space are detected.** `/Volumes/SD Card` was
  truncated to `/Volumes/SD` and scanned as empty.
- **Released macOS builds ship a working ffmpeg.** The bundled binaries were
  copied from Homebrew and dynamically linked against paths that do not exist
  on a user's machine, so every release silently lost video thumbnails and
  metadata. Builds now fetch statically linked binaries pinned by tag and
  checksum, and CI fails if a sidecar is not self-contained.
- **The duplicate index survives log rotation.** It was rebuilt from the last
  50 logs, so on the 51st ingest the oldest files were re-imported as new.

### Changed

- Verification hashes the source while copying rather than re-reading it,
  cutting roughly a third of the I/O per file.
- Media formats are defined in one registry instead of four hardcoded lists.
- Source scanning skips hidden and system directories, and per-source
  exclusions now work.

## v0.1.0 (2026-02-24)
- Initial release
- Multi-source ingestion (folders, SD cards, drives)
- Smart organization by date (YYYY/MM) and device
- Copy or Move operations
- Duplicate detection with fast hashing
- Metadata extraction (EXIF for photos)
- Real-time progress tracking
- Light/Dark/System theme support
- SD card auto-detection
- JSON logging to .ingst/logs/
