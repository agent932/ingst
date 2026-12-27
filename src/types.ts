// Shapes that cross the boundary to the Rust side. Mirrors src-tauri/src/commands.rs.

export type Operation = 'copy' | 'move';
export type Theme = 'light' | 'dark' | 'system';

export interface Source {
  path: string;
  label: string;
  /** A whole card or drive, as opposed to a folder somewhere on one. */
  isVolume: boolean;
}

export interface Volume {
  path: string;
  name: string;
  is_removable: boolean;
  total_space: number;
  free_space: number;
}

export interface DestInfo {
  path: string;
  exists: boolean;
  writable: boolean;
  /** null when it could not be determined, which is not the same as full. */
  free_space: number | null;
}

export interface IngestOperation {
  source_path: string;
  dest_path: string;
  /** `copy`, `move`, or `skip` for a file the library already holds. */
  action: string;
  size: number;
  capture_date?: string | null;
  device_name: string;
  hash?: string | null;
  /** A companion file, copied even when its clip is moved. */
  is_sidecar: boolean;
}

export interface LeftOutFile {
  path: string;
  size: number;
  reason: 'unrecognised' | 'preview' | 'unreadable';
}

export interface IngestPlan {
  operations: IngestOperation[];
  total_files: number;
  total_size: number;
  duplicate_count: number;
  left_out: LeftOutFile[];
}

export interface PlanProgress {
  /** Walking the card, then comparing what was found with the library. */
  phase: 'reading' | 'comparing';
  files_done: number;
  /** 0 while reading, when it is not known yet. */
  files_total: number;
  current_file: string;
  /** Bytes read so far to compare this clip in full, otherwise 0. */
  bytes_read: number;
  /** Bytes there are to read, counting the library's copy if it is needed. */
  file_size: number;
}

export interface ProgressEvent {
  current_file: string;
  bytes_copied: number;
  total_bytes: number;
  status: string;
}

export interface FileEvent {
  index: number;
  status: 'copying' | 'done' | 'error';
}

export interface IngestResult {
  success_count: number;
  skipped_count: number;
  error_count: number;
  errors: string[];
  log_path: string;
  log_warning: string | null;
  cancelled: boolean;
  remaining_count: number;
}

export interface Settings {
  last_destination?: string | null;
  default_operation: string;
  skip_duplicates_default: boolean;
  theme: string;
}
