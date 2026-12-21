import React, { useState, useRef, useEffect } from "react";
import {
  AlertTriangle,
  ArrowUpCircle,
  CheckCircle2,
  FlaskConical,
  LogOut,
  QrCode,
  RefreshCw,
  Settings,
  ShieldCheck,
  Wrench,
} from "lucide-react";
import { BrandMark } from "./BrandMark";
import type { AppView } from "../types";

interface HeaderBarProps {
  version: string;
  activeView: AppView;
  onChangeView: (view: AppView) => void;
  steamRunning: boolean;
  steamAccount: string | null;
  loginLoading: boolean;
  patching: boolean;
  scanning: boolean;
  onQrLogin: () => void;
  onSignOut: () => void;
  onRefresh: () => void;
  availableUpdateVersion?: string | null;
  onOpenUpdate?: () => void;
  tokenStorageLabel?: string;
}

export function HeaderBar({
  version,
  activeView,
  onChangeView,
  steamRunning,
  steamAccount,
  loginLoading,
  patching,
  scanning,
  onQrLogin,
  onSignOut,
  onRefresh,
  availableUpdateVersion,
  onOpenUpdate,
  tokenStorageLabel = "DPAPI Encrypted",
}: HeaderBarProps) {
  const [accountMenuOpen, setAccountMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setAccountMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, []);

  const navItems: { id: AppView; label: string; icon: React.ReactNode }[] = [
    { id: "patcher", label: "Patcher", icon: <Wrench className="w-3.5 h-3.5" /> },
    { id: "selftest", label: "Self-Test", icon: <FlaskConical className="w-3.5 h-3.5" /> },
    { id: "settings", label: "Settings", icon: <Settings className="w-3.5 h-3.5" /> },
  ];

  return (
    <header className="shrink-0 h-14 border-b border-zinc-800/80 px-5 flex items-center justify-between gap-4 bg-zinc-900/75 backdrop-blur-sm">
      <div className="flex items-center gap-5 min-w-0">
        <div className="flex items-center gap-2.5 shrink-0">
          <BrandMark className="w-8 h-8 shrink-0" />
          <div className="flex items-baseline gap-2">
            <h1 className="font-semibold tracking-tight text-base text-zinc-100 leading-none">
              PatchForge
            </h1>
            <span className="text-[11px] font-medium text-zinc-400 hidden sm:inline">
              for Steam
            </span>
            <span className="text-[11px] font-mono font-medium text-emerald-400/90 tabular-nums">
              v{version}
            </span>
          </div>
        </div>

        <nav
          aria-label="Primary views"
          className="flex items-center p-1 rounded-lg bg-zinc-950/90 border border-zinc-800/90 gap-0.5"
        >
          {navItems.map((item) => {
            const active = activeView === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => onChangeView(item.id)}
                className={`flex items-center gap-1.5 px-3 py-1 rounded-md text-xs font-medium transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-400/70 ${
                  active
                    ? "bg-zinc-800 text-zinc-100 shadow-sm"
                    : "text-zinc-400 hover:text-zinc-200 hover:bg-zinc-900/70"
                }`}
              >
                {item.icon}
                {item.label}
              </button>
            );
          })}
        </nav>
      </div>

      <div className="flex items-center gap-2.5 shrink-0">
        {availableUpdateVersion && onOpenUpdate && (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-cyan-500/15 hover:bg-cyan-500/25 border border-cyan-500/40 text-cyan-200 text-xs font-medium transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-cyan-400/70"
            title={`PatchForge for Steam v${availableUpdateVersion} is available on GitHub`}
          >
            <ArrowUpCircle className="w-3.5 h-3.5 text-cyan-400 shrink-0" />
            <span>Update v{availableUpdateVersion}</span>
          </button>
        )}
        {steamRunning ? (
          <div
            role="status"
            className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-amber-500/12 border border-amber-500/35 text-amber-300 text-xs font-medium"
          >
            <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
            <span className="hidden lg:inline">Steam Running — Exit Before Patching</span>
            <span className="lg:hidden">Steam Running</span>
          </div>
        ) : (
          <div
            role="status"
            className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-emerald-500/10 border border-emerald-500/25 text-emerald-300 text-xs font-medium"
          >
            <ShieldCheck className="w-3.5 h-3.5 shrink-0" />
            <span className="hidden lg:inline">Steam Closed</span>
            <span className="lg:hidden">Safe</span>
          </div>
        )}

        <div className="relative" ref={menuRef}>
          {steamAccount ? (
            <>
              <button
                type="button"
                disabled={patching || loginLoading}
                onClick={() => setAccountMenuOpen((o) => !o)}
                className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-emerald-500/12 hover:bg-emerald-500/20 disabled:opacity-45 border border-emerald-500/35 text-emerald-200 text-xs font-medium transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-400/70"
                title="Manage signed-in Steam session"
              >
                <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
                <span className="max-w-[130px] truncate">{steamAccount}</span>
              </button>

              {accountMenuOpen && (
                <div className="absolute right-0 mt-1.5 w-52 rounded-xl bg-zinc-900 border border-zinc-700/80 shadow-xl py-1.5 z-40">
                  <div className="px-3 py-1.5 border-b border-zinc-800">
                    <div className="text-[11px] text-zinc-400">Steam Session ({tokenStorageLabel})</div>
                    <div className="text-xs font-medium text-zinc-100 truncate">{steamAccount}</div>
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      setAccountMenuOpen(false);
                      onQrLogin();
                    }}
                    className="w-full text-left px-3 py-2 text-xs text-zinc-200 hover:bg-zinc-800 flex items-center gap-2"
                  >
                    <QrCode className="w-3.5 h-3.5 text-emerald-400" />
                    Switch / Re-scan QR
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setAccountMenuOpen(false);
                      onSignOut();
                    }}
                    className="w-full text-left px-3 py-2 text-xs text-rose-300 hover:bg-zinc-800 flex items-center gap-2"
                  >
                    <LogOut className="w-3.5 h-3.5" />
                    Sign Out
                  </button>
                </div>
              )}
            </>
          ) : (
            <button
              type="button"
              disabled={patching || loginLoading}
              onClick={onQrLogin}
              className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-45 border border-zinc-700 text-zinc-100 text-xs font-semibold transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-400/70"
            >
              <QrCode className="w-3.5 h-3.5 text-emerald-400" />
              Steam QR Login
            </button>
          )}
        </div>

        <button
          type="button"
          onClick={onRefresh}
          disabled={patching || scanning}
          aria-label="Rescan Steam libraries"
          title="Rescan Steam libraries"
          className="p-1.5 rounded-lg bg-zinc-900 hover:bg-zinc-800 disabled:opacity-45 border border-zinc-800 text-zinc-400 hover:text-zinc-100 transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-400/70"
        >
          <RefreshCw className={`w-4 h-4 ${scanning ? "animate-spin text-emerald-400" : ""}`} />
        </button>
      </div>
    </header>
  );
}
