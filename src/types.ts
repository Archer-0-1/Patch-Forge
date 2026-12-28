export interface InstalledGame {
  app_id: number;
  name: string;
  install_dir: string;
  full_install_path: string;
  library_path: string;
  acf_path: string;
  build_id: string;
  size_on_disk: number;
  installed_depots: Record<string, string>;
  has_pending_wal: boolean;
  state_flags: number;
  branch: string;
  drive_free_bytes: number;
  disabled_dlcs?: number[];
  depot_dlc_app_ids?: Record<string, number>;
  has_steam_staged_update?: boolean;
}

export interface SteamDiscoveryResult {
  steam_root: string | null;
  libraries: string[];
  games: InstalledGame[];
}

export type BlockState = "unchanged" | "shifted" | "downloaded";
export type FileChangeKind = "modified" | "added" | "deleted" | "truncated" | "repair";

export interface FileDryRunReport {
  filename: string;
  status: FileChangeKind;
  old_size: number;
  new_size: number;
  unchanged_bytes: number;
  shift_bytes: number;
  download_bytes_compressed: number;
  download_bytes_uncompressed: number;
  extent_count: number;
  raw_move_chunk_count: number;
  cycle_spills: number;
  ram_scratch_peak_bytes: number;
  disk_spill_bytes: number;
  block_map: BlockState[];
}

export interface PatchDryRunReport {
  app_id: number;
  old_build_id: string;
  new_build_id: string;
  total_download_compressed: number;
  total_download_uncompressed: number;
  total_shift_bytes: number;
  total_unchanged_bytes: number;
  steam_traditional_staging_bytes: number;
  patchforge_peak_extra_disk_bytes: number;
  ram_scratch_peak_bytes: number;
  deleted_file_count: number;
  added_file_count: number;
  modified_file_count: number;
  net_size_delta_bytes: number;
  target_drive_free_bytes: number;
  cache_drive_free_bytes: number;
  warnings: string[];
  files: FileDryRunReport[];
}

export interface SyntheticTestResult {
  file_size_mb: number;
  raw_move_chunks: number;
  coalesced_extents: number;
  cycle_spills: number;
  simulated_crash_recovered: boolean;
  elapsed_ms: number;
  throughput_mb_s: number;
  byte_exact_verified: boolean;
}

export interface AppSettings {
  ram_budget_mb: number;
  full_verify: boolean;
  fast_mode: boolean;
  custom_libraries: string[];
  custom_cache_dir: string | null;
  cdn_threads?: number | null;
  io_window_mb?: number | null;
}

export type InstallKind = "nsis" | "portable" | "appimage" | "linux_portable" | "linux_package";

export interface SystemInfo {
  app_version: string;
  os?: "windows" | "linux" | "macos" | string;
  token_storage?: "dpapi" | "secret_service" | "file_0600" | string;
  total_ram_mb: number;
  logical_cpus: number;
  sidecar_found: boolean;
  sidecar_path: string | null;
  cache_dir: string;
  cache_free_bytes: number;
  cache_used_bytes: number;
  install_kind?: InstallKind;
}

export interface PatchProgressState {
  phase: "downloading" | "shifting" | "verifying" | "syncing";
  phaseLabel: string;
  file?: string;
  done: number;
  total: number;
  overallDone?: number;
  overallTotal?: number;
  fileIndex?: number;
  fileCount?: number;
  speedMbS?: number;
}

export type AppView = "patcher" | "selftest" | "settings";

export type SteamLoginMode = "qr" | "credentials";

export interface SteamAuthCodePrompt {
  kind: "device" | "email" | string;
  email?: string | null;
  previousIncorrect: boolean;
}

export interface LogEntry {
  id: number;
  time: string;
  level: "info" | "success" | "warn" | "error";
  message: string;
}

export interface DiagnosticExportResult {
  path: string;
  preview: string;
}

export interface UpdateCheckResult {
  status: "available" | "up_to_date" | "error";
  currentVersion: string;
  latestVersion: string | null;
  releaseUrl: string;
  installerUrl: string | null;
  portableUrl: string | null;
  linuxAppImageUrl?: string | null;
  linuxDebUrl?: string | null;
  linuxRpmUrl?: string | null;
  linuxPortableUrl?: string | null;
  checksumsUrl: string | null;
  installerSize: number | null;
  portableSize: number | null;
  linuxAppImageSize?: number | null;
  linuxDebSize?: number | null;
  linuxRpmSize?: number | null;
  linuxPortableSize?: number | null;
  publishedAt: string | null;
  error?: string;
}

export interface UpdateProgressState {
  phase: "checking" | "downloading" | "verifying" | "preparing" | "restarting";
  message: string;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
}
