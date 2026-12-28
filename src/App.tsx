import React, { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  CheckCircle2,
  Cpu,
  Download,
  ExternalLink,
  FileDown,
  Flame,
  FolderOpen,
  HardDrive,
  Loader2,
  Play,
  QrCode,
  Search,
  ShieldCheck,
} from "lucide-react";
import pkg from "../package.json";
import { ActivityDrawer } from "./components/ActivityDrawer";
import { DryRunPanel } from "./components/DryRunPanel";
import { GameSidebar } from "./components/GameSidebar";
import { HeaderBar } from "./components/HeaderBar";
import { PatchProgressPanel } from "./components/PatchProgressPanel";
import { QrLoginModal } from "./components/QrLoginModal";
import { SelfTestView } from "./components/SelfTestView";
import { SettingsView } from "./components/SettingsView";
import { UpdateActions } from "./components/UpdateActions";
import { formatBytes } from "./utils/format";
import { checkForAppUpdate, GITHUB_BUG_REPORT_URL } from "./utils/updater";
import type {
  AppSettings,
  AppView,
  DiagnosticExportResult,
  InstalledGame,
  LogEntry,
  PatchDryRunReport,
  PatchProgressState,
  SteamAuthCodePrompt,
  SteamDiscoveryResult,
  SteamLoginMode,
  SyntheticTestResult,
  SystemInfo,
  UpdateCheckResult,
  UpdateProgressState,
} from "./types";

const DEFAULT_SETTINGS: AppSettings = {
  ram_budget_mb: 2048,
  full_verify: false,
  fast_mode: false,
  custom_libraries: [],
  custom_cache_dir: null,
  cdn_threads: null,
  io_window_mb: null,
};

