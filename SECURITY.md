# Security Policy

## Supported Versions

Security fixes are released on the latest tagged version on `main`:

| Version | Supported |
|---|---|
| `v1.0.3` / latest | Yes |
| `< v1.0.3` | No |

## Reporting a Vulnerability

**Do not** open a public GitHub issue for security vulnerabilities (such as path traversal, DPAPI token handling, update URL validation bypasses, or sidecar/IPC execution issues).

Please report security issues privately using **[GitHub Private Vulnerability Reporting](https://github.com/Archer-0-1/Patch-Forge/security/advisories/new)** on this repository.

## Security Model Overview

- **Credential Isolation:** Steam QR authentication tokens are protected per Windows user account with Windows DPAPI (`CryptProtectData`) and never sent to third-party servers.
- **Safety Boundaries:** Patching is blocked whenever Steam or the target game executable is running, all file targets are validated inside the install directory, and chunk payloads are SHA-1 verified against official Steam manifests.
- **Reproducible CI Releases:** Official binaries and `SHA256SUMS.txt` checksums are built directly on GitHub Actions (`windows-latest`) from this public repository.
