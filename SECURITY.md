# Security Policy

## Supported Versions

Security fixes are released on the latest tagged version on `main`:

| Version | Supported |
|---|---|
| `v1.1.0` / latest | Yes |
| `< v1.1.0` | No |

## Reporting a Vulnerability

**Do not** open a public GitHub issue for security vulnerabilities (such as path traversal, token handling, update URL validation bypasses, or sidecar/IPC execution issues).

Please report security issues privately using **[GitHub Private Vulnerability Reporting](https://github.com/Archer-0-1/Patch-Forge/security/advisories/new)** on this repository.

## Security Model Overview

- **Credential Isolation:** Steam refresh tokens are protected per user with Windows DPAPI (`CryptProtectData`) on Windows, or FreeDesktop Secret Service (`secret-tool`, falling back to a `0600` file inside a `0700` directory on headless systems) on Linux. Passwords are never saved and nothing is sent to third-party servers.
- **Safety Boundaries:** Patching is blocked whenever Steam or the target game executable (including native and Proton/Wine processes) is running; all file, symlink, and archive extraction targets (including Tar-Slip/link checks in the Linux updater) are validated strictly inside their target directories; and chunk payloads are SHA-1 verified against official Steam manifests.
- **Reproducible CI Releases:** Official binaries and unified `SHA256SUMS.txt` checksums are built directly on GitHub Actions (`windows-latest` and `ubuntu-22.04`) from this public repository.
