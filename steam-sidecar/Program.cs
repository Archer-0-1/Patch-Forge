using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using SteamKit2;
using SteamKit2.Authentication;
using SteamKit2.CDN;

var emitLock = new object();
void Emit(string type, object payload)
{
    var line = JsonSerializer.Serialize(new { type, payload });
    lock (emitLock)
    {
        Console.WriteLine(line);
        Console.Out.Flush();
    }
}

static string AppDataDir()
{
    var customDir = Environment.GetEnvironmentVariable("PATCHFORGE_DATA_DIR");
    var dir = !string.IsNullOrWhiteSpace(customDir)
        ? customDir.Trim()
        : Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "PatchForge");
    Directory.CreateDirectory(dir);
    if (OperatingSystem.IsLinux() || OperatingSystem.IsMacOS())
    {
        try
        {
            File.SetUnixFileMode(dir,
                UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        }
        catch { }
    }
    return dir;
}

static string TokenStoragePreference()
{
    return (Environment.GetEnvironmentVariable("PATCHFORGE_TOKEN_STORAGE") ?? "auto")
        .Trim()
        .ToLowerInvariant();
}

static string TokenFilePath()
{
    return Path.Combine(AppDataDir(), "session.json");
}

static bool IsSecretServiceAvailable()
{
    if (!OperatingSystem.IsLinux())
        return false;

    var dbus = Environment.GetEnvironmentVariable("DBUS_SESSION_BUS_ADDRESS");
    if (string.IsNullOrWhiteSpace(dbus))
        return false;

    try
    {
        var pathVar = Environment.GetEnvironmentVariable("PATH") ?? string.Empty;
        foreach (var part in pathVar.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            if (File.Exists(Path.Combine(part, "secret-tool")))
                return true;
        }
    }
    catch { }
    return false;
}

static bool TryStoreInSecretService(string accountName, string refreshToken)
{
    if (!IsSecretServiceAvailable())
        return false;
    try
    {
        var psi = new ProcessStartInfo("secret-tool")
        {
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
        };
        psi.ArgumentList.Add("store");
        psi.ArgumentList.Add("--label=PatchForge Steam Session");
        psi.ArgumentList.Add("service");
        psi.ArgumentList.Add("patchforge");
        psi.ArgumentList.Add("account");
        psi.ArgumentList.Add(accountName);

        using var proc = Process.Start(psi);
        if (proc == null) return false;
        proc.StandardInput.Write(refreshToken);
        proc.StandardInput.Close();
        proc.WaitForExit(5000);
        return proc.ExitCode == 0;
    }
    catch
    {
        return false;
    }
}

static string? TryLookupInSecretService(string accountName)
{
    if (!IsSecretServiceAvailable())
        return null;
    try
    {
        var psi = new ProcessStartInfo("secret-tool")
        {
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
        };
        psi.ArgumentList.Add("lookup");
        psi.ArgumentList.Add("service");
        psi.ArgumentList.Add("patchforge");
        psi.ArgumentList.Add("account");
        psi.ArgumentList.Add(accountName);

        using var proc = Process.Start(psi);
        if (proc == null) return null;
        string stdout = proc.StandardOutput.ReadToEnd();
        proc.WaitForExit(5000);
        if (proc.ExitCode == 0)
        {
            var trimmed = stdout.Trim();
            return string.IsNullOrEmpty(trimmed) ? null : trimmed;
        }
    }
    catch { }
    return null;
}

static void TryClearSecretService(string accountName)
{
    if (!IsSecretServiceAvailable())
        return;
    try
    {
        var psi = new ProcessStartInfo("secret-tool")
        {
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
        };
        psi.ArgumentList.Add("clear");
        psi.ArgumentList.Add("service");
        psi.ArgumentList.Add("patchforge");
        psi.ArgumentList.Add("account");
        psi.ArgumentList.Add(accountName);

        using var proc = Process.Start(psi);
        proc?.WaitForExit(5000);
    }
    catch { }
}

static async Task WritePrivateTextFileAsync(string path, string content)
{
    var tmp = path + ".tmp";
    if (OperatingSystem.IsLinux() || OperatingSystem.IsMacOS())
    {
        var opts = new FileStreamOptions
        {
            Mode = FileMode.Create,
            Access = FileAccess.Write,
            Share = FileShare.None,
            UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite,
        };
        await using (var fs = new FileStream(tmp, opts))
        await using (var writer = new StreamWriter(fs, new UTF8Encoding(false)))
        {
            await writer.WriteAsync(content);
        }
        File.Move(tmp, path, overwrite: true);
        try
        {
            File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite);
        }
        catch { }
    }
    else
    {
        await File.WriteAllTextAsync(tmp, content, new UTF8Encoding(false));
        File.Move(tmp, path, overwrite: true);
    }
}

