using System.Collections.Concurrent;
using System.Net;
using System.Net.WebSockets;
using System.Runtime.Versioning;
using System.Text;
using System.Text.Json;

namespace DisCAM.AudioAgent;

[SupportedOSPlatform("windows")]
internal sealed class ClientSession
{
    public WebSocket Socket { get; }
    public SemaphoreSlim SendLock { get; } = new(1, 1);

    public ClientSession(WebSocket socket)
    {
        Socket = socket;
    }

    public async Task SendJsonAsync(object payload, CancellationToken ct = default)
    {
        if (Socket.State != WebSocketState.Open) return;
        byte[] bytes = JsonSerializer.SerializeToUtf8Bytes(payload, Program.JsonOpts);
        await SendLock.WaitAsync(ct);
        try
        {
            if (Socket.State == WebSocketState.Open)
            {
                await Socket.SendAsync(bytes, WebSocketMessageType.Text, true, ct);
            }
        }
        catch { }
        finally
        {
            SendLock.Release();
        }
    }

    public void TrySendPcm(byte[] buffer, int count)
    {
        if (Socket.State != WebSocketState.Open) return;
        if (!SendLock.Wait(0)) return; // Drop frame instead of queuing stale latency if socket is busy

        // Copy only the active slice for async send
        byte[] packet = new byte[count];
        Buffer.BlockCopy(buffer, 0, packet, 0, count);

        _ = Task.Run(async () =>
        {
            try
            {
                if (Socket.State == WebSocketState.Open)
                {
                    await Socket.SendAsync(packet, WebSocketMessageType.Binary, true, CancellationToken.None);
                }
            }
            catch { }
            finally
            {
                SendLock.Release();
            }
        });
    }
}

