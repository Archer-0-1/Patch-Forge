import React from "react";
import { Check, Loader2, ShieldAlert } from "lucide-react";
import { formatBytes, formatEta, formatSpeed } from "../utils/format";
import type { PatchProgressState } from "../types";

interface PatchProgressPanelProps {
  progress: PatchProgressState | null;
  statusText: string | null;
  fastMode: boolean;
  patching: boolean;
}

const PHASES: { id: PatchProgressState["phase"]; label: string }[] = [
  { id: "downloading", label: "Download Diff" },
  { id: "shifting", label: "Shift In-Place" },
  { id: "verifying", label: "Verify SHA-1" },
  { id: "syncing", label: "Sync Steam" },
];

export function PatchProgressPanel({
  progress,
  statusText,
  fastMode,
  patching,
}: PatchProgressPanelProps) {
  const activePhase = progress?.phase ?? "downloading";
  const activeIdx = PHASES.findIndex((p) => p.id === activePhase);
  const doneBytes = progress?.overallDone ?? progress?.done ?? 0;
  const totalBytes = Math.max(1, progress?.overallTotal ?? progress?.total ?? 1);
  const pct = Math.min(100, (doneBytes / totalBytes) * 100);

  return (
    <div
      className={`p-4 rounded-xl bg-zinc-950 border space-y-3 ${
        fastMode ? "border-orange-500/45" : "border-emerald-500/35"
      }`}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 flex-wrap">
          {PHASES.map((p, idx) => {
            const done = idx < activeIdx;
            const current = idx === activeIdx;
            return (
              <div
                key={p.id}
                className={`flex items-center gap-1 px-2 py-0.5 rounded text-[11px] font-medium border ${
                  done
                    ? "bg-emerald-500/15 border-emerald-500/35 text-emerald-300"
                    : current
                    ? fastMode
                      ? "bg-orange-500/15 border-orange-500/45 text-orange-200"
                      : "bg-cyan-500/15 border-cyan-500/40 text-cyan-200"
                    : "bg-zinc-900 border-zinc-800 text-zinc-500"
                }`}
              >
                {done ? (
                  <Check className="w-3 h-3" />
                ) : current && patching ? (
                  <Loader2 className="w-3 h-3 animate-spin" />
                ) : null}
                <span>{p.label}</span>
              </div>
            );
          })}
        </div>

        <div className="flex items-center gap-3 text-xs font-mono text-zinc-300 tabular-nums">
          <span>{formatSpeed(progress?.speedMbS)}</span>
          <span className="text-zinc-500">
            ETA {formatEta(doneBytes, totalBytes, progress?.speedMbS)}
          </span>
          <span className="font-semibold text-zinc-100">{pct.toFixed(1)}%</span>
        </div>
      </div>

      <div className="w-full h-2.5 bg-zinc-900 rounded-full overflow-hidden border border-zinc-800">
        <div
          className={`h-full transition-all duration-150 ${
            fastMode ? "bg-orange-500" : "bg-emerald-500"
          }`}
          style={{ width: `${pct}%` }}
        />
      </div>

      <div className="flex items-center justify-between gap-3 text-xs">
        <span className="text-zinc-300 truncate font-medium">
          {statusText ??
            (progress?.file
              ? `File ${progress.fileIndex ?? 1}/${progress.fileCount ?? 1}: ${progress.file}`
              : progress?.phaseLabel ?? "Working...")}
        </span>
        {progress && (
          <span className="font-mono text-zinc-400 tabular-nums shrink-0">
            {formatBytes(doneBytes)} / {formatBytes(totalBytes)}
          </span>
        )}
      </div>

      {patching && (
        <div className="flex items-center gap-2 text-[11px] text-amber-300/90">
          <ShieldAlert className="w-3.5 h-3.5 shrink-0" />
          <span>
            Window close and Windows auto-sleep are temporarily locked until patching completes.
          </span>
        </div>
      )}
    </div>
  );
}