static string ProtectToken(string plaintext)
{
    if (!OperatingSystem.IsWindows())
    {
        return Convert.ToBase64String(Encoding.UTF8.GetBytes(plaintext));
    }

    byte[] raw = Encoding.UTF8.GetBytes(plaintext);
    byte[] encrypted = WinDpapi.Protect(raw);
    return Convert.ToBase64String(encrypted);
}

static string UnprotectToken(SessionTokenFile session)
{
    if (string.Equals(session.Storage, "secret_service", StringComparison.OrdinalIgnoreCase))
    {
        var fromKeyring = TryLookupInSecretService(session.AccountName);
        if (!string.IsNullOrEmpty(fromKeyring))
            return fromKeyring;
        throw new InvalidOperationException("Could not read Steam token from Linux Secret Service keyring. Sign in again.");
    }
    if (!string.IsNullOrEmpty(session.ProtectedRefreshToken))
    {
        byte[] blob = Convert.FromBase64String(session.ProtectedRefreshToken);
        if (!OperatingSystem.IsWindows())
        {
            return Encoding.UTF8.GetString(blob);
        }
        return Encoding.UTF8.GetString(WinDpapi.Unprotect(blob));
    }
    if (!string.IsNullOrEmpty(session.RefreshToken))
    {
        return session.RefreshToken;
    }
    throw new InvalidOperationException("Saved session has no refresh token. Sign in with Steam QR again.");
}

static async Task SaveSessionAsync(string accountName, string refreshToken)
{
    SessionTokenFile session;
    var pref = TokenStoragePreference();
    if (OperatingSystem.IsWindows())
    {
        session = new SessionTokenFile(
            AccountName: accountName,
            ProtectedRefreshToken: ProtectToken(refreshToken),
            RefreshToken: null,
            Storage: "dpapi");
    }
    else if (pref == "file" || pref == "file_0600")
    {
        session = new SessionTokenFile(
            AccountName: accountName,
            ProtectedRefreshToken: ProtectToken(refreshToken),
            RefreshToken: null,
            Storage: "file_0600");
    }
    else if (TryStoreInSecretService(accountName, refreshToken))
    {
        session = new SessionTokenFile(
            AccountName: accountName,
            ProtectedRefreshToken: null,
            RefreshToken: null,
            Storage: "secret_service");
    }
    else if (pref == "secret_service")
    {
        throw new InvalidOperationException("PATCHFORGE_TOKEN_STORAGE=secret_service was requested, but Linux Secret Service (DBUS + secret-tool) is unavailable.");
    }
    else
    {
        session = new SessionTokenFile(
            AccountName: accountName,
            ProtectedRefreshToken: ProtectToken(refreshToken),
            RefreshToken: null,
            Storage: "file_0600");
    }

    var json = JsonSerializer.Serialize(session, new JsonSerializerOptions { WriteIndented = true });
    await WritePrivateTextFileAsync(TokenFilePath(), json);
}

static async Task<(SteamClient Client, CallbackManager Manager, SteamUser User, SteamApps Apps, SteamContent Content, Task PumpTask, CancellationTokenSource Cts)> ConnectAsync(
    Action<string>? onStatus = null)
{
    var protocols = new[]
    {
        (Label: "WebSocket+TCP", Proto: ProtocolTypes.WebSocket | ProtocolTypes.Tcp),
        (Label: "TCP", Proto: ProtocolTypes.Tcp),
        (Label: "WebSocket", Proto: ProtocolTypes.WebSocket),
    };

    Exception? lastEx = null;
    for (int i = 0; i < protocols.Length; i++)
    {
        var (label, proto) = protocols[i];
        if (i > 0)
        {
            onStatus?.Invoke($"Retrying Steam connection ({label})...");
        }

        var config = SteamConfiguration.Create(b => b.WithProtocolTypes(proto));
        var steamClient = new SteamClient(config);
        var manager = new CallbackManager(steamClient);
        var steamUser = steamClient.GetHandler<SteamUser>()!;
        var steamApps = steamClient.GetHandler<SteamApps>()!;
        var steamContent = steamClient.GetHandler<SteamContent>()!;

        var connectedTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var cts = new CancellationTokenSource();

        manager.Subscribe<SteamClient.ConnectedCallback>(_ => connectedTcs.TrySetResult(true));
        manager.Subscribe<SteamClient.DisconnectedCallback>(_ =>
        {
            connectedTcs.TrySetException(new Exception("Disconnected from Steam CM."));
        });

        var pumpTask = Task.Run(() =>
        {
            while (!cts.IsCancellationRequested)
            {
                manager.RunWaitCallbacks(TimeSpan.FromMilliseconds(100));
            }
        });

        try
        {
            steamClient.Connect();
            await connectedTcs.Task.WaitAsync(TimeSpan.FromSeconds(15));
            return (steamClient, manager, steamUser, steamApps, steamContent, pumpTask, cts);
        }
        catch (Exception ex)
        {
            lastEx = ex;
            cts.Cancel();
            _ = Task.Run(() => { try { steamClient.Disconnect(); } catch { } });
            try { await pumpTask.WaitAsync(TimeSpan.FromSeconds(2)); } catch { }
            if (i + 1 < protocols.Length)
            {
                await Task.Delay(400 * (i + 1));
            }
        }
    }
    throw new Exception(
        $"Could not connect to Steam network ({lastEx?.Message ?? "timed out"}). Check Windows Firewall, antivirus, or VPN rules for SteamSidecar.");
}

