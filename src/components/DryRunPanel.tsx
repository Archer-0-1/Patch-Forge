import React, { useMemo, useState } from "react";
import { AlertTriangle, CheckCircle2, Download, HardDrive, Layers, Search } from "lucide-react";
import { formatBytes, formatSignedBytes } from "../utils/format";
import type { FileChangeKind, PatchDryRunReport } from "../types";

interface DryRunPanelProps {
  report: PatchDryRunReport;
}

const STATUS_BADGE: Record<FileChangeKind, { label: string; cls: string }> = {
  modified: {
    label: "Modified",
    cls: "bg-cyan-500/12 text-cyan-300 border-cyan-500/30",
  },
  added: {
    label: "New File",
    cls: "bg-emerald-500/12 text-emerald-300 border-emerald-500/30",
  },
  deleted: {
    label: "Removed",
    cls: "bg-rose-500/12 text-rose-300 border-rose-500/30",
  },
  truncated: {
    label: "Trimmed",
    cls: "bg-amber-500/12 text-amber-300 border-amber-500/30",
  },
  repair: {
    label: "Missing · Repair DL",
    cls: "bg-amber-500/15 text-amber-200 border-amber-500/40",
  },
};

export const DryRunPanel = React.memo(function DryRunPanel({ report }: DryRunPanelProps) {
  const [fileQuery, setFileQuery] = useState("");
  const [showAllFiles, setShowAllFiles] = useState(false);

  const filteredFiles = useMemo(() => {
    const q = fileQuery.trim().toLowerCase();
    if (!q) return report.files;
    return report.files.filter((f) => f.filename.toLowerCase().includes(q));
  }, [report.files, fileQuery]);

  const visibleFiles = showAllFiles ? filteredFiles : filteredFiles.slice(0, 8);

  const warningBlock =
    report.warnings.length > 0 ? (
      <div className="space-y-2">
        {report.warnings.map((w, idx) => (
          <div
            key={idx}
            className="px-3.5 py-2.5 rounded-xl bg-amber-500/12 border border-amber-500/35 flex items-start gap-2.5 text-xs text-amber-200"
          >
            <AlertTriangle className="w-4 h-4 text-amber-400 shrink-0 mt-0.5" />
            <span>{w}</span>
          </div>
        ))}
      </div>
    ) : null;

  if (report.files.length === 0) {
    return (
      <div className="space-y-3">
        {warningBlock}
        <div className="p-4 rounded-xl bg-emerald-500/8 border border-emerald-500/30 flex items-center gap-3 text-sm text-emerald-200">
          <CheckCircle2 className="w-5 h-5 text-emerald-400 shrink-0" />
          <div>
            <div className="font-semibold">Already Up to Date (Build {report.new_build_id})</div>
            <div className="text-xs text-emerald-300/80">
              All active depot manifests match Steam&apos;s latest build.
            </div>
          </div>
        </div>
      </div>
    );
  }

  const steamBytes = Math.max(report.steam_traditional_staging_bytes, 1);
  const savedBytes = Math.max(0, steamBytes - report.patchforge_peak_extra_disk_bytes);
  const savedPct = Math.min(99.9, Math.max(0, (savedBytes / steamBytes) * 100));
  const pfBarPct = Math.max(
    1.5,
    Math.min(100, (report.patchforge_peak_extra_disk_bytes / steamBytes) * 100)
  );

  return (
    <div className="space-y-4">
      {warningBlock}

      {/* Signature Disk Savings Comparison Bar */}
      <div className="p-4 rounded-xl bg-zinc-950/90 border border-zinc-800 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-xs font-medium text-zinc-200">
            <HardDrive className="w-4 h-4 text-emerald-400" />
            <span>
              Build <span className="font-mono text-zinc-400">{report.old_build_id}</span>
              {" -> "}
              <span className="font-mono text-emerald-300">{report.new_build_id}</span>
            </span>
          </div>
          <span className="px-2.5 py-0.5 rounded-md bg-emerald-500/15 border border-emerald-500/35 text-emerald-300 text-xs font-semibold tabular-nums">
            Saves {formatBytes(savedBytes)} ({savedPct.toFixed(1)}% less SSD staging)
          </span>
        </div>

        <div className="space-y-2 text-[11px]">
          <div className="flex items-center gap-3">
            <span className="w-28 text-emerald-300 font-medium shrink-0">PatchForge Peak</span>
            <div className="flex-1 h-2.5 rounded-full bg-zinc-900 overflow-hidden border border-zinc-800">
              <div
                className="h-full bg-emerald-500 rounded-full"
                style={{ width: `${pfBarPct}%` }}
              />
            </div>
            <span className="w-24 text-right font-mono text-emerald-300 tabular-nums shrink-0">
              {formatBytes(report.patchforge_peak_extra_disk_bytes)}
            </span>
          </div>

          <div className="flex items-center gap-3">
            <span className="w-28 text-zinc-400 shrink-0">Steam Staging</span>
            <div className="flex-1 h-2.5 rounded-full bg-zinc-900 overflow-hidden border border-zinc-800">
              <div className="h-full bg-rose-500/65 rounded-full w-full" />
            </div>
            <span className="w-24 text-right font-mono text-rose-300 line-through tabular-nums shrink-0">
              {formatBytes(report.steam_traditional_staging_bytes)}
            </span>
          </div>
        </div>
      </div>

      {/* Key Metrics Row */}
      <div className="grid grid-cols-2 lg:grid-cols-4 gap-3">
        <div className="p-3 rounded-xl bg-zinc-950/90 border border-zinc-800">
          <div className="text-[11px] text-zinc-400 flex items-center gap-1">
            <Download className="w-3 h-3 text-cyan-400" />
            Diff Download
          </div>
          <div className="text-sm font-mono font-semibold text-cyan-300 mt-1 tabular-nums">
            {formatBytes(report.total_download_compressed)}
          </div>
          <div className="text-[10px] text-zinc-500 tabular-nums">
            {formatBytes(report.total_download_uncompressed)} extracted
          </div>
        </div>

        <div className="p-3 rounded-xl bg-zinc-950/90 border border-emerald-500/30">
          <div className="text-[11px] text-emerald-300">Peak Extra SSD</div>
          <div className="text-sm font-mono font-semibold text-emerald-400 mt-1 tabular-nums">
            {formatBytes(report.patchforge_peak_extra_disk_bytes)}
          </div>
          <div className="text-[10px] text-zinc-500 tabular-nums">
            Net game delta {formatSignedBytes(report.net_size_delta_bytes)}
          </div>
        </div>

        <div className="p-3 rounded-xl bg-zinc-950/90 border border-zinc-800">
          <div className="text-[11px] text-zinc-400">In-Place Shift</div>
          <div className="text-sm font-mono font-semibold text-zinc-100 mt-1 tabular-nums">
            {formatBytes(report.total_shift_bytes)}
          </div>
          <div className="text-[10px] text-zinc-500 tabular-nums">
            {formatBytes(report.total_unchanged_bytes)} untouched
          </div>
        </div>

        <div className="p-3 rounded-xl bg-zinc-950/90 border border-zinc-800">
          <div className="text-[11px] text-zinc-400 flex items-center gap-1">
            <Layers className="w-3 h-3 text-zinc-400" />
            Affected Files
          </div>
          <div className="text-sm font-mono font-semibold text-zinc-100 mt-1 tabular-nums">
            {report.files.length}
          </div>
          <div className="text-[10px] text-zinc-500 tabular-nums">
            {report.modified_file_count} mod · {report.added_file_count} new · {report.deleted_file_count} del
          </div>
        </div>
      </div>

      {/* File Diff & Extent Block Map Breakdown */}
      <div className="space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-3 text-[11px] text-zinc-400">
            <span className="font-medium text-zinc-300">File Extents ({filteredFiles.length})</span>
            <span className="flex items-center gap-1">
              <span className="w-2 h-2 rounded-sm bg-zinc-800 border border-zinc-700" /> Unchanged
            </span>
            <span className="flex items-center gap-1">
              <span className="w-2 h-2 rounded-sm bg-cyan-500/80" /> Shifted
            </span>
            <span className="flex items-center gap-1">
              <span className="w-2 h-2 rounded-sm bg-emerald-400" /> Downloaded
            </span>
          </div>

          {report.files.length > 4 && (
            <div className="relative w-56">
              <Search className="w-3 h-3 text-zinc-500 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
              <input
                type="text"
                value={fileQuery}
                onChange={(e) => setFileQuery(e.target.value)}
                placeholder="Filter changed files..."
                className="w-full pl-7 pr-2.5 py-1 rounded-md bg-zinc-950 border border-zinc-800 text-[11px] text-zinc-200 placeholder:text-zinc-500 focus:outline-none focus:border-emerald-500/60"
              />
            </div>
          )}
        </div>

        <div className="space-y-2 max-h-64 overflow-y-auto pr-1">
          {visibleFiles.map((f) => {
            const badge = STATUS_BADGE[f.status];
            return (
              <div
                key={`${f.status}-${f.filename}`}
                className="p-2.5 rounded-xl bg-zinc-950/90 border border-zinc-800/90 space-y-1.5"
              >
                <div className="flex items-center justify-between gap-3 text-xs">
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className={`px-1.5 py-0.5 rounded border text-[10px] font-medium shrink-0 ${badge.cls}`}
                    >
                      {badge.label}
                    </span>
                    <span className="font-mono text-zinc-200 truncate" title={f.filename}>
                      {f.filename}
                    </span>
                  </div>
                  <span className="text-[11px] font-mono text-zinc-400 tabular-nums shrink-0">
                    {f.status === "deleted"
                      ? `${formatBytes(f.old_size)} removed`
                      : `${f.raw_move_chunk_count} -> ${f.extent_count} ext · DL ${formatBytes(f.download_bytes_compressed)}`}
                  </span>
                </div>

                {f.block_map.length > 0 && (
                  <div className="flex h-2.5 w-full rounded overflow-hidden gap-[1px] bg-zinc-900">
                    {f.block_map.map((state, idx) => (
                      <div
                        key={idx}
                        className={`flex-1 ${
                          state === "downloaded"
                            ? "bg-emerald-400"
                            : state === "shifted"
                            ? "bg-cyan-500/80"
                            : "bg-zinc-800"
                        }`}
                      />
                    ))}
                  </div>
                )}
              </div>
            );
          })}
        </div>

        {filteredFiles.length > 8 && (
          <button
            type="button"
            onClick={() => setShowAllFiles((v) => !v)}
            className="text-xs text-cyan-400 hover:text-cyan-300 font-medium"
          >
            {showAllFiles
              ? "Show top 8 largest files"
              : `Show all ${filteredFiles.length} changed files`}
          </button>
        )}
      </div>
    </div>
  );
});
