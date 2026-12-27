# Ingst - Media Ingestion Desktop Application

A polished desktop app that helps creators ingest footage from cameras, SD cards, drones, phones, and folders into a clean library structure. Built with Tauri v2 + React + TypeScript.

## Features

- **One screen**: Pick a card, check where everything is going, press Copy. Your
  library is remembered, and cards appear as soon as they are plugged in
- **A straight answer about the card**: Every file found is drawn as a square
  that fills in once verified. The screen says "Safe to format" only when all of
  them are in your library
- **Nothing left behind silently**: Files Ingst does not recognise, or could not
  read, are listed, and unrecognised ones can be included with one click
- **Smart organization**: Files are sorted by date (YYYY/MM) and device name, or
  under today's date when a camera's clock was wrong
- **Copy or Move**: Keep the originals, or remove each one after its copy is
  verified and written to disk
- **Verified transfers**: Every copy is checksummed against its source and only
  moved into place once it matches, so a file in your library is never a partial
  or corrupt one. Original modified dates are kept
- **Duplicate detection**: Files already ingested are skipped, confirmed by
  whole-file hash, and only while the library copy still exists
- **Metadata extraction**: Reads EXIF for photos and container metadata for
  video, falling back to camera filename conventions and to the device that
  tagged neighbouring files
- **Sidecar handling**: `.xmp`, `.srt`, `.lut`, `.xml` and `.edl` companions
  travel with their clip, including Sony's `C0001M01.XML`
- **Detailed logging**: JSON logs saved to your library for auditing

## Installation

### macOS

**Option 1: DMG Installer**
1. Download the `.dmg` or `.app.tar.gz` for your Mac from the latest release
2. If using DMG: Open and drag `Ingst.app` to Applications
3. If using .tar.gz: Extract and move `Ingst.app` to Applications
4. **If you see "damaged" error**: 
   - Right-click the app → "Open" → Click "Open" in the dialog
   - Or run: `xattr -cr /Applications/Ingst.app`

**Option 2: Build from Source**
```bash
# Install Rust if not already installed
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# Clone and build
cd ingst
npm install
npm run tauri build
```

The built app will be at: `src-tauri/target/release/bundle/macos/Ingst.app`

### Windows

**Option 1: Build from Source**
```bash
# Install Rust if not already installed
winget install Rustlang.Rust.MSVC

# Clone and build
cd ingst
npm install
npm run tauri build
```

The built .exe will be at: `src-tauri/target/release/ingst.exe`

## Development

```bash
# Install dependencies
npm install

# Run in development mode
npm run tauri dev

# Build for production
npm run tauri build

# Test the interface logic, then the ingest engine
npm test
cd src-tauri && cargo test
```

## Project Structure

```
ingst/
├── src/                    # React frontend
│   ├── components/         # The console and its parts
│   ├── store/              # State, planning and running an ingest
│   └── utils/              # File accounting, formatting and path helpers
├── src-tauri/              # Rust backend
│   ├── src/
│   │   ├── commands.rs     # Tauri commands
│   │   ├── ingest/         # Ingest engine
│   │   │   ├── formats.rs  # Supported media formats (single source of truth)
│   │   │   ├── scanner.rs  # File scanning
│   │   │   ├── metadata.rs # Metadata extraction
│   │   │   ├── plan.rs     # Build ingest plan
│   │   │   ├── executor.rs # Execute operations
│   │   │   └── logging.rs  # Logs and the duplicate index
│   │   └── utils/          # Hashing and path helpers
│   ├── binaries/           # ffmpeg/ffprobe sidecars (fetched, not committed)
│   └── tauri.conf.json     # Tauri configuration
└── README.md
```

Adding support for a new camera format means one line in
`src-tauri/src/ingest/formats.rs`.

## How files are verified

Copies are written to a `<name>.part` sidecar, hashed, and renamed into place
only once the hash matches the source. Rename is atomic, so a file sitting at
its final path has always been transferred completely and checked. If an ingest
is interrupted, only a `.part` file is left behind, which later runs ignore.

Moves across volumes take the same route and unlink the original only after the
copy verifies. Moves within a volume are a plain rename.

The source hash is computed while copying rather than by re-reading the file
afterwards, so verification costs one extra read of the destination rather than
a second pass over the card.

## Supported File Types

**Video** — `.mp4` `.mov` `.m4v` `.avi` `.mkv` `.webm` `.3gp`, AVCHD `.mts`
`.m2ts`, broadcast `.mxf` (Sony XDCAM, Canon XF, Panasonic P2), Insta360
`.insv`, and camera raw `.braw` (Blackmagic) `.r3d` (RED) `.crm` (Canon Cinema
RAW Light).

**Photo** — `.jpg` `.jpeg` `.png` `.tif` `.tiff` `.heic` `.heif` `.avif`
`.webp`, plus raw: `.dng`, `.arw` (Sony), `.cr2` `.cr3` (Canon), `.nef` `.nrw`
(Nikon), `.rw2` (Panasonic), `.raf` (Fujifilm), `.orf` (OM System), `.pef`
(Pentax), `.srw` (Samsung), `.3fr` (Hasselblad), `.iiq` (Phase One), `.gpr`
(GoPro), `.insp` (Insta360).

**Audio** — `.wav` `.mp3` `.aac` `.m4a` `.flac` `.aif` `.aiff`

Camera proxies and thumbnails (`.lrv`, `.lrf`, `.thm`) are deliberately left on
the card. Any other kind of file is listed as "Not included", with a button to
include it. If your camera writes a media format absent here, please open an issue — adding one is a single line in
`src-tauri/src/ingest/formats.rs`.

Capture date and device name are read from EXIF for stills and container tags
for video. Where a camera writes neither — many action cams and drones leave
video untagged — the date is recovered from the filename and the device is
inferred from other files in the same folder, so a shoot still lands in one
place.

## Organization Structure

Files are organized as:
```
<DEST_ROOT>/<YYYY>/<MM>/<DEVICE_NAME>/
```

Example:
```
/MediaLibrary/
├── 2024/
│   ├── 01/
│   │   └── iPhone15/
│   │       └── video.mp4
│   └── 03/
│       └── SonyA7IV/
│           └── photo.arw
```

## Settings

- **Theme**: Light, Dark, or System
- **Default operation**: Copy or Move
- **Skip duplicates**: Enabled by default

Settings are stored in:
- macOS: `~/Library/Application Support/ingst/settings.json`
- Windows: `%APPDATA%/ingst/settings.json`

## Post-MVP Backlog

- Drag and drop folders or cards onto the window
- Mirror to two destinations at once (working drive + backup)
- MHL / checksum manifest export for camera-to-post handoff
- Per-source device name override
- Custom folder naming tokens (`{YYYY}/{MM}/{DD}/{device}/{project}`)
- Per-device rules (GoPro chapters, DJI folders)
- Proxy generation / transcode presets
- Integration hooks (DaVinci Resolve / Premiere folder templates)
- Watch folder automation

## License

MIT