static async Task<T> WithCdnRetryAsync<T>(
    IReadOnlyList<Server> servers,
    Func<Server, CancellationToken, Task<T>> action,
    CancellationToken outerCt = default,
    int startServerIndex = 0,
    int timeoutSeconds = 45)
{
    if (servers.Count == 0)
        throw new Exception("No Steam CDN servers available.");

    Exception? lastEx = null;
    int maxAttempts = Math.Min(Math.Max(servers.Count, 4), 6);
    for (int attempt = 0; attempt < maxAttempts; attempt++)
    {
        var server = servers[(startServerIndex + attempt) % servers.Count];
        using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(outerCt);
        timeoutCts.CancelAfter(TimeSpan.FromSeconds(timeoutSeconds));
        try
        {
            return await action(server, timeoutCts.Token);
        }
        catch (Exception ex) when (attempt + 1 < maxAttempts && !outerCt.IsCancellationRequested)
        {
            lastEx = ex;
            int delayMs = attempt switch { 0 => 300, 1 => 1000, _ => 2000 };
            await Task.Delay(delayMs, outerCt);
        }
    }
    throw lastEx ?? new Exception("Steam CDN request failed after retries.");
}

static List<Server> RankServersForApp(IEnumerable<Server> raw, uint appId)
{
    var list = raw
        .Where(s => !string.IsNullOrEmpty(s.Host)
            && (s.AllowedAppIds.Length == 0 || s.AllowedAppIds.Contains(appId)))
        .OrderBy(s => s.Type == "SteamCache" ? 0 : s.Type == "CDN" ? 1 : 2)
        .ThenBy(s => s.WeightedLoad)
        .ToList();

    if (list.Count == 0)
    {
        list = raw.Where(s => !string.IsNullOrEmpty(s.Host)).OrderBy(s => s.WeightedLoad).ToList();
    }
    return list;
}

static bool VerifyChunkSha1(ReadOnlySpan<byte> data, string expectedHex)
{
    Span<byte> hash = stackalloc byte[20];
    SHA1.HashData(data, hash);
    string actualHex = Convert.ToHexString(hash);
    return string.Equals(actualHex, expectedHex, StringComparison.OrdinalIgnoreCase);
}

if (args.Length == 0)
{
    Emit("error", "Usage: SteamSidecar <login-qr|login-credentials|logout|fetch-plan|download-chunks> ...");
    return 1;
}

var cmd = args[0];