[SupportedOSPlatform("windows")]
public static class Program
{
    private const int AgentPort = 47821;
    internal static readonly JsonSerializerOptions JsonOpts = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase
    };

    private static readonly ConcurrentDictionary<Guid, ClientSession> Clients = new();
    private static readonly WasapiProcessLoopback Loopback = new();
    private static readonly object StateLock = new();

    private static string _activeMode = "exclude-discord"; // exclude-discord | include-process | system
    private static int _requestedTargetPid = 0;
    private static bool _capturingRequested = false;
    private static DiscordDetectionResult _lastDiscord = new(false, 0, string.Empty);

    public static async Task<int> Main(string[] args)
    {
        // Built-in self-test flag so we can verify WASAPI Process Loopback works cleanly on this Windows PC
        if (args.Contains("--self-test"))
        {
            return RunSelfTest();
        }

        Console.OutputEncoding = Encoding.UTF8;
        Console.WriteLine("==================================================");
        Console.WriteLine("  DisCAM Audio Agent — Filtro WASAPI para Discord");
        Console.WriteLine("==================================================");

        _lastDiscord = ProcessDiscovery.FindDiscordRootProcess();
        Console.WriteLine(_lastDiscord.Found
            ? $"  [OK] {_lastDiscord.ProcessName} detectado (Root PID {_lastDiscord.RootPid}) — pronto para ignorar!"
            : "  [INFO] Discord não está aberto agora (será detectado automaticamente quando abrir).");

        using var listener = new HttpListener();
        listener.Prefixes.Add($"http://127.0.0.1:{AgentPort}/");
        listener.Prefixes.Add($"http://localhost:{AgentPort}/");

        try
        {
            listener.Start();
        }
        catch (Exception ex)
        {
            Console.WriteLine($"  [ERRO] Não foi possível abrir a porta {AgentPort}: {ex.Message}");
            return 1;
        }

        Console.WriteLine($"  [OK] Escutando em ws://127.0.0.1:{AgentPort}/ws");
        Console.WriteLine("  Deixe esta janela aberta enquanto compartilha tela no DisCAM.\n");

        using var cts = new CancellationTokenSource();
        Console.CancelKeyPress += (_, e) =>
        {
            e.Cancel = true;
            cts.Cancel();
        };

        // Background watcher: detects if Discord opens, closes, or restarts and hot-switches loopback!
        _ = Task.Run(() => DiscordMonitorLoopAsync(cts.Token));

        try
        {
            while (!cts.Token.IsCancellationRequested)
            {
                var ctx = await listener.GetContextAsync().WaitAsync(cts.Token);
                _ = Task.Run(() => HandleHttpContextAsync(ctx, cts.Token));
            }
        }
        catch (OperationCanceledException) { }
        finally
        {
            Loopback.Dispose();
        }

        return 0;
    }

    private static int RunSelfTest()
    {
        try
        {
            var discord = ProcessDiscovery.FindDiscordRootProcess();
            var apps = ProcessDiscovery.ListOpenApps();
            Console.WriteLine($"Discord detected: {discord.Found} (Name={discord.ProcessName}, RootPid={discord.RootPid})");
            Console.WriteLine($"Open apps count: {apps.Count}");

            int testPid = discord.Found ? discord.RootPid : Environment.ProcessId;
            int packets = 0;
            int totalBytes = 0;

            using var testLoopback = new WasapiProcessLoopback();
            testLoopback.Start(
                testPid,
                LoopbackMode.ExcludeTargetProcessTree,
                (_, count) =>
                {
                    Interlocked.Increment(ref packets);
                    Interlocked.Add(ref totalBytes, count);
                },
                err => Console.WriteLine($"Loopback error: {err}"));

            Thread.Sleep(350);
            testLoopback.Stop();
            Console.WriteLine($"WASAPI Process Loopback self-test OK! TargetPID={testPid}, packets={packets}, bytes={totalBytes}");
            return 0;
        }
        catch (Exception ex)
        {
            Console.WriteLine($"SELF-TEST FAILED: {ex}");
            return 1;
        }
    }

    private static async Task HandleHttpContextAsync(HttpListenerContext ctx, CancellationToken ct)
    {
        // Support CORS + Private Network Access from HTTPS sites (e.g. Cloudflare Tunnel)
        ctx.Response.Headers.Add("Access-Control-Allow-Origin", "*");
        ctx.Response.Headers.Add("Access-Control-Allow-Methods", "GET, OPTIONS");
        ctx.Response.Headers.Add("Access-Control-Allow-Headers", "*");
        ctx.Response.Headers.Add("Access-Control-Allow-Private-Network", "true");

        if (ctx.Request.HttpMethod == "OPTIONS")
        {
            ctx.Response.StatusCode = 204;
            ctx.Response.Close();
            return;
        }

        string path = ctx.Request.Url?.AbsolutePath ?? "/";

        if (path == "/health")
        {
            var discord = ProcessDiscovery.FindDiscordRootProcess();
            byte[] json = JsonSerializer.SerializeToUtf8Bytes(new
            {
                ok = true,
                capturing = Loopback.IsRunning,
                mode = _activeMode,
                discordDetected = discord.Found,
                discordProcessName = discord.ProcessName,
                discordPid = discord.RootPid
            }, JsonOpts);
            ctx.Response.ContentType = "application/json; charset=utf-8";
            ctx.Response.ContentLength64 = json.Length;
            await ctx.Response.OutputStream.WriteAsync(json, ct);
            ctx.Response.Close();
            return;
        }

        if (path == "/ws" && ctx.Request.IsWebSocketRequest)
        {
            HttpListenerWebSocketContext wsCtx;
            try
            {
                wsCtx = await ctx.AcceptWebSocketAsync(null);
            }
            catch
            {
                ctx.Response.StatusCode = 500;
                ctx.Response.Close();
                return;
            }

            var clientId = Guid.NewGuid();
            var session = new ClientSession(wsCtx.WebSocket);
            Clients[clientId] = session;
            Console.WriteLine($"  [+] Navegador conectado ({Clients.Count} ativo(s))");

            await SendStatusToAsync(session, ct);
            await ReceiveLoopAsync(clientId, session, ct);
            return;
        }

        ctx.Response.StatusCode = 404;
        ctx.Response.Close();
    }

    private static async Task ReceiveLoopAsync(Guid clientId, ClientSession session, CancellationToken ct)
    {
        byte[] recvBuf = new byte[16 * 1024];

        try
        {
            while (session.Socket.State == WebSocketState.Open && !ct.IsCancellationRequested)
            {
                var result = await session.Socket.ReceiveAsync(recvBuf, ct);
                if (result.MessageType == WebSocketMessageType.Close)
                {
                    break;
                }
                if (result.MessageType != WebSocketMessageType.Text)
                {
                    continue;
                }

                string text = Encoding.UTF8.GetString(recvBuf, 0, result.Count);
                await HandleCommandAsync(session, text, ct);
            }
        }
        catch { }
        finally
        {
            Clients.TryRemove(clientId, out _);
            try { session.Socket.Dispose(); } catch { }
            Console.WriteLine($"  [-] Navegador desconectado ({Clients.Count} ativo(s))");

            if (Clients.IsEmpty)
            {
                lock (StateLock)
                {
                    _capturingRequested = false;
                    Loopback.Stop();
                }
                Console.WriteLine("  [IDLE] Captura WASAPI pausada (nenhum navegador conectado).");
            }
        }
    }

    private static async Task HandleCommandAsync(ClientSession session, string json, CancellationToken ct)
    {
        try
        {
            using var doc = JsonDocument.Parse(json);
            var root = doc.RootElement;
            string type = root.TryGetProperty("type", out var t) ? (t.GetString() ?? "") : "";

            switch (type)
            {
                case "list-apps":
                {
                    _lastDiscord = ProcessDiscovery.FindDiscordRootProcess();
                    var apps = ProcessDiscovery.ListOpenApps();
                    await session.SendJsonAsync(new
                    {
                        type = "apps",
                        discordDetected = _lastDiscord.Found,
                        discordProcessName = _lastDiscord.ProcessName,
                        discordPid = _lastDiscord.RootPid,
                        apps
                    }, ct);
                    break;
                }

                case "start":
                {
                    string mode = root.TryGetProperty("mode", out var m)
                        ? (m.GetString() ?? "exclude-discord")
                        : "exclude-discord";
                    int targetPid = root.TryGetProperty("targetPid", out var p) && p.TryGetInt32(out int pidVal)
                        ? pidVal
                        : 0;

                    string? err = StartOrRestartCapture(mode, targetPid);
                    await BroadcastStatusAsync(err);
                    break;
                }

                case "stop":
                {
                    lock (StateLock)
                    {
                        _capturingRequested = false;
                        Loopback.Stop();
                    }
                    Console.WriteLine("  [STOP] Captura de áudio interrompida pelo navegador.");
                    await BroadcastStatusAsync();
                    break;
                }
            }
        }
        catch (Exception ex)
        {
            await session.SendJsonAsync(new { type = "status", error = ex.Message }, ct);
        }
    }

    private static string? StartOrRestartCapture(string mode, int requestedPid)
    {
        lock (StateLock)
        {
            _activeMode = mode;
            _requestedTargetPid = requestedPid;
            _capturingRequested = true;
            _lastDiscord = ProcessDiscovery.FindDiscordRootProcess();

            int targetPid;
            LoopbackMode loopbackMode;
            string logLabel;

            if (mode == "include-process")
            {
                if (requestedPid <= 0)
                {
                    Loopback.Stop();
                    return "Selecione um aplicativo ou jogo na lista primeiro.";
                }
                targetPid = requestedPid;
                loopbackMode = LoopbackMode.IncludeTargetProcessTree;
                logLabel = $"Apenas PID {targetPid} (Discord excluído automaticamente)";
            }
            else if (mode == "system")
            {
                // Excluding our own silent agent PID captures full Windows system audio cleanly
                targetPid = Environment.ProcessId;
                loopbackMode = LoopbackMode.ExcludeTargetProcessTree;
                logLabel = "Áudio completo do sistema";
            }
            else
            {
                // Default: exclude-discord
                if (_lastDiscord.Found)
                {
                    targetPid = _lastDiscord.RootPid;
                    loopbackMode = LoopbackMode.ExcludeTargetProcessTree;
                    logLabel = $"Sistema EXCLUINDO {_lastDiscord.ProcessName} (Root PID {targetPid})";
                }
                else
                {
                    // Discord is not open yet: capture system audio (excluding our silent agent)
                    // Monitor loop will auto-switch as soon as Discord starts!
                    targetPid = Environment.ProcessId;
                    loopbackMode = LoopbackMode.ExcludeTargetProcessTree;
                    logLabel = "Sistema (aguardando Discord abrir para excluir)";
                }
            }

            try
            {
                Loopback.Start(
                    targetPid,
                    loopbackMode,
                    OnPcmAudioPacket,
                    err => Console.WriteLine($"  [WARN] WASAPI: {err}"));

                Console.WriteLine($"  [LIVE] Captura iniciada: {logLabel}");
                return null;
            }
            catch (Exception ex)
            {
                Console.WriteLine($"  [ERRO] Falha ao iniciar WASAPI: {ex.Message}");
                return ex.Message;
            }
        }
    }

    private static long _lastMeterLogTicks = 0;
    private static int _peakSample = 0;

    private static void OnPcmAudioPacket(byte[] buffer, int count)
    {
        // Track peak amplitude across 16-bit signed stereo samples for live console diagnostics
        int localPeak = 0;
        for (int i = 0; i + 1 < count; i += 2)
        {
            short sample = (short)(buffer[i] | (buffer[i + 1] << 8));
            int abs = sample == short.MinValue ? 32768 : Math.Abs((int)sample);
            if (abs > localPeak) localPeak = abs;
        }
        if (localPeak > _peakSample) _peakSample = localPeak;

        long now = Environment.TickCount64;
        if (now - _lastMeterLogTicks >= 4000)
        {
            _lastMeterLogTicks = now;
            int pct = (int)Math.Min(100, Math.Round((_peakSample / 32768.0) * 100.0));
            _peakSample = 0;
            Console.WriteLine(pct > 0
                ? $"  [AUDIO] Capturando som limpo do PC (volume pico: {pct}%)"
                : "  [AUDIO] Capturando (0% - nenhum som tocando fora do Discord no momento)");
        }

        foreach (var kv in Clients)
        {
            kv.Value.TrySendPcm(buffer, count);
        }
    }

    private static async Task DiscordMonitorLoopAsync(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            try
            {
                await Task.Delay(2500, ct);
                var current = ProcessDiscovery.FindDiscordRootProcess();
                bool changed = current.Found != _lastDiscord.Found || current.RootPid != _lastDiscord.RootPid;

                if (changed)
                {
                    _lastDiscord = current;
                    Console.WriteLine(current.Found
                        ? $"  [DISCORD] {current.ProcessName} detectado (Root PID {current.RootPid})"
                        : "  [DISCORD] Discord fechado.");

                    // Hot-restart WASAPI loopback if user is actively streaming in exclude-discord mode!
                    string? err = null;
                    if (_capturingRequested && _activeMode == "exclude-discord")
                    {
                        err = StartOrRestartCapture("exclude-discord", 0);
                    }
                    await BroadcastStatusAsync(err);
                }
            }
            catch (OperationCanceledException) { break; }
            catch { }
        }
    }

    private static object BuildStatusPayload(string? error = null)
    {
        return new
        {
            type = "status",
            capturing = Loopback.IsRunning,
            mode = _activeMode,
            targetPid = _requestedTargetPid,
            discordDetected = _lastDiscord.Found,
            discordProcessName = _lastDiscord.ProcessName,
            discordPid = _lastDiscord.RootPid,
            error = error ?? string.Empty
        };
    }

    private static Task SendStatusToAsync(ClientSession session, CancellationToken ct)
    {
        return session.SendJsonAsync(BuildStatusPayload(), ct);
    }

    private static async Task BroadcastStatusAsync(string? error = null)
    {
        var payload = BuildStatusPayload(error);
        foreach (var kv in Clients)
        {
            await kv.Value.SendJsonAsync(payload);
        }
    }
}
