import React from "react";
import { Loader2, Lock, X } from "lucide-react";
import { QRCodeSVG } from "qrcode.react";

interface QrLoginModalProps {
  open: boolean;
  qrUrl: string | null;
  loginStatus: string | null;
  tokenStorageHint?: string;
  onCancel: () => void;
}

export function QrLoginModal({
  open,
  qrUrl,
  loginStatus,
  tokenStorageHint = "Windows DPAPI",
  onCancel,
}: QrLoginModalProps) {
  if (!open) return null;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="qr-login-title"
      className="fixed inset-0 z-50 bg-black/75 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="w-full max-w-md rounded-2xl bg-zinc-900 border border-zinc-700/80 shadow-2xl p-6 space-y-5">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h2 id="qr-login-title" className="text-base font-semibold text-zinc-100">
              Sign In with Steam Mobile Guard
            </h2>
            <p className="text-xs text-zinc-400 mt-1">
              Scan using the Steam Mobile app to fetch depot manifests and diff chunks.
            </p>
          </div>
          <button
            type="button"
            onClick={onCancel}
            aria-label="Cancel login"
            className="p-1.5 rounded-lg text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex justify-center">
          {qrUrl ? (
            <div className="p-3.5 rounded-2xl bg-white shadow-inner">
              <QRCodeSVG value={qrUrl} size={184} />
            </div>
          ) : (
            <div className="w-[212px] h-[212px] rounded-2xl bg-zinc-950 border border-zinc-800 flex flex-col items-center justify-center gap-3 text-xs text-zinc-400">
              <Loader2 className="w-7 h-7 text-emerald-400 animate-spin" />
              <span>Requesting Steam QR...</span>
            </div>
          )}
        </div>

        <div className="space-y-2.5">
          {loginStatus && (
            <div className="px-3 py-2 rounded-lg bg-zinc-950 border border-zinc-800 flex items-center gap-2 text-xs font-mono text-cyan-300">
              <Loader2 className="w-3.5 h-3.5 animate-spin shrink-0" />
              <span className="truncate">{loginStatus}</span>
            </div>
          )}

          <div className="flex items-center gap-2 text-[11px] text-zinc-400">
            <Lock className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
            <span>
              Your Steam refresh token is stored locally using {tokenStorageHint} for your user account.
            </span>
          </div>
        </div>

        <div className="flex justify-end">
          <button
            type="button"
            onClick={onCancel}
            className="px-4 py-2 rounded-lg bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 text-xs font-medium text-zinc-200 transition"
          >
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}