try
{
    if (cmd == "logout")
    {
        var tokenPath = TokenFilePath();
        if (File.Exists(tokenPath))
        {
            try
            {
                var session = JsonSerializer.Deserialize<SessionTokenFile>(await File.ReadAllTextAsync(tokenPath));
                if (session != null && OperatingSystem.IsLinux())
                {
                    TryClearSecretService(session.AccountName);
                }
            }
            catch { }
            try { File.Delete(tokenPath); } catch { }
        }
        Emit("logout_success", new { ok = true });
        return 0;
    }

    if (cmd == "login-credentials")
    {
        var credLine = await Console.In.ReadLineAsync();
        if (string.IsNullOrWhiteSpace(credLine))
        {
            Emit("error", "Missing credentials JSON on stdin.");
            return 1;
        }
        var creds = JsonSerializer.Deserialize<CredentialsInput>(credLine, new JsonSerializerOptions { PropertyNameCaseInsensitive = true })
            ?? throw new Exception("Invalid credentials payload.");
        if (string.IsNullOrWhiteSpace(creds.Username) || string.IsNullOrEmpty(creds.Password))
        {
            Emit("error", "Username and password cannot be empty.");
            return 1;
        }

        Emit("login_status", "Connecting to Steam network...");
        var (steamClient, manager, steamUser, _, _, pumpTask, cts) = await ConnectAsync(msg => Emit("login_status", msg));
        try
        {
            var loggedOnTcs = new TaskCompletionSource<SteamUser.LoggedOnCallback>(TaskCreationOptions.RunContinuationsAsynchronously);
            manager.Subscribe<SteamUser.LoggedOnCallback>(cb => loggedOnTcs.TrySetResult(cb));
            manager.Subscribe<SteamClient.DisconnectedCallback>(_ =>
                loggedOnTcs.TrySetException(new Exception("Disconnected from Steam CM during logon.")));

            Emit("login_status", "Connected to Steam. Verifying credentials...");
            var authSession = await steamClient.Authentication.BeginAuthSessionViaCredentialsAsync(
                new AuthSessionDetails
                {
                    Username = creds.Username.Trim(),
                    Password = creds.Password,
                    DeviceFriendlyName = "PatchForge",
                    IsPersistentSession = true,
                    Authenticator = new StdioAuthenticator(),
                });

            Emit("login_status", "Waiting for Steam authentication / Steam Guard...");
            var pollResult = await authSession.PollingWaitForResultAsync();
            Emit("login_status", $"Approved! Signing in as {pollResult.AccountName}...");

            steamUser.LogOn(new SteamUser.LogOnDetails
            {
                Username = pollResult.AccountName,
                AccessToken = pollResult.RefreshToken,
                ShouldRememberPassword = true,
            });

            var logon = await loggedOnTcs.Task.WaitAsync(TimeSpan.FromSeconds(25));
            if (logon.Result != EResult.OK)
            {
                Emit("error", $"Steam logon failed: {logon.Result}");
                return 1;
            }

            await SaveSessionAsync(pollResult.AccountName, pollResult.RefreshToken);
            Emit("login_status", "Session saved locally.");
            Emit("login_success", new { accountName = pollResult.AccountName });
        }
        finally
        {
            cts.Cancel();
            _ = Task.Run(() => { try { steamClient.Disconnect(); } catch { } });
            try { await pumpTask.WaitAsync(TimeSpan.FromSeconds(2)); } catch { }
        }
        return 0;
    }

    if (cmd == "login-qr")
    {
        Emit("login_status", "Connecting to Steam network...");
        var (steamClient, manager, steamUser, _, _, pumpTask, cts) = await ConnectAsync(msg => Emit("login_status", msg));
        try
        {
            var loggedOnTcs = new TaskCompletionSource<SteamUser.LoggedOnCallback>(TaskCreationOptions.RunContinuationsAsynchronously);
            manager.Subscribe<SteamUser.LoggedOnCallback>(cb => loggedOnTcs.TrySetResult(cb));
            manager.Subscribe<SteamClient.DisconnectedCallback>(_ =>
                loggedOnTcs.TrySetException(new Exception("Disconnected from Steam CM during logon.")));

            Emit("login_status", "Connected to Steam. Requesting QR code...");
            var authSession = await steamClient.Authentication.BeginAuthSessionViaQRAsync(
                new AuthSessionDetails
                {
                    DeviceFriendlyName = "PatchForge Desktop",
                    IsPersistentSession = true,
                });

            authSession.ChallengeURLChanged = () =>
            {
                Emit("qr_url", new { url = authSession.ChallengeURL });
            };
            Emit("qr_url", new { url = authSession.ChallengeURL });
            Emit("login_status", "Waiting for Steam Mobile Guard approval...");

            var pollResult = await authSession.PollingWaitForResultAsync();
            Emit("login_status", $"Approved! Signing in as {pollResult.AccountName}...");

            steamUser.LogOn(new SteamUser.LogOnDetails
            {
                Username = pollResult.AccountName,
                AccessToken = pollResult.RefreshToken,
                ShouldRememberPassword = true,
            });

            var logon = await loggedOnTcs.Task.WaitAsync(TimeSpan.FromSeconds(25));
            if (logon.Result != EResult.OK)
            {
                Emit("error", $"Steam logon failed: {logon.Result}");
                return 1;
            }

            await SaveSessionAsync(pollResult.AccountName, pollResult.RefreshToken);
            Emit("login_status", "Session encrypted and saved locally.");
            Emit("login_success", new { accountName = pollResult.AccountName });
        }
        finally
        {
            cts.Cancel();
            _ = Task.Run(() => { try { steamClient.Disconnect(); } catch { } });
            try { await pumpTask.WaitAsync(TimeSpan.FromSeconds(2)); } catch { }
        }
        return 0;
    }

    if (cmd == "fetch-plan" || cmd == "download-chunks")
    {
        var tokenPath = TokenFilePath();
        if (!File.Exists(tokenPath))
        {
            Emit("error", "Not logged in. Click Steam QR Login first.");
            return 1;
        }

        var session = JsonSerializer.Deserialize<SessionTokenFile>(await File.ReadAllTextAsync(tokenPath))
            ?? throw new Exception("Invalid saved Steam session. Please scan QR again.");
        string refreshToken = UnprotectToken(session);

        // Upgrade legacy plaintext token files transparently to DPAPI
        if (string.IsNullOrEmpty(session.ProtectedRefreshToken) && !string.IsNullOrEmpty(session.RefreshToken))
        {
            await SaveSessionAsync(session.AccountName, refreshToken);
        }

        Emit("login_status", $"Connecting to Steam as {session.AccountName}...");

        SteamUser.LoggedOnCallback? logonResult = null;
        var (steamClient, manager, steamUser, steamApps, steamContent, pumpTask, cts) = await ConnectAsync();

        // Perform logon cleanly on the active connection
        try
        {
            var loggedOnTcs = new TaskCompletionSource<SteamUser.LoggedOnCallback>(TaskCreationOptions.RunContinuationsAsynchronously);
            manager.Subscribe<SteamUser.LoggedOnCallback>(cb => loggedOnTcs.TrySetResult(cb));
            manager.Subscribe<SteamClient.DisconnectedCallback>(_ =>
                loggedOnTcs.TrySetException(new Exception("Disconnected from Steam CM during logon.")));

            steamUser.LogOn(new SteamUser.LogOnDetails
            {
                Username = session.AccountName,
                AccessToken = refreshToken,
                ShouldRememberPassword = true,
            });

            logonResult = await loggedOnTcs.Task.WaitAsync(TimeSpan.FromSeconds(25));
            if (logonResult.Result != EResult.OK)
            {
                Emit("error", $"Saved Steam session expired or rejected ({logonResult.Result}). Please scan QR again.");
                return 1;
            }

            using var cdnClient = new Client(steamClient);
            var rawServers = await steamContent.GetServersForSteamPipe();

            if (cmd == "fetch-plan")
            {
                uint appId = uint.Parse(args[1]);
                var installedDepots = JsonSerializer.Deserialize<Dictionary<uint, string>>(args[2])!;
                string outPath = args[3];
                string branch = args.Length >= 5 && !string.IsNullOrWhiteSpace(args[4]) ? args[4].Trim() : "public";
                var servers = RankServersForApp(rawServers, appId);

                var picsCache = new Dictionary<uint, KeyValue>();
                async Task<KeyValue?> GetAppKvAsync(uint targetAppId)
                {
                    if (picsCache.TryGetValue(targetAppId, out var cached)) return cached;
                    try
                    {
                        var tok = await steamApps.PICSGetAccessTokens(targetAppId, null);
                        var req = new SteamApps.PICSRequest(targetAppId, tok.AppTokens.GetValueOrDefault(targetAppId));
                        var info = await steamApps.PICSGetProductInfo(new[] { req }, Array.Empty<SteamApps.PICSRequest>());
                        var kv = info.Results?.FirstOrDefault()?.Apps.GetValueOrDefault(targetAppId)?.KeyValues;
                        if (kv != null) picsCache[targetAppId] = kv;
                        return kv;
                    }
                    catch { return null; }
                }

                Emit("plan_status", $"Fetching PICS app metadata for AppID {appId} ({branch})...");
                var appKv = await GetAppKvAsync(appId) ?? throw new Exception($"Could not fetch PICS info for app {appId}");
                string newBuildId = appKv["depots"]["branches"][branch]["buildid"].AsString()
                    ?? appKv["depots"]["branches"]["public"]["buildid"].AsString()
                    ?? "0";
                var diffs = new List<object>();

                foreach (var (depotId, oldManifestStr) in installedDepots)
                {
                    uint keyAppId = appId;
                    var depotNode = appKv["depots"][depotId.ToString()];
                    var newManifestStr = depotNode["manifests"][branch]["gid"].AsString()
                        ?? depotNode["manifests"]["public"]["gid"].AsString();

                    if (string.IsNullOrEmpty(newManifestStr))
                    {
                        var fromAppStr = depotNode["depotfromapp"].AsString() ?? depotNode["dlcappid"].AsString();
                        uint dlcAppId = uint.TryParse(fromAppStr, out var parsed) ? parsed : depotId;
                        var dlcKv = await GetAppKvAsync(dlcAppId);
                        if (dlcKv != null)
                        {
                            var dlcDepotNode = dlcKv["depots"][depotId.ToString()];
                            newManifestStr = dlcDepotNode["manifests"][branch]["gid"].AsString()
                                ?? dlcDepotNode["manifests"]["public"]["gid"].AsString();
                            if (!string.IsNullOrEmpty(newManifestStr))
                            {
                                keyAppId = dlcAppId;
                            }
                        }
                    }
                    if (string.IsNullOrEmpty(newManifestStr)) continue;

                    ulong newManifestId = ulong.Parse(newManifestStr);
                    ulong oldManifestId = ulong.Parse(oldManifestStr);
                    if (oldManifestId == newManifestId) continue;

                    var keyRes = await steamApps.GetDepotDecryptionKey(depotId, keyAppId);
                    if (keyRes.Result != EResult.OK && keyAppId != appId)
                    {
                        keyAppId = appId;
                        keyRes = await steamApps.GetDepotDecryptionKey(depotId, appId);
                    }
                    if (keyRes.Result != EResult.OK || keyRes.DepotKey == null)
                    {
                        Emit("plan_status", $"Skipping depot {depotId}: no decryption key ({keyRes.Result}).");
                        continue;
                    }

                    Emit("plan_status", $"Downloading manifest {newManifestId} for depot {depotId}...");
                    ulong newCode;
                    try { newCode = await steamContent.GetManifestRequestCode(depotId, keyAppId, newManifestId, branch); }
                    catch { newCode = await steamContent.GetManifestRequestCode(depotId, appId, newManifestId, "public"); }

                    var newManifest = await WithCdnRetryAsync(
                        servers,
                        (srv, innerCt) => cdnClient.DownloadManifestAsync(depotId, newManifestId, newCode, srv, keyRes.DepotKey).WaitAsync(innerCt));

                    DepotManifest? oldManifest = null;
                    bool oldManifestMissing = false;
                    try
                    {
                        ulong oldCode;
                        try { oldCode = await steamContent.GetManifestRequestCode(depotId, keyAppId, oldManifestId, branch); }
                        catch { oldCode = await steamContent.GetManifestRequestCode(depotId, appId, oldManifestId, "public"); }
                        oldManifest = await WithCdnRetryAsync(
                            servers,
                            (srv, innerCt) => cdnClient.DownloadManifestAsync(depotId, oldManifestId, oldCode, srv, keyRes.DepotKey).WaitAsync(innerCt));
                    }
                    catch
                    {
                        oldManifestMissing = true;
                    }

                    diffs.Add(new
                    {
                        depot_id = depotId,
                        key_app_id = keyAppId,
                        old_manifest_missing = oldManifestMissing,
                        old_manifest = oldManifest == null ? null : MapManifest(depotId, oldManifestStr, oldManifest),
                        new_manifest = MapManifest(depotId, newManifestStr, newManifest),
                    });
                }

                var planBundle = new { app_id = appId, new_build_id = newBuildId, diffs };
                var tmpOut = outPath + ".tmp";
                await File.WriteAllTextAsync(tmpOut, JsonSerializer.Serialize(planBundle));
                File.Move(tmpOut, outPath, overwrite: true);
                Emit("plan_ready", new { outPath, newBuildId });
            }
            else if (cmd == "download-chunks")
            {
                uint appId = uint.Parse(args[1]);
                uint depotId = uint.Parse(args[2]);
                ulong manifestId = ulong.Parse(args[3]);
                var requestedSha1s = new HashSet<string>(
                    JsonSerializer.Deserialize<List<string>>(await File.ReadAllTextAsync(args[4]))!,
                    StringComparer.OrdinalIgnoreCase);
                string outDir = args[5];
                Directory.CreateDirectory(outDir);

                int maxParallel = args.Length >= 7 && int.TryParse(args[6], out var p) ? Math.Clamp(p, 4, 64) : 16;
                uint keyAppId = args.Length >= 8 && uint.TryParse(args[7], out var ka) ? ka : appId;
                string branch = args.Length >= 9 && !string.IsNullOrWhiteSpace(args[8]) ? args[8].Trim() : "public";
                var servers = RankServersForApp(rawServers, appId);

                var keyRes = await steamApps.GetDepotDecryptionKey(depotId, keyAppId);
                if (keyRes.Result != EResult.OK && keyAppId != appId)
                {
                    keyAppId = appId;
                    keyRes = await steamApps.GetDepotDecryptionKey(depotId, appId);
                }
                if (keyRes.Result != EResult.OK && keyAppId != depotId)
                {
                    keyAppId = depotId;
                    keyRes = await steamApps.GetDepotDecryptionKey(depotId, depotId);
                }
                if (keyRes.Result != EResult.OK || keyRes.DepotKey == null)
                {
                    throw new Exception($"Cannot obtain decryption key for depot {depotId} (AppID {keyAppId}): {keyRes.Result}");
                }

                ulong reqCode;
                try { reqCode = await steamContent.GetManifestRequestCode(depotId, keyAppId, manifestId, branch); }
                catch { reqCode = await steamContent.GetManifestRequestCode(depotId, appId, manifestId, "public"); }

                var manifest = await WithCdnRetryAsync(
                    servers,
                    (srv, innerCt) => cdnClient.DownloadManifestAsync(depotId, manifestId, reqCode, srv, keyRes.DepotKey).WaitAsync(innerCt));

                var uniqueChunks = new Dictionary<string, DepotManifest.ChunkData>(StringComparer.OrdinalIgnoreCase);
                foreach (var f in manifest.Files!)
                {
                    foreach (var c in f.Chunks)
                    {
                        var hex = Convert.ToHexString(c.ChunkID!).ToLowerInvariant();
                        if (requestedSha1s.Contains(hex))
                        {
                            uniqueChunks[hex] = c;
                        }
                    }
                }

                if (uniqueChunks.Count < requestedSha1s.Count)
                {
                    throw new Exception(
                        $"Manifest {manifestId} for depot {depotId} was missing {requestedSha1s.Count - uniqueChunks.Count} requested chunk(s). Run Pre-Flight Dry Run again.");
                }

                long downloadedBytes = 0;
                int chunksDone = 0;
                int totalChunks = uniqueChunks.Count;
                long lastEmitMs = 0;
                long totalBytes = uniqueChunks.Values.Sum(c => (long)c.UncompressedLength);
                int workerCursor = 0;
                int primaryPoolSize = Math.Max(1, Math.Min(servers.Count, 4));

                await Parallel.ForEachAsync(
                    uniqueChunks,
                    new ParallelOptions { MaxDegreeOfParallelism = maxParallel },
                    async (kvp, ct) =>
                    {
                        var (hex, chunk) = kvp;
                        var dest = Path.Combine(outDir, $"{hex}.chunk");

                        if (File.Exists(dest))
                        {
                            var fi = new FileInfo(dest);
                            if (fi.Length == chunk.UncompressedLength)
                            {
                                var existing = await File.ReadAllBytesAsync(dest, ct);
                                if (VerifyChunkSha1(existing, hex))
                                {
                                    var cachedDone = Interlocked.Add(ref downloadedBytes, existing.Length);
                                    var cachedChunks = Interlocked.Increment(ref chunksDone);
                                    var nowCached = Environment.TickCount64;
                                    var prevCached = Interlocked.Read(ref lastEmitMs);
                                    if (cachedDone >= totalBytes || nowCached - prevCached >= 120)
                                    {
                                        if (Interlocked.CompareExchange(ref lastEmitMs, nowCached, prevCached) == prevCached || cachedDone >= totalBytes)
                                        {
                                            Emit("download_progress", new { done = cachedDone, total = totalBytes, chunksDone = cachedChunks, chunksTotal = totalChunks });
                                        }
                                    }
                                    return;
                                }
                            }
                            try { File.Delete(dest); } catch { }
                        }

                        var buf = new byte[chunk.UncompressedLength];
                        int startServer = (int)((uint)Interlocked.Increment(ref workerCursor) % (uint)primaryPoolSize);
                        int written = await WithCdnRetryAsync(
                            servers,
                            async (srv, innerCt) =>
                            {
                                int n = await cdnClient.DownloadDepotChunkAsync(depotId, chunk, srv, buf, keyRes.DepotKey).WaitAsync(innerCt);
                                if (n != chunk.UncompressedLength || !VerifyChunkSha1(buf.AsSpan(0, n), hex))
                                {
                                    throw new Exception($"Chunk {hex} failed SHA-1 verification from CDN {srv.Host}");
                                }
                                return n;
                            },
                            ct,
                            startServerIndex: startServer,
                            timeoutSeconds: 20);

                        var tmpDest = dest + ".tmp";
                        await using (var fs = File.Create(tmpDest))
                        {
                            await fs.WriteAsync(buf.AsMemory(0, written), ct);
                        }
                        File.Move(tmpDest, dest, overwrite: true);

                        var done = Interlocked.Add(ref downloadedBytes, written);
                        var cd = Interlocked.Increment(ref chunksDone);
                        var nowMs = Environment.TickCount64;
                        var prev = Interlocked.Read(ref lastEmitMs);
                        if (done >= totalBytes || nowMs - prev >= 120)
                        {
                            if (Interlocked.CompareExchange(ref lastEmitMs, nowMs, prev) == prev || done >= totalBytes)
                            {
                                Emit("download_progress", new { done, total = totalBytes, chunksDone = cd, chunksTotal = totalChunks });
                            }
                        }
                    });

                Emit("download_complete", new { chunks = uniqueChunks.Count, outDir });
            }
        }
        finally
        {
            cts.Cancel();
            try { steamClient.Disconnect(); } catch { }
            try { await pumpTask; } catch { }
        }
    }
    return 0;
}
catch (Exception ex)
{
    Emit("error", ex.Message);
    return 1;
}

