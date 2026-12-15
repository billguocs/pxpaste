using System;
using System.Diagnostics;
using System.IO;
using System.ComponentModel;
using System.Threading;

// Shared by the per-user MSI and NSIS installers. Never stop a portable copy
// or a different installation merely because it has the same process name.
internal static class ClosePxPaste
{
    static void StopMatching(string target, bool graceful)
    {
        foreach (Process process in Process.GetProcessesByName("pxpaste"))
        using (process)
        {
            try
            {
                if (!String.Equals(process.MainModule.FileName, target, StringComparison.OrdinalIgnoreCase))
                    continue;
                if (graceful && process.CloseMainWindow() && process.WaitForExit(1200))
                    continue;
                if (!process.HasExited)
                    process.Kill();
                process.WaitForExit(1500);
            }
            catch (InvalidOperationException) { } // Exited while being inspected.
            catch (Win32Exception) { } // The file check below decides whether to retry.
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
        if (args.Length != 1 || !String.Equals(Path.GetFileName(args[0]), "pxpaste.exe", StringComparison.OrdinalIgnoreCase))
            return 2;
        string target = Path.GetFullPath(args[0]);
        for (int attempt = 0; attempt < 3; attempt++)
        {
            StopMatching(target, attempt == 0);
            for (int poll = 0; poll < 8; poll++)
            {
                if (Released(target)) return 0;
                Thread.Sleep(150);
            }
        }
        return 1;
    }
}
