import React from "react";
import {
  AlertTriangle,
  Download,
  ExternalLink,
  Loader2,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-react";
import { formatBytes } from "../utils/format";
import type { InstallKind, UpdateCheckResult, UpdateProgressState } from "../types";

interface UpdateActionsProps {
  updateInfo: UpdateCheckResult;
  installKind: InstallKind;
  os?: string;
  patching: boolean;
  updating: boolean;
  progress: UpdateProgressState | null;
  error: string | null;
  onAutoUpdate: () => void;
  onCancelUpdate: () => void;
  onOpenUrl: (url: string) => void;
}

export function UpdateActions({
  updateInfo,
  installKind,
  os = "windows",
  patching,
  updating,
  progress,
  error,
  onAutoUpdate,
  onCancelUpdate,
  onOpenUrl,
}: UpdateActionsProps) {
  const isLinux = os === "linux" || installKind.startsWith("linux") || installKind === "appimage";

  let autoAssetUrl: string | null = null;
  let autoAssetSize: number | null = null;
  let manualLabel = "Download setup.exe";
  let manualUrl = updateInfo.installerUrl ?? updateInfo.releaseUrl;
  let manualSize = updateInfo.installerSize;

  if (installKind === "portable") {
    autoAssetUrl = updateInfo.portableUrl;
    autoAssetSize = updateInfo.portableSize;
  } else if (installKind === "appimage") {
    autoAssetUrl = updateInfo.linuxAppImageUrl ?? null;
    autoAssetSize = updateInfo.linuxAppImageSize ?? null;
    manualLabel = "Download .AppImage";
    manualUrl = updateInfo.linuxAppImageUrl ?? updateInfo.releaseUrl;
    manualSize = updateInfo.linuxAppImageSize ?? null;
  } else if (installKind === "linux_portable") {
    autoAssetUrl = updateInfo.linuxPortableUrl ?? null;
    autoAssetSize = updateInfo.linuxPortableSize ?? null;
    manualLabel = "Download .tar.gz";
    manualUrl = updateInfo.linuxPortableUrl ?? updateInfo.releaseUrl;
    manualSize = updateInfo.linuxPortableSize ?? null;
  } else if (installKind === "linux_package") {
    autoAssetUrl = null;
    autoAssetSize = null;
    manualLabel = "Download .deb";
    manualUrl = updateInfo.linuxDebUrl ?? updateInfo.releaseUrl;
    manualSize = updateInfo.linuxDebSize ?? null;
  } else {
    autoAssetUrl = updateInfo.installerUrl;
    autoAssetSize = updateInfo.installerSize;
  }

  const canAutoUpdate =
    installKind !== "linux_package" &&
    Boolean(autoAssetUrl && updateInfo.checksumsUrl) &&
    !patching &&
    !updating;
  const canCancel =
    updating &&
    (progress?.phase === "checking" || progress?.phase === "downloading" || !progress);
  const pct = progress?.percent != null ? Math.round(progress.percent) : null;

  const autoTitle = patching
    ? "Finish the active game patch before updating PatchForge"
    : installKind === "linux_package"
    ? "System package installs (.deb / .rpm) are updated via your package manager or GitHub Releases"
    : !updateInfo.checksumsUrl
    ? "SHA256SUMS.txt is missing from this release; download manually instead"
    : !autoAssetUrl
    ? "Matching release archive not found; download manually from GitHub Releases"
    : installKind === "appimage"
    ? "Downloads & SHA-256 verifies the new .AppImage, atomically replaces it, and relaunches"
    : installKind === "linux_portable"
    ? "Downloads & SHA-256 verifies the Linux portable .tar.gz, swaps binaries, and relaunches"
    : installKind === "portable"
    ? "Downloads & SHA-256 verifies the portable .zip, swaps PatchForge.exe + SteamSidecar.exe, and relaunches"
    : "Downloads & SHA-256 verifies setup.exe, runs a quick passive /UPDATE restart, and relaunches";

  return (
    <div className="space-y-2.5">
      <div className="flex items-start gap-2 min-w-0 text-[11px] text-zinc-300">
        <ShieldCheck className="w-3.5 h-3.5 text-cyan-400 shrink-0 mt-0.5" />
        <span>
          Open-source release verified against{" "}
          {updateInfo.checksumsUrl ? (
            <button
              type="button"
              onClick={() => onOpenUrl(updateInfo.checksumsUrl!)}
              className="underline decoration-zinc-500 hover:text-cyan-200 transition focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-cyan-400/70 rounded-sm"
            >
              SHA256SUMS.txt
            </button>
          ) : (
            "SHA256SUMS.txt"
          )}
          .{" "}
          {isLinux
            ? installKind === "linux_package"
              ? "Download the updated .deb / .rpm package to upgrade your system install."
              : "Update automatically in-app or download directly from GitHub Releases."
            : "Update automatically in-app or download setup.exe to inspect and install manually."}
        </span>
      </div>

      {updating && (
        <div className="p-2.5 rounded-lg bg-zinc-950/80 border border-cyan-500/30 space-y-1.5">
          <div className="flex items-center justify-between gap-3 text-xs">
            <div className="flex items-center gap-2 min-w-0 text-cyan-100">
              <Loader2 className="w-3.5 h-3.5 text-cyan-400 animate-spin shrink-0" />
              <span className="truncate">{progress?.message ?? "Preparing update..."}</span>
            </div>
            <div className="flex items-center gap-2 shrink-0 tabular-nums font-mono text-[11px] text-cyan-300">
              {progress && progress.downloaded_bytes > 0 && (
                <span>
                  {formatBytes(progress.downloaded_bytes)}
                  {progress.total_bytes ? ` / ${formatBytes(progress.total_bytes)}` : ""}
                  {pct != null ? ` (${pct}%)` : ""}
                </span>
              )}
              {canCancel && (
                <button
                  type="button"
                  onClick={onCancelUpdate}
                  className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 font-sans text-[11px] text-zinc-200 transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-cyan-400/70"
                >
                  <X className="w-3 h-3" />
                  Cancel
                </button>
              )}
            </div>
          </div>
          <div className="h-1.5 w-full rounded-full bg-zinc-800 overflow-hidden">
            <div
              className={`h-full rounded-full bg-cyan-500 transition-[width] duration-150 ${
                pct == null ? "w-1/3 animate-pulse" : ""
              }`}
              style={pct != null ? { width: `${Math.max(4, pct)}%` } : undefined}
            />
          </div>
        </div>
      )}

      {error && !updating && (
        <div
          role="alert"
          className="px-2.5 py-2 rounded-lg bg-rose-500/12 border border-rose-500/35 flex items-start gap-2 text-xs text-rose-200"
        >
          <AlertTriangle className="w-3.5 h-3.5 text-rose-400 shrink-0 mt-0.5" />
          <span className="break-words">{error}</span>
        </div>
      )}

      <div className="flex flex-wrap items-center gap-2">
        {installKind !== "linux_package" && (
          <button
            type="button"
            disabled={!canAutoUpdate}
            onClick={onAutoUpdate}
            title={autoTitle}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-45 text-xs font-semibold text-white transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-400/70"
          >
            {updating ? (
              <Loader2 className="w-3.5 h-3.5 animate-spin shrink-0" />
            ) : (
              <RefreshCw className="w-3.5 h-3.5 shrink-0" />
            )}
            <span>
              {updating ? "Updating..." : "Auto-Update & Restart"}
              {!updating && autoAssetSize ? ` (${formatBytes(autoAssetSize)})` : ""}
            </span>
          </button>
        )}

        <button
          type="button"
          onClick={() => onOpenUrl(manualUrl)}
          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 text-xs font-medium text-zinc-100 transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-cyan-400/70"
        >
          <Download className="w-3.5 h-3.5 text-cyan-400 shrink-0" />
          <span>
            {manualLabel}
            {manualSize ? ` (${formatBytes(manualSize)})` : ""}
          </span>
        </button>

        {installKind === "linux_package" && updateInfo.linuxRpmUrl && (
          <button
            type="button"
            onClick={() => onOpenUrl(updateInfo.linuxRpmUrl!)}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 text-xs font-medium text-zinc-100 transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-cyan-400/70"
          >
            <Download className="w-3.5 h-3.5 text-cyan-400 shrink-0" />
            <span>
              Download .rpm
              {updateInfo.linuxRpmSize ? ` (${formatBytes(updateInfo.linuxRpmSize)})` : ""}
            </span>
          </button>
        )}

        <button
          type="button"
          onClick={() => onOpenUrl(updateInfo.releaseUrl)}
          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-900 hover:bg-zinc-800 border border-zinc-700/80 text-xs font-medium text-zinc-300 transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-cyan-400/70"
        >
          <ExternalLink className="w-3.5 h-3.5 shrink-0" />
          <span>Release Notes</span>
        </button>
      </div>
    </div>
  );
}