static object MapManifest(uint depotId, string manifestId, DepotManifest m)
{
    return new
    {
        depot_id = depotId,
        manifest_id = manifestId,
        files = m.Files!.Select(f => new
        {
            filename = f.FileName.Replace('\\', '/'),
            total_size = f.TotalSize,
            flags = (uint)f.Flags,
            sha1 = Convert.ToHexString(f.FileHash).ToLowerInvariant(),
            link_target = string.IsNullOrEmpty(f.LinkTarget) ? null : f.LinkTarget,
            chunks = f.Chunks.Select(c => new
            {
                sha1 = Convert.ToHexString(c.ChunkID!).ToLowerInvariant(),
                offset = c.Offset,
                uncompressed_len = c.UncompressedLength,
                compressed_len = c.CompressedLength,
            })
        })
    };
}

record SessionTokenFile(string AccountName, string? ProtectedRefreshToken, string? RefreshToken, string? Storage = null);
record CredentialsInput(string Username, string Password);

sealed class StdioAuthenticator : IAuthenticator
{
    private static async Task<string> ReadCodeAsync()
    {
        var line = await Console.In.ReadLineAsync();
        if (string.IsNullOrWhiteSpace(line))
            throw new OperationCanceledException("Steam Guard code input closed.");
        using var doc = JsonDocument.Parse(line);
        if (doc.RootElement.TryGetProperty("code", out var codeEl))
        {
            return (codeEl.GetString() ?? string.Empty).Trim();
        }
        return string.Empty;
    }

