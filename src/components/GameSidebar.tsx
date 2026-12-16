import React, { useMemo, useState } from "react";
import { FolderPlus, HardDrive, Search } from "lucide-react";
import { formatBytes } from "../utils/format";
import type { InstalledGame } from "../types";

interface GameSidebarProps {
  games: InstalledGame[];
  selectedGame: InstalledGame | null;
  patching: boolean;
  onSelect: (game: InstalledGame) => void;
  onOpenSettings: () => void;
}

export function GameSidebar({
  games,
  selectedGame,
  patching,
  onSelect,
  onOpenSettings,
}: GameSidebarProps) {
  const [query, setQuery] = useState("");

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return games;
    return games.filter(
      (g) =>
        g.name.toLowerCase().includes(q) ||
        String(g.app_id).includes(q) ||
        g.install_dir.toLowerCase().includes(q)
    );
  }, [games, query]);

  return (
    <aside className="w-72 xl:w-80 shrink-0 border-r border-zinc-800/80 bg-zinc-950/60 flex flex-col min-h-0">
      <div className="p-3.5 border-b border-zinc-800/80 space-y-2.5">
        <div className="flex items-center justify-between">
          <h2 className="text-xs font-semibold uppercase tracking-wider text-zinc-400">
            Steam Library ({games.length})
          </h2>
          <button
            type="button"
            onClick={onOpenSettings}
            className="text-[11px] text-zinc-400 hover:text-emerald-300 flex items-center gap-1 transition"
            title="Manage Steam library folders"
          >
            <FolderPlus className="w-3.5 h-3.5" />
            Libraries
          </button>
        </div>

        <div className="relative">
          <Search className="w-3.5 h-3.5 text-zinc-500 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter games or AppID..."
            aria-label="Filter Steam games"
            className="w-full pl-8 pr-3 py-1.5 rounded-lg bg-zinc-900 border border-zinc-800 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-emerald-500/60"
          />
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-2.5 space-y-1.5 min-h-0">
        {games.length === 0 ? (
          <div className="p-4 rounded-xl bg-zinc-900/60 border border-zinc-800 space-y-3 text-xs text-zinc-400">
            <p className="leading-relaxed">
              No Steam games detected automatically. If your games live on another drive, add your
              Steam library folder in Settings.
            </p>
            <button
              type="button"
              onClick={onOpenSettings}
              className="w-full py-2 px-3 rounded-lg bg-emerald-600/20 hover:bg-emerald-600/30 border border-emerald-500/40 text-emerald-200 font-medium transition"
            >
              Add Steam Library Folder
            </button>
          </div>
        ) : filtered.length === 0 ? (
          <div className="p-4 text-xs text-zinc-500 text-center">
            No games match &ldquo;{query}&rdquo;
          </div>
        ) : (
          filtered.map((g) => {
            const active = selectedGame?.acf_path === g.acf_path;
            const updateQueued = g.state_flags !== 4;
            return (
              <button
                key={g.acf_path}
                type="button"
                disabled={patching}
                onClick={() => onSelect(g)}
                className={`w-full text-left p-3 rounded-xl border transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-400/70 ${
                  active
                    ? "bg-emerald-500/12 border-emerald-500/45"
                    : "bg-zinc-900/50 border-zinc-800/80 hover:border-zinc-700 hover:bg-zinc-900/80"
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <span className="font-medium text-xs text-zinc-100 leading-snug line-clamp-2">
                    {g.name}
                  </span>
                  <span className="text-[11px] font-mono text-zinc-400 tabular-nums shrink-0">
                    {formatBytes(g.size_on_disk)}
                  </span>
                </div>

                <div className="mt-1.5 flex items-center justify-between gap-2 text-[11px] font-mono text-zinc-500 tabular-nums">
                  <span className="truncate">
                    {g.app_id} · #{g.build_id}
                    {g.branch && g.branch !== "public" ? ` (${g.branch})` : ""}
                  </span>
                  <span className="flex items-center gap-1 text-[10px] text-zinc-500 shrink-0">
                    <HardDrive className="w-3 h-3" />
                    {g.drive_free_bytes > 0 ? `${formatBytes(g.drive_free_bytes)} free` : "—"}
                  </span>
                </div>

                {(g.has_pending_wal || updateQueued) && (
                  <div className="mt-2 flex flex-wrap gap-1.5">
                    {g.has_pending_wal && (
                      <span className="px-1.5 py-0.5 rounded bg-amber-500/15 border border-amber-500/35 text-amber-300 text-[10px] font-medium">
                        WAL Resume Ready
                      </span>
                    )}
                    {updateQueued && (
                      <span className="px-1.5 py-0.5 rounded bg-cyan-500/12 border border-cyan-500/30 text-cyan-300 text-[10px] font-medium">
                        Update Queued
                      </span>
                    )}
                  </div>
                )}
              </button>
            );
          })
        )}
      </div>
    </aside>
  );
}
