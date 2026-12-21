import type { UpdateCheckResult } from "../types";

export const GITHUB_RELEASES_API =
  "https://api.github.com/repos/Archer-0-1/Patch-Forge/releases/latest";
export const GITHUB_RELEASES_PAGE =
  "https://github.com/Archer-0-1/Patch-Forge/releases/latest";
export const GITHUB_BUG_REPORT_URL =
  "https://github.com/Archer-0-1/Patch-Forge/issues/new?template=bug_report.yml";

function parseSemver(raw: string): { nums: [number, number, number]; pre: string | null } {
  const trimmed = raw.trim().replace(/^v/i, "");
  const [core, pre] = trimmed.split("-", 2);
  const parts = core.split(".").map((n) => {
    const parsed = Number.parseInt(n, 10);
    return Number.isFinite(parsed) && parsed >= 0 ? parsed : 0;
  });
  return {
    nums: [parts[0] ?? 0, parts[1] ?? 0, parts[2] ?? 0],
    pre: pre && pre.length > 0 ? pre : null,
  };
}

export function compareSemver(a: string, b: string): number {
  const pa = parseSemver(a);
  const pb = parseSemver(b);
  for (let i = 0; i < 3; i++) {
    if (pa.nums[i] !== pb.nums[i]) {
      return pa.nums[i] > pb.nums[i] ? 1 : -1;
    }
  }
  if (pa.pre === pb.pre) return 0;
  if (pa.pre === null) return 1;
  if (pb.pre === null) return -1;
  return pa.pre.localeCompare(pb.pre);
}

interface GitHubAsset {
  name?: string;
  browser_download_url?: string;
  size?: number;
}

function safeGitHubUrl(raw: string | undefined): string | null {
  if (!raw || typeof raw !== "string") return null;
  return raw.startsWith("https://github.com/Archer-0-1/Patch-Forge/") ? raw : null;
}

interface GitHubReleaseResponse {
  tag_name?: string;
  html_url?: string;
  published_at?: string;
  assets?: GitHubAsset[];
}

export async function checkForAppUpdate(currentVersion: string): Promise<UpdateCheckResult> {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 10000);

  try {
    const resp = await fetch(GITHUB_RELEASES_API, {
      method: "GET",
      headers: {
        Accept: "application/vnd.github+json",
      },
      cache: "no-store",
      signal: controller.signal,
    });

    if (!resp.ok) {
      throw new Error(`GitHub API returned HTTP ${resp.status}`);
    }

    const data = (await resp.json()) as GitHubReleaseResponse;
    const rawTag = (data.tag_name ?? "").trim();
    if (!rawTag) {
      throw new Error("Latest GitHub release is missing tag_name.");
    }

    const latestVersion = rawTag.replace(/^v/i, "");
    const releaseUrl = data.html_url?.startsWith("https://github.com/Archer-0-1/Patch-Forge/")
      ? data.html_url
      : GITHUB_RELEASES_PAGE;
    const assets = data.assets ?? [];
    const setupAsset = assets.find((a) =>
      (a.name ?? "").toLowerCase().endsWith("setup.exe")
    );
    const portableAsset = assets.find((a) =>
      (a.name ?? "").toLowerCase().endsWith("-windows-x64-portable.zip")
    );
    const linuxAppImageAsset = assets.find((a) =>
      (a.name ?? "").toLowerCase().endsWith(".appimage")
    );
    const linuxDebAsset = assets.find((a) =>
      (a.name ?? "").toLowerCase().endsWith(".deb")
    );
    const linuxRpmAsset = assets.find((a) =>
      (a.name ?? "").toLowerCase().endsWith(".rpm")
    );
    const linuxPortableAsset = assets.find((a) =>
      (a.name ?? "").toLowerCase().endsWith("-linux-x64-portable.tar.gz")
    );
    const checksumsAsset = assets.find(
      (a) => (a.name ?? "").toLowerCase() === "sha256sums.txt"
    );
    const installerUrl = safeGitHubUrl(setupAsset?.browser_download_url);
    const portableUrl = safeGitHubUrl(portableAsset?.browser_download_url);
    const linuxAppImageUrl = safeGitHubUrl(linuxAppImageAsset?.browser_download_url);
    const linuxDebUrl = safeGitHubUrl(linuxDebAsset?.browser_download_url);
    const linuxRpmUrl = safeGitHubUrl(linuxRpmAsset?.browser_download_url);
    const linuxPortableUrl = safeGitHubUrl(linuxPortableAsset?.browser_download_url);
    const checksumsUrl = safeGitHubUrl(checksumsAsset?.browser_download_url);

    const available = compareSemver(latestVersion, currentVersion) > 0;

    return {
      status: available ? "available" : "up_to_date",
      currentVersion,
      latestVersion,
      releaseUrl,
      installerUrl,
      portableUrl,
      linuxAppImageUrl,
      linuxDebUrl,
      linuxRpmUrl,
      linuxPortableUrl,
      checksumsUrl,
      installerSize: typeof setupAsset?.size === "number" ? setupAsset.size : null,
      portableSize: typeof portableAsset?.size === "number" ? portableAsset.size : null,
      linuxAppImageSize:
        typeof linuxAppImageAsset?.size === "number" ? linuxAppImageAsset.size : null,
      linuxDebSize: typeof linuxDebAsset?.size === "number" ? linuxDebAsset.size : null,
      linuxRpmSize: typeof linuxRpmAsset?.size === "number" ? linuxRpmAsset.size : null,
      linuxPortableSize:
        typeof linuxPortableAsset?.size === "number" ? linuxPortableAsset.size : null,
      publishedAt: data.published_at ?? null,
    };
  } catch (err) {
    const message =
      err instanceof Error && err.name === "AbortError"
        ? "GitHub release check timed out after 10s."
        : String(err);
    return {
      status: "error",
      currentVersion,
      latestVersion: null,
      releaseUrl: GITHUB_RELEASES_PAGE,
      installerUrl: null,
      portableUrl: null,
      checksumsUrl: null,
      installerSize: null,
      portableSize: null,
      publishedAt: null,
      error: message,
    };
  } finally {
    clearTimeout(timeout);
  }
}