    public Task<string> GetDeviceCodeAsync(bool previousCodeWasIncorrect)
    {
        var line = JsonSerializer.Serialize(new
        {
            type = "auth_code_required",
            payload = new { kind = "device", previousIncorrect = previousCodeWasIncorrect },
        });
        Console.WriteLine(line);
        Console.Out.Flush();
        return ReadCodeAsync();
    }

    public Task<string> GetEmailCodeAsync(string email, bool previousCodeWasIncorrect)
    {
        var line = JsonSerializer.Serialize(new
        {
            type = "auth_code_required",
            payload = new { kind = "email", email, previousIncorrect = previousCodeWasIncorrect },
        });
        Console.WriteLine(line);
        Console.Out.Flush();
        return ReadCodeAsync();
    }

    public Task<bool> AcceptDeviceConfirmationAsync()
    {
        var line = JsonSerializer.Serialize(new
        {
            type = "login_status",
            payload = "Approve sign-in in your Steam Mobile app...",
        });
        Console.WriteLine(line);
        Console.Out.Flush();
        return Task.FromResult(true);
    }
}

static class WinDpapi
{
    private const int CryptprotectUiForbidden = 0x1;

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct DataBlob
    {
        public int cbData;
        public IntPtr pbData;
    }

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool CryptProtectData(
        ref DataBlob pDataIn,
        string? szDataDescr,
        IntPtr pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        int dwFlags,
        out DataBlob pDataOut);

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool CryptUnprotectData(
        ref DataBlob pDataIn,
        IntPtr ppszDataDescr,
        IntPtr pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        int dwFlags,
        out DataBlob pDataOut);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LocalFree(IntPtr hMem);

