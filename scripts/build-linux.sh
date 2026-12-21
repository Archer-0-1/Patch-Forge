#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "[1/5] Publishing self-contained SteamSidecar (.NET 8 linux-x64)..."
PUBLISH_DIR="$ROOT/steam-sidecar/publish-out-linux"
dotnet publish "$ROOT/steam-sidecar/SteamSidecar.csproj" -c Release -r linux-x64 -o "$PUBLISH_DIR"
mkdir -p "$ROOT/src-tauri/binaries"
cp -f "$PUBLISH_DIR/SteamSidecar" "$ROOT/src-tauri/binaries/SteamSidecar-x86_64-unknown-linux-gnu"
chmod +x "$ROOT/src-tauri/binaries/SteamSidecar-x86_64-unknown-linux-gnu"

echo "[2/5] Building headless patchforge-cli & verifying zero GUI library linkage..."
cargo build --release -p patchforge-cli
if ldd "$ROOT/target/release/patchforge-cli" | grep -Eqi 'libgtk|libwebkit|libX11|libwayland'; then
    echo "ERROR: patchforge-cli unexpectedly linked a GUI library:" >&2
    ldd "$ROOT/target/release/patchforge-cli" >&2
    exit 1
fi
cp -f "$ROOT/target/release/patchforge-cli" "$ROOT/src-tauri/binaries/patchforge-cli-x86_64-unknown-linux-gnu"
chmod +x "$ROOT/src-tauri/binaries/patchforge-cli-x86_64-unknown-linux-gnu"

echo "[3/5] Running Rust workspace test suite..."
cargo test --workspace

echo "[4/5] Installing npm dependencies & building frontend..."
if [ ! -d "$ROOT/node_modules" ]; then
    npm ci
fi
npm run build

echo "[5/5] Building Tauri Linux packages (deb, rpm, AppImage)..."
APPIMAGE_EXTRACT_AND_RUN=1 npx tauri build --bundles deb,rpm,appimage

echo "Linux build complete:"
echo "  CLI     : $ROOT/target/release/patchforge-cli"
echo "  GUI     : $ROOT/target/release/patchforge"
echo "  Bundles : $ROOT/target/release/bundle/{deb,rpm,appimage}"
