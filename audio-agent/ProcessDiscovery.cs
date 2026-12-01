using System.Diagnostics;
using System.Runtime.InteropServices;

namespace DisCAM.AudioAgent;

public sealed record AppProcessInfo(int Pid, string Name, string Title);

public sealed record DiscordDetectionResult(bool Found, int RootPid, string ProcessName);

public static class ProcessDiscovery
{
    private const uint TH32CS_SNAPPROCESS = 0x00000002;

    private static readonly HashSet<string> DiscordNames = new(StringComparer.OrdinalIgnoreCase)
    {
        "Discord",
        "DiscordPTB",
        "DiscordCanary",
        "DiscordDevelopment",
        "Vesktop",
        "ArmCord",
        "Legcord"
    };

    private static readonly HashSet<string> IgnoredApps = new(StringComparer.OrdinalIgnoreCase)
    {
        "DisCAM.AudioAgent",
        "TextInputHost",
        "ApplicationFrameHost",
        "SystemSettings",
        "ShellExperienceHost",
        "SearchHost",
        "StartMenuExperienceHost"
    };

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct PROCESSENTRY32W
    {
        public uint dwSize;
        public uint cntUsage;
        public uint th32ProcessID;
        public IntPtr th32DefaultHeapID;
        public uint th32ModuleID;
        public uint cntThreads;
        public uint th32ParentProcessID;
        public int pcPriClassBase;
        public uint dwFlags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string szExeFile;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateToolhelp32Snapshot(uint dwFlags, uint th32ProcessID);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool Process32FirstW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool Process32NextW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr hObject);

    private static Dictionary<int, (int ParentPid, string Name)> SnapshotProcessTree()
    {
        var map = new Dictionary<int, (int ParentPid, string Name)>();
        IntPtr snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if (snap == IntPtr.Zero || snap == new IntPtr(-1))
            return map;

        try
        {
            var entry = new PROCESSENTRY32W { dwSize = (uint)Marshal.SizeOf<PROCESSENTRY32W>() };
            if (Process32FirstW(snap, ref entry))
            {
                do
                {
                    string name = Path.GetFileNameWithoutExtension(entry.szExeFile ?? string.Empty);
                    map[(int)entry.th32ProcessID] = ((int)entry.th32ParentProcessID, name);
                }
                while (Process32NextW(snap, ref entry));
            }
        }
        finally
        {
            CloseHandle(snap);
        }

        return map;
    }

    /// <summary>
    /// Finds the root PID of Discord's Electron process tree so that
    /// PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE excludes ALL Discord child processes
    /// (including AudioService and Voice Engine).
    /// </summary>
    public static DiscordDetectionResult FindDiscordRootProcess()
    {
        var tree = SnapshotProcessTree();
        var discordPids = new List<(int Pid, string Name)>();

        foreach (var kv in tree)
        {
            if (DiscordNames.Contains(kv.Value.Name))
            {
                discordPids.Add((kv.Key, kv.Value.Name));
            }
        }

        if (discordPids.Count == 0)
            return new DiscordDetectionResult(false, 0, string.Empty);

        // Find the top-most ancestor whose executable is also a Discord process
        int bestRootPid = 0;
        string bestName = string.Empty;
        int bestChildCount = -1;

        var rootCandidates = new Dictionary<int, string>();
        foreach (var (pid, name) in discordPids)
        {
            int curr = pid;
            int guard = 0;
            while (guard++ < 32 && tree.TryGetValue(curr, out var info))
            {
                if (tree.TryGetValue(info.ParentPid, out var parentInfo) &&
                    DiscordNames.Contains(parentInfo.Name))
                {
                    curr = info.ParentPid;
                }
                else
                {
                    break;
                }
            }
            rootCandidates[curr] = tree.TryGetValue(curr, out var rootInfo) ? rootInfo.Name : name;
        }

        // If multiple root candidates exist (e.g. updater + app), pick the one with the most Discord descendants
        foreach (var candidate in rootCandidates)
        {
            int count = 0;
            foreach (var (pid, _) in discordPids)
            {
                int curr = pid;
                int guard = 0;
                while (guard++ < 32 && tree.TryGetValue(curr, out var info))
                {
                    if (curr == candidate.Key)
                    {
                        count++;
                        break;
                    }
                    curr = info.ParentPid;
                }
            }

            if (count > bestChildCount)
            {
                bestChildCount = count;
                bestRootPid = candidate.Key;
                bestName = candidate.Value;
            }
        }

        return new DiscordDetectionResult(bestRootPid > 0, bestRootPid, $"{bestName}.exe");
    }

    /// <summary>
    /// Lists open windowed applications & games on Windows, resolved to their root process tree PID
    /// so capturing a specific game/app includes its audio child processes cleanly.
    /// </summary>
    public static List<AppProcessInfo> ListOpenApps()
    {
        var tree = SnapshotProcessTree();
        var seenRoots = new HashSet<int>();
        var result = new List<AppProcessInfo>();
        int selfPid = Environment.ProcessId;

        foreach (var proc in Process.GetProcesses())
        {
            try
            {
                if (proc.Id == selfPid) continue;
                if (proc.MainWindowHandle == IntPtr.Zero) continue;
                string title = proc.MainWindowTitle?.Trim() ?? string.Empty;
                if (string.IsNullOrEmpty(title)) continue;

                string name = proc.ProcessName;
                if (IgnoredApps.Contains(name)) continue;

                // Walk up within the same executable name to find the process tree root
                int rootPid = proc.Id;
                int guard = 0;
                while (guard++ < 16 && tree.TryGetValue(rootPid, out var info))
                {
                    if (tree.TryGetValue(info.ParentPid, out var parentInfo) &&
                        string.Equals(parentInfo.Name, name, StringComparison.OrdinalIgnoreCase))
                    {
                        rootPid = info.ParentPid;
                    }
                    else
                    {
                        break;
                    }
                }

                if (seenRoots.Add(rootPid))
                {
                    if (title.Length > 48) title = title[..45] + "...";
                    result.Add(new AppProcessInfo(rootPid, name, title));
                }
            }
            catch
            {
                // Access denied or process exited
            }
            finally
            {
                proc.Dispose();
            }
        }

        result.Sort((a, b) => string.Compare(a.Name, b.Name, StringComparison.OrdinalIgnoreCase));
        return result;
    }
}
