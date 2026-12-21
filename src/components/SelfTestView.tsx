import React, { useState } from "react";
import { CheckCircle2, Database, FlaskConical, HardDrive, Loader2, ShieldCheck } from "lucide-react";
import type { SyntheticTestResult } from "../types";

interface SelfTestViewProps {
  running: boolean;
  result: SyntheticTestResult | null;
  patching: boolean;
  onRun: (sizeMb: number) => void;
}

export function SelfTestView({ running, result, patching, onRun }: SelfTestViewProps) {
  const [sizeMb, setSizeMb] = useState(64);

  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="max-w-4xl mx-auto space-y-6">
        <div className="flex flex-wrap lg:flex-nowrap items-start justify-between gap-4 pb-5 border-b border-zinc-800/80">
          <div className="flex items-start gap-3 min-w-0">
            <div className="w-10 h-10 rounded-xl bg-cyan-500/12 border border-cyan-500/30 flex items-center justify-center shrink-0">
              <FlaskConical className="w-5 h-5 text-cyan-400" />
            </div>
            <div className="min-w-0">
              <h2 className="text-lg font-semibold text-zinc-100">
                Engine Self-Test &amp; Power-Loss Simulation
              </h2>
              <p className="text-xs text-zinc-400 mt-1 max-w-lg leading-relaxed">
                Generates an isolated synthetic UE5 file in your OS temp directory, inserts new
                chunks, swaps extents to force dependency cycles, intentionally halts mid-write,
                recovers from the double-buffered WAL journal, and verifies every chunk with{" "}
                <span className="whitespace-nowrap">SHA-1</span>.
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2.5 shrink-0">
            <select
              aria-label="Synthetic file size"
              disabled={running || patching}
              value={sizeMb}
              onChange={(e) => setSizeMb(Number(e.target.value))}
              className="pl-3 pr-8 py-2 rounded-lg bg-zinc-950 border border-zinc-700 text-xs font-mono text-zinc-100 focus:outline-none focus:border-cyan-500"
            >
              <option value={32}>32 MB</option>
              <option value={64}>64 MB</option>
              <option value={128}>128 MB</option>
            </select>

            <button
              type="button"
              onClick={() => onRun(sizeMb)}
              disabled={running || patching}
              className="flex items-center gap-2 px-4 py-2 rounded-lg bg-cyan-600 hover:bg-cyan-500 disabled:opacity-45 text-xs font-semibold text-white transition"
            >
              {running ? (
                <>
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                  Running Benchmark...
                </>
              ) : (
                "Run Crash-Safe Test"
              )}
            </button>
          </div>
        </div>

        {result ? (
          <div className="space-y-4">
            <div className="grid grid-cols-2 md:grid-cols-4 gap-3.5">
              <div className="p-4 rounded-xl bg-zinc-900/70 border border-zinc-800">
                <div className="text-xs text-zinc-400 flex items-center gap-1.5">
                  <Database className="w-3.5 h-3.5 text-emerald-400" />
                  Extent Coalescing
                </div>
                <div className="text-lg font-mono font-semibold text-emerald-400 mt-1.5 tabular-nums">
                  {result.raw_move_chunks} -&gt; {result.coalesced_extents}
                </div>
                <div className="text-[11px] text-zinc-500">contiguous I/O runs</div>
              </div>

              <div className="p-4 rounded-xl bg-zinc-900/70 border border-zinc-800">
                <div className="text-xs text-zinc-400 flex items-center gap-1.5">
                  <HardDrive className="w-3.5 h-3.5 text-cyan-400" />
                  Throughput
                </div>
                <div className="text-lg font-mono font-semibold text-cyan-300 mt-1.5 tabular-nums">
                  {result.throughput_mb_s.toFixed(0)} MB/s
                </div>
                <div className="text-[11px] text-zinc-500 tabular-nums">
                  {result.elapsed_ms} ms ({result.file_size_mb} MB test)
                </div>
              </div>

              <div className="p-4 rounded-xl bg-zinc-900/70 border border-zinc-800">
                <div className="text-xs text-zinc-400">WAL Crash Recovery</div>
                <div className="text-lg font-semibold text-emerald-400 mt-1.5 flex items-center gap-1.5">
                  <CheckCircle2 className="w-4 h-4 shrink-0" />
                  {result.simulated_crash_recovered ? "Recovered" : "Failed"}
                </div>
                <div className="text-[11px] text-zinc-500 tabular-nums">
                  {result.cycle_spills} cycle spill(s) resolved
                </div>
              </div>

              <div className="p-4 rounded-xl bg-zinc-900/70 border border-zinc-800">
                <div className="text-xs text-zinc-400">SHA-1 Integrity</div>
                <div className="text-lg font-semibold text-emerald-400 mt-1.5 flex items-center gap-1.5">
                  <ShieldCheck className="w-4 h-4 shrink-0" />
                  {result.byte_exact_verified ? "100% Exact" : "Mismatch"}
                </div>
                <div className="text-[11px] text-zinc-500">byte-for-byte verified</div>
              </div>
            </div>
          </div>
        ) : (
          <div className="p-8 rounded-xl bg-zinc-900/40 border border-dashed border-zinc-800 text-center text-xs text-zinc-400">
            Click <strong className="text-zinc-200">Run Crash-Safe Test</strong> above to verify your
            disk speed, extent coalescing, and WAL recovery without touching any Steam game files.
          </div>
        )}
      </div>
    </div>
  );
}
