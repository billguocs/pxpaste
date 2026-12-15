using System;
using System.Diagnostics;
using System.IO;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

// Shared by the per-user MSI and NSIS installers. Never stop a portable copy
// or a different installation merely because it has the same process name.
internal static class ClosePxPaste
{
    [DllImport("kernel32.dll")]
    static extern IntPtr OpenProcess(uint access, bool inherit, int pid);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    static extern bool QueryFullProcessImageName(IntPtr handle, uint flags, StringBuilder path, ref int length);

    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr handle);

    static void StopMatching(string target, bool graceful, ref bool allowPrompt)
    {
        foreach (Process process in Process.GetProcessesByName("pxpaste"))
        using (process)
        {
            // Limited query access works even when the old copy runs elevated.
            // Hold this handle across the UAC prompt so its PID cannot be reused.
            IntPtr handle = OpenProcess(0x1000, false, process.Id);
            if (handle == IntPtr.Zero) continue;
            try
            {
                int length = 32768;
                var path = new StringBuilder(length);
                if (!QueryFullProcessImageName(handle, 0, path, ref length) ||
                    !String.Equals(path.ToString(), target, StringComparison.OrdinalIgnoreCase))
                    continue;
                try
                {
                    if (graceful && process.CloseMainWindow() && process.WaitForExit(1200))
                        continue;
                    process.Kill();
                    process.WaitForExit(1500);
                }
                catch (Win32Exception error)
                {
                    if (error.NativeErrorCode != 5 || !allowPrompt) continue;
                    allowPrompt = false;
                    var stop = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "taskkill.exe"),
                        "/F /PID " + process.Id) {
                        UseShellExecute = true, Verb = "runas", WindowStyle = ProcessWindowStyle.Hidden
                    };
                    using (var elevated = Process.Start(stop))
                        if (elevated != null) elevated.WaitForExit(5000);
                }
            }
            catch (InvalidOperationException) { } // Exited while being inspected.
            catch (Win32Exception) { } // The file check below decides whether to retry.
            finally { CloseHandle(handle); }
        }
    }

    static bool Released(string target)
    {
        try
        {
            using (File.Open(target, FileMode.Open, FileAccess.Write, FileShare.None))
                return true;
        }
        catch (FileNotFoundException) { return true; }
        catch (DirectoryNotFoundException) { return true; }
        catch (UnauthorizedAccessException) { return false; }
        catch (IOException) { return false; }
    }

    static int Main(string[] args)
    {
        if (args.Length != 2 || !String.Equals(Path.GetFileName(args[0]), "pxpaste.exe", StringComparison.OrdinalIgnoreCase))
            return 2;
        string target = Path.GetFullPath(args[0]);
        bool allowPrompt = Environment.UserInteractive && (args[1] == "4" || args[1] == "5");
        for (int attempt = 0; attempt < 3; attempt++)
        {
            StopMatching(target, attempt == 0, ref allowPrompt);
            for (int poll = 0; poll < 8; poll++)
            {
                if (Released(target)) return 0;
                Thread.Sleep(150);
            }
        }
        return 1;
    }
}