export default function App() {
  const [activeView, setActiveView] = useState<AppView>("patcher");
  const [steamRunning, setSteamRunning] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [games, setGames] = useState<InstalledGame[]>([]);
  const [libraries, setLibraries] = useState<string[]>([]);
  const [selectedAcfPath, setSelectedAcfPath] = useState<string | null>(null);

  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [systemInfo, setSystemInfo] = useState<SystemInfo | null>(null);

  const [loginModalOpen, setLoginModalOpen] = useState(false);
  const [loginMode, setLoginMode] = useState<SteamLoginMode>("qr");
  const [qrUrl, setQrUrl] = useState<string | null>(null);
  const [steamAccount, setSteamAccount] = useState<string | null>(null);
  const [loginLoading, setLoginLoading] = useState(false);
  const [loginStatus, setLoginStatus] = useState<string | null>(null);
  const [loginError, setLoginError] = useState<string | null>(null);
  const [authCodePrompt, setAuthCodePrompt] = useState<SteamAuthCodePrompt | null>(null);
  const loginAttemptRef = useRef(0);
  const loginModeRef = useRef<SteamLoginMode>("qr");
  const loginActiveRef = useRef(false);
  const [banner, setBanner] = useState<{ level: "success" | "error"; text: string } | null>(null);
  const [closeBlockedMsg, setCloseBlockedMsg] = useState<string | null>(null);

  const [dryRunLoading, setDryRunLoading] = useState(false);
  const [dryRunStatus, setDryRunStatus] = useState<string | null>(null);
  const [dryRun, setDryRun] = useState<PatchDryRunReport | null>(null);

  const [patching, setPatching] = useState(false);
  const [confirmTurbo, setConfirmTurbo] = useState(false);
  const [patchStatus, setPatchStatus] = useState<string | null>(null);
  const [patchProgress, setPatchProgress] = useState<PatchProgressState | null>(null);

  const [benchRunning, setBenchRunning] = useState(false);
  const [benchResult, setBenchResult] = useState<SyntheticTestResult | null>(null);

  const [updateChecking, setUpdateChecking] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [updateDismissed, setUpdateDismissed] = useState(false);
  const [appUpdating, setAppUpdating] = useState(false);
  const [appUpdateProgress, setAppUpdateProgress] = useState<UpdateProgressState | null>(null);
  const [appUpdateError, setAppUpdateError] = useState<string | null>(null);
  const [exportingLogs, setExportingLogs] = useState(false);

  const logSeq = useRef(1);
  const [statusLog, setStatusLog] = useState<LogEntry[]>([
    {
      id: 0,
      time: new Date().toLocaleTimeString(),
      level: "info",
      message: `PatchForge v${pkg.version} ready.`,
    },
  ]);

  const addLog = useCallback((message: string, level: LogEntry["level"] = "info") => {
    const entry: LogEntry = {
      id: logSeq.current++,
      time: new Date().toLocaleTimeString(),
      level,
      message,
    };
    setStatusLog((prev) => [entry, ...prev.slice(0, 199)]);
  }, []);

  const selectedGame = games.find((g) => g.acf_path === selectedAcfPath) ?? null;

  const refreshSystem = useCallback(async () => {
    setScanning(true);
    try {
      const [running, savedAcc, loadedSettings, sys, discovery] = await Promise.all([
        invoke<boolean>("get_steam_status"),
        invoke<string | null>("get_saved_steam_account"),
        invoke<AppSettings>("get_settings"),
        invoke<SystemInfo>("get_system_info"),
        invoke<SteamDiscoveryResult>("list_installed_games"),
      ]);

      setSteamRunning(running);
      setSteamAccount(savedAcc);
      setSettings(loadedSettings);
      setSystemInfo(sys);
      setLibraries(discovery.libraries);
      setGames(discovery.games);

      setSelectedAcfPath((prev) => {
        if (prev && discovery.games.some((g) => g.acf_path === prev)) {
          return prev;
        }
        return discovery.games[0]?.acf_path ?? null;
      });
    } catch (err) {
      addLog(`Discovery warning: ${String(err)}`, "warn");
    } finally {
      setScanning(false);
    }
  }, [addLog]);

  const runUpdateCheck = useCallback(
    async (manual = false) => {
      setUpdateChecking(true);
      if (manual) {
        setAppUpdateError(null);
      }
      const currentVer = pkg.version;
      const res = await checkForAppUpdate(currentVer);
      setUpdateInfo(res);
      setUpdateChecking(false);

      if (res.status === "available") {
        setUpdateDismissed(false);
        addLog(`Update available: PatchForge v${res.latestVersion} on GitHub Releases.`, "success");
      } else if (manual && res.status === "up_to_date") {
        addLog(`PatchForge v${currentVer} is up to date.`, "info");
      } else if (manual && res.status === "error") {
        addLog(`Update check failed: ${res.error ?? "unknown error"}`, "warn");
      }
    },
    [addLog]
  );

  const handleOpenUrl = useCallback(
    async (url: string) => {
      try {
        await invoke("open_external_url", { url });
      } catch (err) {
        addLog(`Could not open URL: ${String(err)}`, "warn");
      }
    },
    [addLog]
  );

  const handleAutoUpdate = useCallback(async () => {
    if (patching || appUpdating) return;
    setAppUpdating(true);
    setAppUpdateError(null);
    setUpdateDismissed(false);
    setAppUpdateProgress({
      phase: "checking",
      message: "Preparing update check...",
      downloaded_bytes: 0,
      total_bytes: null,
      percent: null,
    });
    addLog("Starting in-app PatchForge update...");
    try {
      const res = await invoke<{
        version: string;
        install_kind: string;
        asset_name: string;
        sha256: string;
      }>("install_app_update");
      addLog(
        `Verified ${res.asset_name} (SHA-256 ${res.sha256.slice(0, 12)}…). Restarting to apply v${res.version}...`,
        "success"
      );
    } catch (err) {
      const msg = String(err);
      setAppUpdating(false);
      setAppUpdateProgress(null);
      if (msg.toLowerCase().includes("cancelled")) {
        addLog("In-app update cancelled.", "info");
      } else {
        setAppUpdateError(msg);
        addLog(`In-app update failed: ${msg}`, "error");
      }
    }
  }, [addLog, appUpdating, patching]);

  const handleCancelAppUpdate = useCallback(async () => {
    try {
      await invoke("cancel_app_update");
    } catch {}
  }, []);

  useEffect(() => {
    refreshSystem();
    runUpdateCheck(false);
    invoke<string | null>("take_last_update_error")
      .then((msg) => {
        if (msg) {
          setAppUpdateError(msg);
          setBanner({ level: "error", text: msg });
          addLog(msg, "error");
        }
      })
      .catch(() => {});
    let steamPollInFlight = false;
    const timer = setInterval(async () => {
      if (steamPollInFlight) return;
      steamPollInFlight = true;
      try {
        setSteamRunning(await invoke<boolean>("get_steam_status"));
      } catch {} finally {
        steamPollInFlight = false;
      }
    }, 3000);

    const unlisteners = [
      listen<{ url: string }>("steam-qr-url", (e) => {
        if (loginModeRef.current === "qr" && loginActiveRef.current) {
          setQrUrl(e.payload.url);
        }
      }),
      listen<string>("steam-login-status", (e) => {
        if (loginActiveRef.current) {
          setLoginStatus(e.payload);
          addLog(e.payload);
        }
      }),
      listen<{ kind: string; email?: string | null; previousIncorrect?: boolean }>(
        "steam-auth-code-required",
        (e) => {
          if (loginModeRef.current !== "credentials" || !loginActiveRef.current) return;
          setAuthCodePrompt({
            kind: e.payload.kind,
            email: e.payload.email ?? null,
            previousIncorrect: Boolean(e.payload.previousIncorrect),
          });
          setLoginError(null);
          setLoginStatus(
            e.payload.kind === "email"
              ? "Waiting for Steam Guard email code..."
              : "Waiting for Steam Guard 2FA code..."
          );
        }
      ),
      listen<{ accountName?: string }>("steam-login-success", (e) => {
        if (e.payload.accountName) {
          loginActiveRef.current = false;
          loginModeRef.current = "qr";
          setSteamAccount(e.payload.accountName);
          setQrUrl(null);
          setLoginStatus(null);
          setLoginError(null);
          setAuthCodePrompt(null);
          setLoginLoading(false);
          setLoginModalOpen(false);
          setLoginMode("qr");
          setBanner({
            level: "success",
            text: `Signed in to Steam as ${e.payload.accountName} (encrypted locally).`,
          });
          addLog(`Signed in as ${e.payload.accountName}.`, "success");
        }
      }),
      listen<string>("dry-run-status", (e) => setDryRunStatus(e.payload)),
      listen<string>("patch-status", (e) => {
        setPatchStatus(e.payload);
        if (e.payload.startsWith("Verifying")) {
          setPatchProgress((prev) =>
            prev ? { ...prev, phase: "verifying", phaseLabel: e.payload } : null
          );
        } else if (e.payload.startsWith("Syncing")) {
          setPatchProgress((prev) =>
            prev ? { ...prev, phase: "syncing", phaseLabel: e.payload } : null
          );
        }
      }),
      listen<{ done: number; total: number; speedMbS?: number }>(
        "patch-download-progress",
        (e) =>
          setPatchProgress({
            phase: "downloading",
            phaseLabel: "Downloading Diff Chunks",
            done: e.payload.done,
            total: e.payload.total,
            overallDone: e.payload.done,
            overallTotal: e.payload.total,
            speedMbS: e.payload.speedMbS,
          })
      ),
      listen<{
        file: string;
        done: number;
        total: number;
        fileIndex?: number;
        fileCount?: number;
        overallDone?: number;
        overallTotal?: number;
        speedMbS?: number;
      }>("patch-progress", (e) =>
        setPatchProgress({
          phase: "shifting",
          phaseLabel: "Shifting In-Place",
          file: e.payload.file,
          done: e.payload.done,
          total: e.payload.total,
          fileIndex: e.payload.fileIndex,
          fileCount: e.payload.fileCount,
          overallDone: e.payload.overallDone,
          overallTotal: e.payload.overallTotal,
          speedMbS: e.payload.speedMbS,
        })
      ),
      listen<string>("close-blocked", (e) => {
        setCloseBlockedMsg(e.payload);
        addLog(e.payload, "warn");
      }),
      listen<UpdateProgressState>("update-progress", (e) => {
        setAppUpdateProgress(e.payload);
      }),
    ];

    return () => {
      clearInterval(timer);
      for (const p of unlisteners) {
        p.then((fn) => fn());
      }
    };
  }, [addLog, refreshSystem]);

  const persistSettings = async (next: AppSettings) => {
    setSettings(next);
    try {
      const saved = await invoke<AppSettings>("save_settings", { settings: next });
      setSettings(saved);
    } catch (err) {
      addLog(`Failed saving settings: ${String(err)}`, "warn");
    }
  };

  const startQrSession = async () => {
    const attemptId = ++loginAttemptRef.current;
    loginModeRef.current = "qr";
    loginActiveRef.current = true;
    setLoginModalOpen(true);
    setLoginMode("qr");
    setLoginLoading(true);
    setQrUrl(null);
    setLoginError(null);
    setAuthCodePrompt(null);
    setBanner(null);
    setLoginStatus("Connecting to Steam network...");
    addLog("Starting Steam Mobile QR session...");
    try {
      const res = await invoke<{ accountName?: string }>("start_steam_qr_login");
      if (attemptId !== loginAttemptRef.current) return;
      if (res?.accountName) {
        loginActiveRef.current = false;
        loginModeRef.current = "qr";
        setSteamAccount(res.accountName);
        setQrUrl(null);
        setLoginStatus(null);
        setLoginError(null);
        setAuthCodePrompt(null);
        setLoginModalOpen(false);
        setLoginMode("qr");
        setBanner({
          level: "success",
          text: `Signed in to Steam as ${res.accountName} (encrypted locally).`,
        });
      }
    } catch (err) {
      if (attemptId !== loginAttemptRef.current) return;
      const msg = String(err);
      if (!msg.toLowerCase().includes("killed") && !msg.toLowerCase().includes("cancelled")) {
        addLog(`Steam login error: ${msg}`, "error");
      } else {
        addLog(`Steam login stopped: ${msg}`, "warn");
      }
      setLoginStatus(null);
      setLoginError(msg);
      setBanner({ level: "error", text: `Steam login failed: ${msg}` });
    } finally {
      if (attemptId === loginAttemptRef.current) {
        loginActiveRef.current = false;
        setLoginLoading(false);
      }
    }
  };

  const handleQrLogin = () => {
    void startQrSession();
  };

  const handleSwitchLoginMode = async (nextMode: SteamLoginMode) => {
    loginAttemptRef.current += 1;
    loginActiveRef.current = false;
    loginModeRef.current = nextMode;
    setQrUrl(null);
    setLoginStatus(null);
    setLoginError(null);
    setAuthCodePrompt(null);
    setLoginLoading(false);
    setLoginMode(nextMode);
    try {
      await invoke("cancel_steam_qr_login");
    } catch {}
    if (nextMode === "qr") {
      void startQrSession();
    }
  };

  const handleCredentialsLogin = async (username: string, password: string) => {
    const attemptId = ++loginAttemptRef.current;
    loginModeRef.current = "credentials";
    loginActiveRef.current = true;
    setLoginLoading(true);
    setLoginError(null);
    setAuthCodePrompt(null);
    setBanner(null);
    setLoginStatus("Connecting to Steam network...");
    addLog("Starting Steam credential sign-in...");
    try {
      const res = await invoke<{ accountName?: string }>("start_steam_credentials_login", {
        username,
        password,
      });
      if (attemptId !== loginAttemptRef.current) return;
      if (res?.accountName) {
        loginActiveRef.current = false;
        loginModeRef.current = "qr";
        setSteamAccount(res.accountName);
        setLoginStatus(null);
        setLoginError(null);
        setAuthCodePrompt(null);
        setLoginModalOpen(false);
        setLoginMode("qr");
        setBanner({
          level: "success",
          text: `Signed in to Steam as ${res.accountName} (encrypted locally).`,
        });
      }
    } catch (err) {
      if (attemptId !== loginAttemptRef.current) return;
      const msg = String(err);
      if (!msg.toLowerCase().includes("killed") && !msg.toLowerCase().includes("cancelled")) {
        addLog(`Steam login error: ${msg}`, "error");
      } else {
        addLog(`Steam login stopped: ${msg}`, "warn");
      }
      setAuthCodePrompt(null);
      setLoginStatus(null);
      setLoginError(msg);
    } finally {
      if (attemptId === loginAttemptRef.current) {
        loginActiveRef.current = false;
        setLoginLoading(false);
      }
    }
  };

  const handleSubmitGuardCode = async (code: string) => {
    setLoginError(null);
    setAuthCodePrompt(null);
    setLoginStatus("Verifying Steam Guard code...");
    try {
      await invoke("submit_steam_guard_code", { code });
    } catch (err) {
      const msg = String(err);
      setLoginError(msg);
      setLoginStatus(null);
      addLog(`Steam Guard code error: ${msg}`, "error");
    }
  };

  const handleCancelQrLogin = async () => {
    loginAttemptRef.current += 1;
    loginActiveRef.current = false;
    loginModeRef.current = "qr";
    setLoginModalOpen(false);
    setLoginMode("qr");
    setLoginLoading(false);
    setQrUrl(null);
    setLoginStatus(null);
    setLoginError(null);
    setAuthCodePrompt(null);
    try {
      await invoke("cancel_steam_qr_login");
    } catch {}
  };

  const handleSignOut = async () => {
    try {
      await invoke("sign_out_steam");
      setSteamAccount(null);
      setDryRun(null);
      setBanner({ level: "success", text: "Signed out and removed saved Steam token." });
      addLog("Signed out of Steam session.");
    } catch (err) {
      addLog(`Sign out error: ${String(err)}`, "error");
    }
  };

  const handleDryRun = async () => {
    if (!selectedGame) return;
    if (!steamAccount) {
      handleQrLogin();
      return;
    }
    setDryRunLoading(true);
    setDryRun(null);
    setBanner(null);
    setDryRunStatus("Fetching Steam depot manifests...");
    addLog(`Analyzing update for ${selectedGame.name} (${selectedGame.app_id})...`);
    try {
      const report = await invoke<PatchDryRunReport>("fetch_update_dry_run", {
        game: selectedGame,
        ramBudgetMb: settings.ram_budget_mb,
      });
      setDryRun(report);
      if (report.files.length === 0) {
        addLog(`${selectedGame.name} is already up to date (Build ${report.new_build_id}).`, "success");
      } else {
        addLog(
          `Dry run ready: download ${formatBytes(report.total_download_compressed)}, PatchForge peak ${formatBytes(
            report.patchforge_peak_extra_disk_bytes
          )} vs Steam ${formatBytes(report.steam_traditional_staging_bytes)}.`,
          "success"
        );
      }
    } catch (err) {
      const msg = String(err);
      setBanner({ level: "error", text: msg });
      addLog(`Dry run error: ${msg}`, "error");
    } finally {
      setDryRunLoading(false);
      setDryRunStatus(null);
    }
  };

  const handleApplyPatch = async () => {
    if (!selectedGame || steamRunning || patching) return;
    if (settings.fast_mode && !confirmTurbo) {
      setConfirmTurbo(true);
      return;
    }
    setConfirmTurbo(false);
    setPatching(true);
    setBanner(null);
    setCloseBlockedMsg(null);
    setPatchProgress(null);
    setPatchStatus(
      settings.fast_mode
        ? "Starting Turbo Mode patch (128 MB I/O, 32x CDN)..."
        : "Starting Crash-Safe WAL patch..."
    );
    addLog(
      `Starting ${settings.fast_mode ? "Turbo Mode" : "Safe WAL"} patch for ${selectedGame.name}...`
    );

    try {
      const msg = await invoke<string>("execute_live_patch", {
        game: selectedGame,
        ramBudgetMb: settings.ram_budget_mb,
        fullVerify: settings.full_verify,
        fastMode: settings.fast_mode,
      });
      addLog(msg, "success");
      setBanner({ level: "success", text: msg });
      setPatchProgress(null);
      setPatchStatus(null);
      setCloseBlockedMsg(null);
      setDryRun(null);
      await refreshSystem();
    } catch (err) {
      const errMsg = String(err);
      setPatchProgress(null);
      setPatchStatus(null);
      const discovery = await invoke<SteamDiscoveryResult>("list_installed_games").catch(() => null);
      const updatedGame = discovery?.games.find((g) => g.acf_path === selectedGame.acf_path);
      const hasWal = updatedGame?.has_pending_wal ?? false;
      const hint = settings.fast_mode
        ? "Turbo Mode aborted: run Steam Verify Integrity if the game fails to launch."
        : hasWal
        ? "Safe WAL preserved — reopen PatchForge and run Pre-Flight + Apply to resume."
        : "No game files were left half-patched (pre-check stopped before writing).";
      addLog(`Patch aborted: ${errMsg} (${hint})`, "error");
      setBanner({ level: "error", text: `${errMsg} — ${hint}` });
      await refreshSystem();
    } finally {
      setPatching(false);
    }
  };

  const handleExportDiagnostics = async () => {
    setExportingLogs(true);
    try {
      const logLines = statusLog
        .slice()
        .reverse()
        .map((e) => `[${e.time}] [${e.level.toUpperCase()}] ${e.message}`);
      const res = await invoke<DiagnosticExportResult>("export_diagnostic_report", {
        game: selectedGame,
        activityLog: logLines,
        lastError: banner?.level === "error" ? banner.text : null,
      });
      addLog(`Saved redacted diagnostic log: ${res.path}`, "success");
      setBanner({
        level: "success",
        text: `Diagnostic report saved to ${res.path} (personal info redacted). Attach that .txt file via "Report Issue" on GitHub or Reddit.`,
      });
    } catch (err) {
      addLog(`Export diagnostics error: ${String(err)}`, "error");
    } finally {
      setExportingLogs(false);
    }
  };

  const handleClearSteamQueue = async () => {
    if (!selectedGame || steamRunning || patching) return;
    addLog(`Clearing Steam update queue for ${selectedGame.name}...`);
    try {
      const msg = await invoke<string>("clear_steam_update_queue", { game: selectedGame });
      addLog(msg, "success");
      setBanner({ level: "success", text: msg });
      await refreshSystem();
    } catch (err) {
      const msg = String(err);
      addLog(`Clear queue error: ${msg}`, "error");
      setBanner({ level: "error", text: msg });
    }
  };

  const handleSyntheticTest = async (sizeMb: number) => {
    setBenchRunning(true);
    setBenchResult(null);
    addLog(`Running ${sizeMb} MB synthetic crash-recovery benchmark...`);
    try {
      const res = await invoke<SyntheticTestResult>("run_benchmark", { sizeMb });
      setBenchResult(res);
      addLog(
        `Self-test passed in ${res.elapsed_ms} ms (${res.throughput_mb_s.toFixed(0)} MB/s): ${
          res.raw_move_chunks
        } -> ${res.coalesced_extents} extents, WAL recovered.`,
        "success"
      );
    } catch (err) {
      addLog(`Self-test error: ${String(err)}`, "error");
    } finally {
      setBenchRunning(false);
    }
  };

  const handleAddLibraryPath = async (rawPath: string) => {
    const folder = rawPath.trim();
    if (!folder) return;
    if (!settings.custom_libraries.some((p) => p.toLowerCase() === folder.toLowerCase())) {
      await persistSettings({
        ...settings,
        custom_libraries: [...settings.custom_libraries, folder],
      });
      await refreshSystem();
      addLog(`Added Steam library: ${folder}`, "success");
    }
  };

  const handleAddLibrary = async () => {
    try {
      const folder = await invoke<string | null>("pick_folder", {
        title: "Select a Steam Library folder (containing steamapps)",
      });
      if (!folder) return;
      await handleAddLibraryPath(folder);
    } catch (err) {
      addLog(`Failed adding library: ${String(err)}`, "error");
    }
  };

  const handleRemoveLibrary = async (path: string) => {
    const next = settings.custom_libraries.filter(
      (p) => p.toLowerCase() !== path.toLowerCase()
    );
    await persistSettings({ ...settings, custom_libraries: next });
    await refreshSystem();
    addLog(`Removed custom library: ${path}`);
  };

  const handleSetCacheDirPath = async (rawPath: string) => {
    const folder = rawPath.trim();
    if (!folder) return;
    await persistSettings({ ...settings, custom_cache_dir: folder });
    await refreshSystem();
    addLog(`Updated chunk cache directory: ${folder}`, "success");
  };

  const handlePickCacheDir = async () => {
    try {
      const folder = await invoke<string | null>("pick_folder", {
        title: "Select Chunk Cache folder (fast SSD recommended)",
      });
      if (!folder) return;
      await handleSetCacheDirPath(folder);
    } catch (err) {
      addLog(`Failed updating cache folder: ${String(err)}`, "error");
    }
  };

  const handleResetCacheDir = async () => {
    await persistSettings({ ...settings, custom_cache_dir: null });
    await refreshSystem();
    addLog("Reset chunk cache directory to default.");
  };

  const handleClearCache = async () => {
    try {
      const freed = await invoke<number>("clear_patch_cache");
      await refreshSystem();
      addLog(`Cleared chunk cache (${formatBytes(freed)} freed).`, "success");
    } catch (err) {
      addLog(`Clear cache error: ${String(err)}`, "error");
    }
  };

  const maxRamSliderMb = Math.min(
    16384,
    Math.max(2048, Math.floor(((systemInfo?.total_ram_mb ?? 16384) * 0.5) / 512) * 512)
  );

  const isLinux = systemInfo?.os === "linux";
  const tokenStorageLabel =
    systemInfo?.token_storage === "secret_service"
      ? "Secret Service Keyring"
      : systemInfo?.token_storage === "file_0600"
      ? "0600 Private File"
      : "Windows DPAPI";

  return (
    <div className="h-screen flex flex-col bg-zinc-950 text-zinc-100 overflow-hidden select-none">
      <HeaderBar
        version={systemInfo?.app_version ?? pkg.version}
        activeView={activeView}
        onChangeView={setActiveView}
        steamRunning={steamRunning}
        steamAccount={steamAccount}
        loginLoading={loginLoading}
        patching={patching}
        scanning={scanning}
        onQrLogin={handleQrLogin}
        onSignOut={handleSignOut}
        onRefresh={refreshSystem}
        availableUpdateVersion={
          updateInfo?.status === "available" ? updateInfo.latestVersion : null
        }
        onOpenUpdate={() => {
          setUpdateDismissed(false);
          setActiveView("settings");
        }}
        tokenStorageLabel={tokenStorageLabel}
      />

      {activeView === "patcher" && (
        <div className="flex-1 flex min-h-0">
          <GameSidebar
            games={games}
            selectedGame={selectedGame}
            patching={patching}
            onSelect={(g) => {
              setSelectedAcfPath(g.acf_path);
              setDryRun(null);
              setConfirmTurbo(false);
              setBanner(null);
            }}
            onOpenSettings={() => setActiveView("settings")}
          />

          <main className="flex-1 overflow-y-auto p-6 min-w-0">
            <div className="max-w-5xl mx-auto space-y-5">
              {closeBlockedMsg && (
                <div
                  role="alert"
                  className="px-4 py-3 rounded-xl bg-rose-500/15 border border-rose-500/45 flex items-center gap-2.5 text-xs font-medium text-rose-200"
                >
                  <AlertTriangle className="w-4 h-4 text-rose-400 shrink-0" />
                  {closeBlockedMsg}
                </div>
              )}

              {updateInfo?.status === "available" && !updateDismissed && (
                <div
                  role="status"
                  className="px-4 py-3 rounded-xl bg-cyan-500/12 border border-cyan-500/40 space-y-2 text-xs text-cyan-100"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <Download className="w-4 h-4 text-cyan-400 shrink-0" />
                      <span>
                        <strong className="text-cyan-200">
                          PatchForge v{updateInfo.latestVersion}
                        </strong>{" "}
                        is available on GitHub (current: v{updateInfo.currentVersion}).
                      </span>
                    </div>
                    {!appUpdating && (
                      <button
                        type="button"
                        onClick={() => setUpdateDismissed(true)}
                        className="text-xs text-zinc-400 hover:text-zinc-200 px-1.5 py-0.5 rounded focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-cyan-400/70 shrink-0"
                      >
                        Dismiss
                      </button>
                    )}
                  </div>
                  <UpdateActions
                    updateInfo={updateInfo}
                    installKind={
                      systemInfo?.install_kind ?? (isLinux ? "linux_package" : "nsis")
                    }
                    os={systemInfo?.os}
                    patching={patching}
                    updating={appUpdating}
                    progress={appUpdateProgress}
                    error={appUpdateError}
                    onAutoUpdate={handleAutoUpdate}
                    onCancelUpdate={handleCancelAppUpdate}
                    onOpenUrl={handleOpenUrl}
                  />
                </div>
              )}

              {banner && (
                <div
                  role="status"
                  className={`px-4 py-3 rounded-xl border flex items-center justify-between gap-3 text-xs font-medium ${
                    banner.level === "error"
                      ? "bg-rose-500/12 border-rose-500/40 text-rose-200"
                      : "bg-emerald-500/12 border-emerald-500/40 text-emerald-200"
                  }`}
                >
                  <div className="flex items-center gap-2.5 min-w-0">
                    {banner.level === "error" ? (
                      <AlertTriangle className="w-4 h-4 text-rose-400 shrink-0" />
                    ) : (
                      <CheckCircle2 className="w-4 h-4 text-emerald-400 shrink-0" />
                    )}
                    <span className="break-words">{banner.text}</span>
                  </div>
                  <div className="flex items-center gap-2 shrink-0">
                    {banner.level === "error" && (
                      <>
                        <button
                          type="button"
                          disabled={exportingLogs}
                          onClick={handleExportDiagnostics}
                          className="flex items-center gap-1 px-2.5 py-1 rounded-md bg-rose-500/20 hover:bg-rose-500/30 border border-rose-500/40 text-rose-100 font-medium transition"
                        >
                          <FileDown className="w-3 h-3" />
                          {exportingLogs ? "Saving..." : "Save Debug Log"}
                        </button>
                        <button
                          type="button"
                          onClick={() => handleOpenUrl(GITHUB_BUG_REPORT_URL)}
                          className="flex items-center gap-1 px-2.5 py-1 rounded-md bg-zinc-900/70 hover:bg-zinc-800 border border-rose-500/35 text-rose-100 font-medium transition"
                        >
                          <ExternalLink className="w-3 h-3" />
                          Report Issue
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      onClick={() => setBanner(null)}
                      className="text-zinc-400 hover:text-zinc-100"
                    >
                      Dismiss
                    </button>
                  </div>
                </div>
              )}

              {systemInfo && !systemInfo.sidecar_found && (
                <div
                  role="alert"
                  className="px-4 py-3 rounded-xl bg-rose-500/15 border border-rose-500/45 flex items-center gap-2.5 text-xs text-rose-200"
                >
                  <AlertTriangle className="w-4 h-4 text-rose-400 shrink-0" />
                  {isLinux
                    ? "SteamSidecar was not found next to PatchForge. Reinstall PatchForge or run scripts/build-linux.sh."
                    : "SteamSidecar.exe was not found next to PatchForge. Reinstall PatchForge or run scripts/build-release.ps1."}
                </div>
              )}

              {!steamAccount && (
                <div className="px-4 py-3 rounded-xl bg-zinc-900 border border-zinc-800 flex flex-wrap items-center justify-between gap-3">
                  <div className="text-xs text-zinc-300">
                    <span className="font-semibold text-zinc-100">Steam sign-in required:</span>{" "}
                    Sign in once with Steam Mobile QR to check depots and fetch patch diffs.
                  </div>
                  <button
                    type="button"
                    onClick={handleQrLogin}
                    disabled={loginLoading || patching}
                    className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-xs font-semibold text-white transition"
                  >
                    <QrCode className="w-3.5 h-3.5" />
                    Sign In with QR
                  </button>
                </div>
              )}

              {/* Selected Game Header & Primary Action Group */}
              <div className="p-5 rounded-2xl bg-zinc-900/65 border border-zinc-800/80 space-y-4">
                <div className="flex flex-wrap items-start justify-between gap-4">
                  <div className="min-w-0 space-y-1">
                    <div className="flex items-center gap-2.5 flex-wrap">
                      <h2 className="text-lg font-semibold text-zinc-100 truncate">
                        {selectedGame ? selectedGame.name : "Select a Steam Game"}
                      </h2>
                      {selectedGame?.has_pending_wal && (
                        <span className="px-2 py-0.5 rounded bg-amber-500/15 border border-amber-500/40 text-amber-300 text-[11px] font-medium">
                          Interrupted WAL Ready to Resume
                        </span>
                      )}
                    </div>

                    {selectedGame && (
                      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-zinc-400">
                        <span className="font-mono truncate max-w-md" title={selectedGame.full_install_path}>
                          {selectedGame.full_install_path}
                        </span>
                        <button
                          type="button"
                          onClick={() =>
                            invoke("open_folder", { path: selectedGame.full_install_path })
                          }
                          className="inline-flex items-center gap-1 text-zinc-400 hover:text-zinc-100 transition"
                          title="Open game folder"
                        >
                          <FolderOpen className="w-3.5 h-3.5" />
                          Open
                        </button>
                        {selectedGame.drive_free_bytes > 0 && (
                          <span className="inline-flex items-center gap-1 font-mono tabular-nums text-zinc-500">
                            <HardDrive className="w-3 h-3" />
                            {formatBytes(selectedGame.drive_free_bytes)} free on game drive
                          </span>
                        )}
                      </div>
                    )}
                  </div>

                  <div className="flex flex-wrap items-center gap-2 shrink-0">
                    <button
                      type="button"
                      onClick={handleDryRun}
                      disabled={!selectedGame || dryRunLoading || patching}
                      className="flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-40 border border-zinc-700 text-xs font-semibold text-zinc-100 transition"
                    >
                      {dryRunLoading ? (
                        <Loader2 className="w-3.5 h-3.5 text-cyan-400 animate-spin" />
                      ) : (
                        <Search className="w-3.5 h-3.5 text-cyan-400" />
                      )}
                      {dryRunLoading ? "Analyzing..." : "Pre-Flight Dry Run"}
                    </button>

                    <button
                      type="button"
                      onClick={handleApplyPatch}
                      disabled={!dryRun || dryRun.files.length === 0 || steamRunning || patching}
                      className={`flex items-center gap-1.5 px-4 py-2 rounded-lg disabled:opacity-40 text-xs font-semibold text-white transition ${
                        settings.fast_mode
                          ? "bg-orange-600 hover:bg-orange-500"
                          : "bg-emerald-600 hover:bg-emerald-500"
                      }`}
                    >
                      {settings.fast_mode ? (
                        <Flame className="w-3.5 h-3.5" />
                      ) : (
                        <Play className="w-3.5 h-3.5" />
                      )}
                      {patching
                        ? "Patching..."
                        : selectedGame?.has_pending_wal
                        ? "Resume Patch"
                        : settings.fast_mode
                        ? "Apply Patch (Turbo)"
                        : "Apply In-Place Patch"}
                    </button>

                    <button
                      type="button"
                      onClick={handleClearSteamQueue}
                      disabled={!selectedGame || steamRunning || patching}
                      title="Close Steam first, then clear Steam's stuck update queue and residual staging files"
                      className="flex items-center gap-1.5 px-3 py-2 rounded-lg bg-zinc-900 hover:bg-zinc-800 disabled:opacity-40 border border-zinc-700 text-zinc-300 text-xs font-medium transition"
                    >
                      <ShieldCheck className="w-3.5 h-3.5 text-amber-400" />
                      Clear Queue
                    </button>
                  </div>
                </div>

                {/* Patch Engine Controls */}
                <div className="grid grid-cols-1 md:grid-cols-3 gap-3 pt-3 border-t border-zinc-800/80">
                  <div className="px-3 py-2 rounded-xl bg-zinc-950/60 border border-zinc-800">
                    <div className="flex items-center justify-between text-xs mb-1.5">
                      <span className="text-zinc-300 flex items-center gap-1.5 font-medium">
                        <Cpu className="w-3.5 h-3.5 text-cyan-400" />
                        RAM Cycle Pool
                      </span>
                      <span className="font-mono text-cyan-300 tabular-nums">
                        {(settings.ram_budget_mb / 1024).toFixed(1)} GB
                      </span>
                    </div>
                    <input
                      type="range"
                      aria-label="RAM Cycle Pool Budget"
                      disabled={patching}
                      min={512}
                      max={maxRamSliderMb}
                      step={512}
                      value={Math.min(settings.ram_budget_mb, maxRamSliderMb)}
                      onChange={(e) =>
                        persistSettings({ ...settings, ram_budget_mb: Number(e.target.value) })
                      }
                      className="w-full accent-emerald-500"
                    />
                  </div>

                  <label className="flex items-center justify-between px-3 py-2 rounded-xl bg-zinc-950/60 border border-zinc-800 cursor-pointer">
                    <div>
                      <div className="text-xs font-medium text-zinc-200">Full SHA-1 Verify</div>
                      <div className="text-[11px] text-zinc-500">Check all chunks after shift</div>
                    </div>
                    <div className="relative shrink-0">
                      <input
                        type="checkbox"
                        disabled={patching}
                        checked={settings.full_verify}
                        onChange={(e) =>
                          persistSettings({ ...settings, full_verify: e.target.checked })
                        }
                        className="sr-only peer"
                      />
                      <div className="w-9 h-5 rounded-full bg-zinc-800 border border-zinc-700 peer-checked:bg-emerald-600 peer-checked:border-emerald-500 peer-focus-visible:ring-2 peer-focus-visible:ring-emerald-400/70 transition-colors" />
                      <div className="w-3.5 h-3.5 rounded-full bg-zinc-300 peer-checked:bg-white absolute top-[3px] left-[3px] peer-checked:translate-x-4 transition-transform pointer-events-none" />
                    </div>
                  </label>

                  <label
                    className={`flex items-center justify-between px-3 py-2 rounded-xl border cursor-pointer transition ${
                      settings.fast_mode
                        ? "bg-orange-500/12 border-orange-500/45"
                        : "bg-zinc-950/60 border-zinc-800"
                    }`}
                  >
                    <div>
                      <div className="text-xs font-semibold text-orange-300 flex items-center gap-1">
                        <Flame className="w-3.5 h-3.5" /> Turbo Mode
                      </div>
                      <div className="text-[11px] text-zinc-400">No WAL · 128 MB I/O · 32x CDN</div>
                    </div>
                    <div className="relative shrink-0">
                      <input
                        type="checkbox"
                        disabled={patching}
                        checked={settings.fast_mode}
                        onChange={(e) => {
                          setConfirmTurbo(false);
                          persistSettings({ ...settings, fast_mode: e.target.checked });
                        }}
                        className="sr-only peer"
                      />
                      <div className="w-9 h-5 rounded-full bg-zinc-800 border border-zinc-700 peer-checked:bg-orange-600 peer-checked:border-orange-500 peer-focus-visible:ring-2 peer-focus-visible:ring-orange-400/70 transition-colors" />
                      <div className="w-3.5 h-3.5 rounded-full bg-zinc-300 peer-checked:bg-white absolute top-[3px] left-[3px] peer-checked:translate-x-4 transition-transform pointer-events-none" />
                    </div>
                  </label>
                </div>

                {confirmTurbo && (
                  <div className="p-3.5 rounded-xl bg-orange-500/12 border border-orange-500/45 flex flex-wrap items-center justify-between gap-3 text-xs text-orange-200">
                    <div>
                      <strong className="text-orange-300">Confirm Turbo Mode:</strong> WAL crash
                      recovery is disabled. If power fails mid-shift, Steam Verify Integrity will be
                      required.
                    </div>
                    <div className="flex items-center gap-2 shrink-0">
                      <button
                        type="button"
                        onClick={() => setConfirmTurbo(false)}
                        className="px-3 py-1.5 rounded-lg bg-zinc-900 border border-zinc-700 text-zinc-300"
                      >
                        Cancel
                      </button>
                      <button
                        type="button"
                        onClick={handleApplyPatch}
                        className="px-3 py-1.5 rounded-lg bg-orange-600 hover:bg-orange-500 font-semibold text-white"
                      >
                        Start Turbo Patch
                      </button>
                    </div>
                  </div>
                )}

                {dryRunLoading && dryRunStatus && (
                  <div className="px-3.5 py-2.5 rounded-xl bg-zinc-950 border border-cyan-500/35 flex items-center gap-2.5 text-xs font-mono text-cyan-300">
                    <Loader2 className="w-4 h-4 animate-spin shrink-0" />
                    <span className="truncate">{dryRunStatus}</span>
                  </div>
                )}

                {(patchProgress || patchStatus) && (
                  <PatchProgressPanel
                    progress={patchProgress}
                    statusText={patchStatus}
                    fastMode={settings.fast_mode}
                    patching={patching}
                  />
                )}

                {dryRun && (
                  <div className="pt-3 border-t border-zinc-800/80">
                    <DryRunPanel report={dryRun} />
                  </div>
                )}
              </div>
            </div>
          </main>
        </div>
      )}

      {activeView === "selftest" && (
        <SelfTestView
          running={benchRunning}
          result={benchResult}
          patching={patching}
          onRun={handleSyntheticTest}
        />
      )}

      {activeView === "settings" && (
        <SettingsView
          settings={settings}
          systemInfo={systemInfo}
          discoveredLibraries={libraries}
          steamAccount={steamAccount}
          patching={patching}
          onAddLibrary={handleAddLibrary}
          onAddLibraryPath={handleAddLibraryPath}
          onRemoveLibrary={handleRemoveLibrary}
          onPickCacheDir={handlePickCacheDir}
          onSetCacheDirPath={handleSetCacheDirPath}
          onResetCacheDir={handleResetCacheDir}
          onUpdateSettings={persistSettings}
          onClearCache={handleClearCache}
          onOpenFolder={(path) => invoke("open_folder", { path })}
          onSignOut={handleSignOut}
          appVersion={systemInfo?.app_version ?? pkg.version}
          updateChecking={updateChecking}
          updateInfo={updateInfo}
          appUpdating={appUpdating}
          appUpdateProgress={appUpdateProgress}
          appUpdateError={appUpdateError}
          onCheckUpdates={() => runUpdateCheck(true)}
          onAutoUpdate={handleAutoUpdate}
          onCancelUpdate={handleCancelAppUpdate}
          onOpenUrl={handleOpenUrl}
        />
      )}

      <ActivityDrawer
        entries={statusLog}
        exporting={exportingLogs}
        onExportDiagnostics={handleExportDiagnostics}
        onReportIssue={() => handleOpenUrl(GITHUB_BUG_REPORT_URL)}
        onClear={() =>
          setStatusLog([
            {
              id: logSeq.current++,
              time: new Date().toLocaleTimeString(),
              level: "info",
              message: "Activity log cleared.",
            },
          ])
        }
      />

      <QrLoginModal
        open={loginModalOpen}
        mode={loginMode}
        qrUrl={qrUrl}
        loginStatus={loginStatus}
        loginError={loginError}
        loading={loginLoading}
        authCodePrompt={authCodePrompt}
        tokenStorageHint={tokenStorageLabel}
        onSwitchMode={handleSwitchLoginMode}
        onRetryQr={handleQrLogin}
        onSubmitCredentials={handleCredentialsLogin}
        onSubmitGuardCode={handleSubmitGuardCode}
        onCancel={handleCancelQrLogin}
      />
    </div>
  );
}