    public static byte[] Protect(byte[] plain)
    {
        var inBlob = new DataBlob { cbData = plain.Length, pbData = Marshal.AllocHGlobal(plain.Length) };
        DataBlob outBlob = default;
        try
        {
            Marshal.Copy(plain, 0, inBlob.pbData, plain.Length);
            if (!CryptProtectData(ref inBlob, "PatchForgeSteamSession", IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, CryptprotectUiForbidden, out outBlob))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            byte[] result = new byte[outBlob.cbData];
            Marshal.Copy(outBlob.pbData, result, 0, outBlob.cbData);
            return result;
        }
        finally
        {
            if (inBlob.pbData != IntPtr.Zero) Marshal.FreeHGlobal(inBlob.pbData);
            if (outBlob.pbData != IntPtr.Zero) LocalFree(outBlob.pbData);
        }
    }

    public static byte[] Unprotect(byte[] cipher)
    {
        var inBlob = new DataBlob { cbData = cipher.Length, pbData = Marshal.AllocHGlobal(cipher.Length) };
        DataBlob outBlob = default;
        try
        {
            Marshal.Copy(cipher, 0, inBlob.pbData, cipher.Length);
            if (!CryptUnprotectData(ref inBlob, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, CryptprotectUiForbidden, out outBlob))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            byte[] result = new byte[outBlob.cbData];
            Marshal.Copy(outBlob.pbData, result, 0, outBlob.cbData);
            return result;
        }
        finally
        {
            if (inBlob.pbData != IntPtr.Zero) Marshal.FreeHGlobal(inBlob.pbData);
            if (outBlob.pbData != IntPtr.Zero) LocalFree(outBlob.pbData);
        }
    }
}
