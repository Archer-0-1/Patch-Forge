import React, { useState } from "react";
import { ChevronDown, ChevronUp, Copy, Check, ExternalLink, FileDown, Terminal, Trash2 } from "lucide-react";
import type { LogEntry } from "../types";

interface ActivityDrawerProps {
  entries: LogEntry[];
  exporting?: boolean;
  onExportDiagnostics: () => void;
  onReportIssue: () => void;
  onClear: () => void;
}

const LEVEL_COLOR: Record<LogEntry["level"], string> = {
  info: "text-zinc-300",
  success: "text-emerald-300",
  warn: "text-amber-300",
  error: "text-rose-300",
};

export function ActivityDrawer({
  entries,
  exporting,
  onExportDiagnostics,
  onReportIssue,
  onClear,
}: ActivityDrawerProps) {
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState(false);

  const latest = entries[0];

  const handleCopy = async () => {
    const text = entries
      .slice()
      .reverse()
      .map((e) => `[${e.time}] [${e.level.toUpperCase()}] ${e.message}`)
      .join("\n");
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {}
  };

  return (
    <footer className="shrink-0 border-t border-zinc-800/80 bg-zinc-950">
      <div className="h-9 px-4 flex items-center justify-between gap-3">
        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          className="flex items-center gap-2 min-w-0 text-left text-xs hover:text-zinc-100 transition"
        >
          <Terminal className="w-3.5 h-3.5 text-zinc-500 shrink-0" />
          <span className="font-medium text-zinc-400 shrink-0">Activity</span>
          {latest && (
            <span className={`font-mono text-[11px] truncate ${LEVEL_COLOR[latest.level]}`}>
              [{latest.time}] {latest.message}
            </span>
          )}
          {expanded ? (
            <ChevronDown className="w-3.5 h-3.5 text-zinc-500 shrink-0" />
          ) : (
            <ChevronUp className="w-3.5 h-3.5 text-zinc-500 shrink-0" />
          )}
        </button>

        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            disabled={exporting}
            onClick={onExportDiagnostics}
            title="Save a redacted diagnostic report (.txt) locally to share on GitHub or Reddit"
            className="flex items-center gap-1 px-2 py-0.5 rounded bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 border border-zinc-800 text-[11px] text-cyan-300"
          >
            <FileDown className="w-3 h-3" />
            {exporting ? "Saving..." : "Save Debug Log"}
          </button>
          <button
            type="button"
            onClick={onReportIssue}
            title="Open the GitHub Bug Report form to upload a debug log or screenshot"
            className="flex items-center gap-1 px-2 py-0.5 rounded bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-[11px] text-zinc-300"
          >
            <ExternalLink className="w-3 h-3" />
            Report Issue
          </button>

          {expanded && (
            <>
              <button
                type="button"
                onClick={handleCopy}
                className="flex items-center gap-1 px-2 py-0.5 rounded bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-[11px] text-zinc-300"
              >
                {copied ? <Check className="w-3 h-3 text-emerald-400" /> : <Copy className="w-3 h-3" />}
                {copied ? "Copied" : "Copy"}
              </button>
              <button
                type="button"
                onClick={onClear}
                className="flex items-center gap-1 px-2 py-0.5 rounded bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-[11px] text-zinc-400 hover:text-zinc-200"
              >
                <Trash2 className="w-3 h-3" />
                Clear
              </button>
            </>
          )}
        </div>
      </div>

      {expanded && (
        <div className="h-36 overflow-y-auto px-4 pb-3 pt-1 border-t border-zinc-900 font-mono text-[11px] space-y-1">
          {entries.map((entry) => (
            <div key={entry.id} className="flex gap-2">
              <span className="text-zinc-600 shrink-0 tabular-nums">[{entry.time}]</span>
              <span className={LEVEL_COLOR[entry.level]}>{entry.message}</span>
            </div>
          ))}
        </div>
      )}
    </footer>
  );
}
