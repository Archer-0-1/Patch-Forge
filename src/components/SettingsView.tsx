import React, { useState } from "react";
import {
  CheckCircle2,
  FolderOpen,
  FolderPlus,
  HardDrive,
  Loader2,
  LogOut,
  RefreshCw,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import { UpdateActions } from "./UpdateActions";
import { formatBytes } from "../utils/format";
import type { AppSettings, SystemInfo, UpdateCheckResult, UpdateProgressState } from "../types";

interface SettingsViewProps {
  settings: AppSettings;
  systemInfo: SystemInfo | null;
  discoveredLibraries: string[];
  steamAccount: string | null;
  patching: boolean;
  onAddLibrary: () => void;
  onAddLibraryPath: (path: string) => void;
  onRemoveLibrary: (path: string) => void;
  onPickCacheDir: () => void;
  onSetCacheDirPath: (path: string) => void;
  onResetCacheDir: () => void;
  onUpdateSettings: (next: AppSettings) => void;
  onClearCache: () => void;
  onOpenFolder: (path: string) => void;
  onSignOut: () => void;
  appVersion: string;
  updateChecking: boolean;
  updateInfo: UpdateCheckResult | null;
  appUpdating: boolean;
  appUpdateProgress: UpdateProgressState | null;
  appUpdateError: string | null;
  onCheckUpdates: () => void;
  onAutoUpdate: () => void;
  onCancelUpdate: () => void;
  onOpenUrl: (url: string) => void;
}

export function SettingsView({
  settings,
  systemInfo,
  discoveredLibraries,
  steamAccount,
  patching,
  onAddLibrary,
  onAddLibraryPath,
  onRemoveLibrary,
  onPickCacheDir,
  onSetCacheDirPath,
  onResetCacheDir,
  onUpdateSettings,
  onClearCache,
  onOpenFolder,
  onSignOut,
  appVersion,
  updateChecking,
  updateInfo,
  appUpdating,
  appUpdateProgress,
  appUpdateError,
  onCheckUpdates,
  onAutoUpdate,
  onCancelUpdate,
  onOpenUrl,
}: SettingsViewProps) {
  const [showManualLib, setShowManualLib] = useState(false);
  const [manualLibPath, setManualLibPath] = useState("");
  const [showManualCache, setShowManualCache] = useState(false);
  const [manualCachePath, setManualCachePath] = useState("");

  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="max-w-4xl mx-auto space-y-6">
        <div className="pb-4 border-b border-zinc-800/80">
          <h2 className="text-lg font-semibold text-zinc-100">Settings &amp; Compatibility</h2>
          <p className="text-xs text-zinc-400 mt-1">
            Configure Steam library paths on secondary drives, chunk cache storage, and inspect
            system readiness.
          </p>
        </div>

        {/* Steam Libraries */}
        <section className="space-y-3">
          <div className="flex items-center justify-between">
            <div>
              <h3 className="text-sm font-semibold text-zinc-200">Steam Library Folders</h3>
              <p className="text-xs text-zinc-400">
                {systemInfo?.os === "linux"
                  ? "Auto-discovered from Steam libraryfolders.vdf (native, Flatpak, Snap & SteamOS), plus custom paths."
                  : "Auto-discovered from Windows Registry & libraryfolders.vdf, plus custom paths."}
              </p>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                disabled={patching}
                onClick={() => setShowManualLib((v) => !v)}
                className="px-2.5 py-1.5 rounded-lg bg-zinc-900 hover:bg-zinc-800 disabled:opacity-45 border border-zinc-700 text-xs text-zinc-300 transition"
              >
                Enter Path
              </button>
              <button
                type="button"
                disabled={patching}
                onClick={onAddLibrary}
                className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-45 border border-zinc-700 text-xs font-medium text-zinc-100 transition"
              >
                <FolderPlus className="w-3.5 h-3.5 text-emerald-400" />
                Add Library Folder
              </button>
            </div>
          </div>

          {showManualLib && (
            <form
              className="flex items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                if (!manualLibPath.trim()) return;
                onAddLibraryPath(manualLibPath.trim());
                setManualLibPath("");
                setShowManualLib(false);
              }}
            >
              <input
                type="text"
                value={manualLibPath}
                onChange={(e) => setManualLibPath(e.target.value)}
                placeholder={
                  systemInfo?.os === "linux"
                    ? "/mnt/games/SteamLibrary"
                    : "D:\\SteamLibrary"
                }
                aria-label="Manual Steam library path"
                className="flex-1 px-3 py-1.5 rounded-lg bg-zinc-950 border border-zinc-700 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-emerald-500/60"
              />
              <button
                type="submit"
                disabled={patching || !manualLibPath.trim()}
                className="px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-45 text-xs font-semibold text-white transition"
              >
                Add
              </button>
            </form>
          )}

          <div className="rounded-xl bg-zinc-900/60 border border-zinc-800 divide-y divide-zinc-800/80">
            {discoveredLibraries.length === 0 ? (
              <div className="p-4 text-xs text-zinc-500">No Steam libraries discovered yet.</div>
            ) : (
              discoveredLibraries.map((lib) => {
                const isCustom = settings.custom_libraries.some(
                  (c) => c.toLowerCase() === lib.toLowerCase()
                );
                return (
                  <div
                    key={lib}
                    className="px-4 py-2.5 flex items-center justify-between gap-3 text-xs"
                  >
                    <div className="flex items-center gap-2.5 min-w-0">
                      <HardDrive className="w-3.5 h-3.5 text-zinc-400 shrink-0" />
                      <span className="font-mono text-zinc-200 truncate">{lib}</span>
                      <span
                        className={`px-1.5 py-0.5 rounded text-[10px] border shrink-0 ${
                          isCustom
                            ? "bg-cyan-500/10 border-cyan-500/30 text-cyan-300"
                            : "bg-zinc-800 border-zinc-700 text-zinc-400"
                        }`}
                      >
                        {isCustom ? "Custom" : "Auto"}
                      </span>
                    </div>

                    <div className="flex items-center gap-1.5 shrink-0">
                      <button
                        type="button"
                        onClick={() => onOpenFolder(lib)}
                        className="p-1.5 rounded text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800"
                        title="Open folder"
                      >
                        <FolderOpen className="w-3.5 h-3.5" />
                      </button>
                      {isCustom && (
                        <button
                          type="button"
                          disabled={patching}
                          onClick={() => onRemoveLibrary(lib)}
                          className="p-1.5 rounded text-rose-400 hover:text-rose-300 hover:bg-zinc-800"
                          title="Remove custom library"
                        >
                          <X className="w-3.5 h-3.5" />
                        </button>
                      )}
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </section>

        {/* Chunk Cache Location */}
        <section className="space-y-3">
          <div>
            <h3 className="text-sm font-semibold text-zinc-200">Diff Chunk Cache Directory</h3>
            <p className="text-xs text-zinc-400">
              Temporary storage for downloaded CDN chunks during patching. Automatically cleared
              when patching finishes.
            </p>
          </div>

          <div className="p-4 rounded-xl bg-zinc-900/60 border border-zinc-800 flex flex-wrap items-center justify-between gap-4">
            <div className="min-w-0 space-y-1">
              <div className="text-xs font-mono text-zinc-200 truncate">
                {systemInfo?.cache_dir ?? "Loading..."}
              </div>
              <div className="text-[11px] text-zinc-400 tabular-nums">
                {systemInfo
                  ? `${formatBytes(systemInfo.cache_free_bytes)} free · ${formatBytes(
                      systemInfo.cache_used_bytes
                    )} currently cached`
                  : ""}
              </div>
            </div>

            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                disabled={patching}
                onClick={() => {
                  setManualCachePath(settings.custom_cache_dir ?? "");
                  setShowManualCache((v) => !v);
                }}
                className="px-2.5 py-1.5 rounded-lg bg-zinc-900 hover:bg-zinc-800 disabled:opacity-45 border border-zinc-700 text-xs text-zinc-300"
              >
                Enter Path
              </button>
              <button
                type="button"
                disabled={patching}
                onClick={onPickCacheDir}
                className="px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-45 border border-zinc-700 text-xs font-medium text-zinc-200"
              >
                Change Folder
              </button>
              {settings.custom_cache_dir && (
                <button
                  type="button"
                  disabled={patching}
                  onClick={onResetCacheDir}
                  className="px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-45 border border-zinc-700 text-xs text-zinc-300"
                >
                  Reset Default
                </button>
              )}
              <button
                type="button"
                disabled={patching}
                onClick={onClearCache}
                className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-rose-500/12 hover:bg-rose-500/20 disabled:opacity-45 border border-rose-500/35 text-xs font-medium text-rose-200"
              >
                <Trash2 className="w-3.5 h-3.5" />
                Clear Cache
              </button>
            </div>
          </div>

          {showManualCache && (
            <form
              className="flex items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                if (!manualCachePath.trim()) return;
                onSetCacheDirPath(manualCachePath.trim());
                setShowManualCache(false);
              }}
            >
              <input
                type="text"
                value={manualCachePath}
                onChange={(e) => setManualCachePath(e.target.value)}
                placeholder={
                  systemInfo?.os === "linux"
                    ? "/mnt/fast-ssd/PatchForgeCache"
                    : "E:\\PatchForgeCache"
                }
                aria-label="Manual chunk cache directory"
                className="flex-1 px-3 py-1.5 rounded-lg bg-zinc-950 border border-zinc-700 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-emerald-500/60"
              />
              <button
                type="submit"
                disabled={patching || !manualCachePath.trim()}
                className="px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-45 text-xs font-semibold text-white transition"
              >
                Save
              </button>
            </form>
          )}
        </section>

        {/* Advanced Engine Tuning */}
        <section className="space-y-3">
          <div>
            <h3 className="text-sm font-semibold text-zinc-200">Advanced Engine Tuning</h3>
            <p className="text-xs text-zinc-400">
              Optional overrides for different internet speeds, NVMe/HDD setups, and low-RAM systems.
              Leave on Auto for recommended defaults.
            </p>
          </div>

          <div className="p-4 rounded-xl bg-zinc-900/60 border border-zinc-800 grid grid-cols-1 md:grid-cols-2 gap-4">
            <label className="space-y-1.5 text-xs">
              <span className="font-medium text-zinc-200 block">CDN Download Threads</span>
              <select
                disabled={patching}
                value={settings.cdn_threads ?? ""}
                onChange={(e) =>
                  onUpdateSettings({
                    ...settings,
                    cdn_threads: e.target.value === "" ? null : Number(e.target.value),
                  })
                }
                className="w-full px-3 py-1.5 rounded-lg bg-zinc-950 border border-zinc-700 text-xs font-mono text-zinc-100 focus:outline-none focus:border-emerald-500/60"
              >
                <option value="">Auto (16 Safe / 32 Turbo)</option>
                <option value="4">4 threads (low-bandwidth / gentle)</option>
                <option value="8">8 threads</option>
                <option value="16">16 threads</option>
                <option value="24">24 threads</option>
                <option value="32">32 threads</option>
                <option value="48">48 threads</option>
                <option value="64">64 threads (gigabit+)</option>
              </select>
            </label>

            <label className="space-y-1.5 text-xs">
              <span className="font-medium text-zinc-200 block">I/O &amp; WAL Window Size</span>
              <select
                disabled={patching}
                value={settings.io_window_mb ?? ""}
                onChange={(e) =>
                  onUpdateSettings({
                    ...settings,
                    io_window_mb: e.target.value === "" ? null : Number(e.target.value),
                  })
                }
                className="w-full px-3 py-1.5 rounded-lg bg-zinc-950 border border-zinc-700 text-xs font-mono text-zinc-100 focus:outline-none focus:border-emerald-500/60"
              >
                <option value="">Auto (32 MB Safe / 128 MB Turbo)</option>
                <option value="16">16 MB (low-RAM / small WAL)</option>
                <option value="32">32 MB</option>
                <option value="64">64 MB</option>
                <option value="128">128 MB (fast NVMe)</option>
                <option value="256">256 MB (max throughput)</option>
              </select>
            </label>
          </div>
        </section>

        {/* System Diagnostics, Updates & Session */}
        <section className="p-4 rounded-xl bg-zinc-900/60 border border-zinc-800 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="space-y-1 min-w-0">
              <div className="flex items-center gap-2">
                <h3 className="text-sm font-semibold text-zinc-200">PatchForge for Steam Updates</h3>
                <span className="text-xs font-mono text-emerald-400">v{appVersion}</span>
                {systemInfo?.install_kind && (
                  <span className="px-1.5 py-0.5 rounded bg-zinc-800 border border-zinc-700 text-[10px] font-medium text-zinc-300 uppercase">
                    {systemInfo.install_kind === "nsis"
                      ? "Installed"
                      : systemInfo.install_kind === "appimage"
                      ? "AppImage"
                      : systemInfo.install_kind === "linux_package"
                      ? "System Pkg"
                      : "Portable"}
                  </span>
                )}
              </div>
              <p className="text-xs text-zinc-400">
                {updateChecking
                  ? "Checking GitHub Releases..."
                  : updateInfo?.status === "available"
                  ? `v${updateInfo.latestVersion} is available on GitHub Releases.`
                  : updateInfo?.status === "up_to_date"
                  ? `You are on the latest release (v${updateInfo.latestVersion ?? appVersion}).`
                  : updateInfo?.status === "error"
                  ? `Could not check releases: ${updateInfo.error ?? "network error"}`
                  : "Checks Archer-0-1/Patch-Forge releases on GitHub."}
              </p>
            </div>

            <button
              type="button"
              disabled={updateChecking || appUpdating}
              onClick={onCheckUpdates}
              className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-45 border border-zinc-700 text-xs font-medium text-zinc-100 transition shrink-0"
            >
              {updateChecking ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin text-cyan-400" />
              ) : (
                <RefreshCw className="w-3.5 h-3.5 text-cyan-400" />
              )}
              Check for Updates
            </button>
          </div>

          {updateInfo?.status === "available" && (
            <div className="pt-3 border-t border-zinc-800/80">
              <UpdateActions
                updateInfo={updateInfo}
                installKind={systemInfo?.install_kind ?? (systemInfo?.os === "linux" ? "linux_package" : "nsis")}
                os={systemInfo?.os}
                patching={patching}
                updating={appUpdating}
                progress={appUpdateProgress}
                error={appUpdateError}
                onAutoUpdate={onAutoUpdate}
                onCancelUpdate={onCancelUpdate}
                onOpenUrl={onOpenUrl}
              />
            </div>
          )}
        </section>

        <section className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div className="p-4 rounded-xl bg-zinc-900/60 border border-zinc-800 space-y-2.5">
            <h3 className="text-sm font-semibold text-zinc-200">Runtime Diagnostics</h3>
            <dl className="space-y-1.5 text-xs">
              <div className="flex justify-between gap-2">
                <dt className="text-zinc-400">System Memory</dt>
                <dd className="font-mono text-zinc-200 tabular-nums">
                  {systemInfo ? `${(systemInfo.total_ram_mb / 1024).toFixed(1)} GB` : "—"}
                </dd>
              </div>
              <div className="flex justify-between gap-2">
                <dt className="text-zinc-400">CPU Threads (Rayon SHA-NI)</dt>
                <dd className="font-mono text-zinc-200 tabular-nums">
                  {systemInfo?.logical_cpus ?? "—"}
                </dd>
              </div>
              <div className="flex justify-between gap-2 items-center">
                <dt className="text-zinc-400">SteamSidecar (.NET Self-Contained)</dt>
                <dd className="flex items-center gap-1 font-medium">
                  {systemInfo?.sidecar_found ? (
                    <span className="text-emerald-400 flex items-center gap-1">
                      <CheckCircle2 className="w-3.5 h-3.5" /> Ready
                    </span>
                  ) : (
                    <span className="text-rose-400 flex items-center gap-1">
                      <XCircle className="w-3.5 h-3.5" /> Missing
                    </span>
                  )}
                </dd>
              </div>
            </dl>
          </div>

          <div className="p-4 rounded-xl bg-zinc-900/60 border border-zinc-800 flex flex-col justify-between gap-3">
            <div className="space-y-1">
              <h3 className="text-sm font-semibold text-zinc-200">Steam Authentication</h3>
              <p className="text-xs text-zinc-400">
                {steamAccount
                  ? `Signed in as ${steamAccount} (${
                      systemInfo?.token_storage === "secret_service"
                        ? "Linux Secret Service keyring"
                        : systemInfo?.token_storage === "file_0600"
                        ? "0600 local session file"
                        : "DPAPI encrypted local token"
                    }).`
                  : "Not signed in. Sign in with Steam Mobile QR to fetch manifests and updates."}
              </p>
            </div>
            {steamAccount && (
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={patching}
                  onClick={onSignOut}
                  className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-rose-500/12 hover:bg-rose-500/20 disabled:opacity-45 border border-rose-500/35 text-xs font-medium text-rose-200"
                >
                  <LogOut className="w-3.5 h-3.5" />
                  Sign Out &amp; Forget Token
                </button>
              </div>
            )}
          </div>
        </section>
      </div>
    </div>
  );
}
