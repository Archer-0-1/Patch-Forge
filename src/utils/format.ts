export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes)) return "0 B";
  const sign = bytes < 0 ? "-" : "";
  const abs = Math.abs(bytes);
  if (abs === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(abs) / Math.log(1024)));
  const value = abs / Math.pow(1024, i);
  return `${sign}${value.toFixed(i >= 2 ? 2 : 0)} ${units[i]}`;
}

export function formatSignedBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes === 0) return "0 B";
  return bytes > 0 ? `+${formatBytes(bytes)}` : formatBytes(bytes);
}

export function formatSpeed(mbPerSec: number | null | undefined): string {
  if (mbPerSec == null || !Number.isFinite(mbPerSec) || mbPerSec <= 0) return "—";
  if (mbPerSec >= 1024) return `${(mbPerSec / 1024).toFixed(2)} GB/s`;
  return `${mbPerSec.toFixed(mbPerSec >= 100 ? 0 : 1)} MB/s`;
}

export function formatEta(done: number, total: number, speedMbS?: number): string {
  if (!speedMbS || speedMbS <= 0 || total <= done) return "—";
  const remainingMb = (total - done) / (1024 * 1024);
  const secs = Math.max(1, Math.round(remainingMb / speedMbS));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  const remS = secs % 60;
  if (mins < 60) return `${mins}m ${remS}s`;
  const hrs = Math.floor(mins / 60);
  return `${hrs}h ${mins % 60}m`;
}
