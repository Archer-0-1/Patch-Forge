import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  Lock,
  QrCode,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-react";
import { QRCodeSVG } from "qrcode.react";
import type { SteamAuthCodePrompt, SteamLoginMode } from "../types";

interface QrLoginModalProps {
  open: boolean;
  mode: SteamLoginMode;
  qrUrl: string | null;
  loginStatus: string | null;
  loginError: string | null;
  loading: boolean;
  authCodePrompt: SteamAuthCodePrompt | null;
  tokenStorageHint?: string;
  onSwitchMode: (mode: SteamLoginMode) => void;
  onRetryQr: () => void;
  onSubmitCredentials: (username: string, password: string) => void;
  onSubmitGuardCode: (code: string) => void;
  onCancel: () => void;
}

export function QrLoginModal({
  open,
  mode,
  qrUrl,
  loginStatus,
  loginError,
  loading,
  authCodePrompt,
  tokenStorageHint = "Windows DPAPI",
  onSwitchMode,
  onRetryQr,
  onSubmitCredentials,
  onSubmitGuardCode,
  onCancel,
}: QrLoginModalProps) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [guardCode, setGuardCode] = useState("");

  useEffect(() => {
    if (!open) {
      setPassword("");
      setShowPassword(false);
      setGuardCode("");
    }
  }, [open]);

  useEffect(() => {
    setPassword("");
    setShowPassword(false);
    setGuardCode("");
  }, [mode]);

  useEffect(() => {
    if (authCodePrompt) {
      setGuardCode("");
    }
  }, [authCodePrompt]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onCancel]);

  if (!open) return null;

  const handleCredSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const user = username.trim();
    if (!user || !password || loading) return;
    onSubmitCredentials(user, password);
  };

  const handleCodeSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const code = guardCode.trim();
    if (!code) return;
    setGuardCode("");
    onSubmitGuardCode(code);
  };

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
              {mode === "qr"
                ? "Sign In with Steam Mobile Guard"
                : "Sign In with Steam Credentials"}
            </h2>
            <p className="text-xs text-zinc-400 mt-1">
              {mode === "qr"
                ? "Scan using the Steam Mobile app to fetch depot manifests and diff chunks."
                : "Sign in directly with your Steam account and Steam Guard verification."}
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

        {mode === "qr" ? (
          <div className="flex justify-center">
            {qrUrl ? (
              <div className="p-3.5 rounded-2xl bg-white shadow-inner">
                <QRCodeSVG value={qrUrl} size={184} />
              </div>
            ) : loginError ? (
              <div className="w-full rounded-xl bg-rose-500/10 border border-rose-500/35 p-4 space-y-3 text-center">
                <AlertTriangle className="w-6 h-6 text-rose-400 mx-auto" />
                <div className="text-xs text-rose-200 break-words">{loginError}</div>
                <button
                  type="button"
                  onClick={onRetryQr}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 text-xs font-medium text-zinc-100 transition"
                >
                  <RefreshCw className="w-3.5 h-3.5" />
                  Retry QR
                </button>
              </div>
            ) : (
              <div className="w-[212px] h-[212px] rounded-2xl bg-zinc-950 border border-zinc-800 flex flex-col items-center justify-center gap-3 text-xs text-zinc-400">
                <Loader2 className="w-7 h-7 text-emerald-400 animate-spin" />
                <span>Requesting Steam QR...</span>
              </div>
            )}
          </div>
        ) : authCodePrompt ? (
          <form onSubmit={handleCodeSubmit} className="space-y-3.5">
            <div className="p-3.5 rounded-xl bg-zinc-950 border border-emerald-500/30 space-y-1.5">
              <div className="flex items-center gap-2 text-xs font-semibold text-emerald-300">
                <ShieldCheck className="w-4 h-4 shrink-0" />
                <span>
                  {authCodePrompt.kind === "email"
                    ? "Steam Guard Email Code Required"
                    : "Steam Guard 2FA Code Required"}
                </span>
              </div>
              <p className="text-xs text-zinc-400">
                {authCodePrompt.kind === "email"
                  ? `Enter the code sent to ${authCodePrompt.email || "your Steam email address"}.`
                  : "Enter the 5-character code from your Steam Mobile Authenticator."}
              </p>
            </div>

            {authCodePrompt.previousIncorrect && (
              <div className="px-3 py-2 rounded-lg bg-amber-500/12 border border-amber-500/35 flex items-center gap-2 text-xs text-amber-200">
                <AlertTriangle className="w-3.5 h-3.5 text-amber-400 shrink-0" />
                <span>Previous code was incorrect — please try again.</span>
              </div>
            )}

            <div className="space-y-1.5">
              <label htmlFor="steam-guard-code" className="block text-xs font-medium text-zinc-300">
                Steam Guard Code
              </label>
              <input
                id="steam-guard-code"
                type="text"
                autoFocus
                autoComplete="one-time-code"
                spellCheck={false}
                value={guardCode}
                onChange={(e) => setGuardCode(e.target.value.toUpperCase())}
                placeholder="XXXXX"
                className="w-full px-3 py-2 rounded-lg bg-zinc-950 border border-zinc-700 focus:border-emerald-500 focus:outline-none focus:ring-2 focus:ring-emerald-500/30 text-sm font-mono tracking-widest uppercase text-zinc-100 placeholder:text-zinc-600 select-text"
              />
            </div>

            <button
              type="submit"
              disabled={!guardCode.trim()}
              className="w-full py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-45 text-xs font-semibold text-white transition"
            >
              Verify Code
            </button>
          </form>
        ) : (
          <form onSubmit={handleCredSubmit} className="space-y-3.5">
            <div className="space-y-1.5">
              <label htmlFor="steam-username" className="block text-xs font-medium text-zinc-300">
                Steam Account Name
              </label>
              <input
                id="steam-username"
                type="text"
                autoFocus
                disabled={loading}
                autoComplete="off"
                spellCheck={false}
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                placeholder="Your Steam login username"
                className="w-full px-3 py-2 rounded-lg bg-zinc-950 border border-zinc-700 focus:border-emerald-500 focus:outline-none focus:ring-2 focus:ring-emerald-500/30 disabled:opacity-50 text-xs text-zinc-100 placeholder:text-zinc-500 select-text"
              />
            </div>

            <div className="space-y-1.5">
              <label htmlFor="steam-password" className="block text-xs font-medium text-zinc-300">
                Password
              </label>
              <div className="relative">
                <input
                  id="steam-password"
                  type={showPassword ? "text" : "password"}
                  disabled={loading}
                  autoComplete="off"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder="••••••••••••"
                  className="w-full pl-3 pr-9 py-2 rounded-lg bg-zinc-950 border border-zinc-700 focus:border-emerald-500 focus:outline-none focus:ring-2 focus:ring-emerald-500/30 disabled:opacity-50 text-xs text-zinc-100 placeholder:text-zinc-500 select-text"
                />
                <button
                  type="button"
                  tabIndex={-1}
                  disabled={loading}
                  onClick={() => setShowPassword((v) => !v)}
                  aria-label={showPassword ? "Hide password" : "Show password"}
                  className="absolute right-2 top-1/2 -translate-y-1/2 p-1 text-zinc-400 hover:text-zinc-200 transition"
                >
                  {showPassword ? <EyeOff className="w-3.5 h-3.5" /> : <Eye className="w-3.5 h-3.5" />}
                </button>
              </div>
            </div>

            <button
              type="submit"
              disabled={loading || !username.trim() || !password}
              className="w-full flex items-center justify-center gap-2 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-45 text-xs font-semibold text-white transition"
            >
              {loading && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
              {loading ? "Signing In..." : "Sign In"}
            </button>
          </form>
        )}

        <div className="space-y-2.5">
          {mode === "credentials" && loginError && (
            <div className="px-3 py-2 rounded-lg bg-rose-500/12 border border-rose-500/35 flex items-start gap-2 text-xs text-rose-200">
              <AlertTriangle className="w-3.5 h-3.5 text-rose-400 shrink-0 mt-0.5" />
              <span className="break-words">{loginError}</span>
            </div>
          )}

          {loginStatus && (
            <div className="px-3 py-2 rounded-lg bg-zinc-950 border border-zinc-800 flex items-center gap-2 text-xs font-mono text-cyan-300">
              <Loader2 className="w-3.5 h-3.5 animate-spin shrink-0" />
              <span className="truncate" title={loginStatus}>
                {loginStatus}
              </span>
            </div>
          )}

          <div className="flex items-start gap-2 text-[11px] text-zinc-400">
            <Lock className="w-3.5 h-3.5 text-emerald-400 shrink-0 mt-0.5" />
            <span>
              {mode === "qr"
                ? `Your Steam refresh token is stored locally using ${tokenStorageHint} for your user account.`
                : `Your password is sent directly to Steam and never saved. Only a refresh token is stored locally using ${tokenStorageHint}.`}
            </span>
          </div>
        </div>

        <div className="flex items-center justify-between gap-3 pt-1 border-t border-zinc-800/80">
          {mode === "qr" ? (
            <button
              type="button"
              onClick={() => onSwitchMode("credentials")}
              className="inline-flex items-center gap-1.5 text-xs text-zinc-400 hover:text-zinc-200 transition"
            >
              <KeyRound className="w-3.5 h-3.5" />
              <span>Use username &amp; password</span>
            </button>
          ) : (
            <button
              type="button"
              onClick={() => onSwitchMode("qr")}
              className="inline-flex items-center gap-1.5 text-xs text-zinc-400 hover:text-zinc-200 transition"
            >
              <QrCode className="w-3.5 h-3.5 text-emerald-400" />
              <span>Back to QR login</span>
            </button>
          )}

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
