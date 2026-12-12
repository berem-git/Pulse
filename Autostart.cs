using System.Diagnostics;
using System.Security;
using System.Security.Principal;
using System.Text;

/// <summary>
/// Start with Windows through Task Scheduler: the app needs admin, and a Run-key entry would hit UAC at every logon.
/// The task runs at the user's logon with highest privileges, no 3-day time limit, also on battery.
/// </summary>
static class Autostart
{
    const string TaskName = "Pulse", OldTaskName = "RgbFanControl"; // the app was called RgbFanControl before

    public static string TaskXml(string exe, string user)
    {
        string e(string s) => SecurityElement.Escape(s);
        return $"""
            <?xml version="1.0" encoding="UTF-16"?>
            <Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
              <RegistrationInfo><Description>Pulse: кулеры, подсветка, экран водянки</Description></RegistrationInfo>
              <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{e(user)}</UserId></LogonTrigger></Triggers>
              <Principals><Principal id="Author"><UserId>{e(user)}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
              <Settings>
                <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
                <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
                <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
                <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
                <Priority>7</Priority>
              </Settings>
              <Actions Context="Author"><Exec><Command>{e(exe)}</Command><Arguments>--tray</Arguments><WorkingDirectory>{e(Path.GetDirectoryName(exe)!)}</WorkingDirectory></Exec></Actions>
            </Task>
            """;
    }

    /// <summary>Creates (or refreshes, so a moved exe still starts) or deletes the logon task. Needs admin.</summary>
    public static void Set(bool on)
    {
        if (Run($"/Query /TN {OldTaskName}").Code == 0) Schtasks($"/Delete /TN {OldTaskName} /F"); // would start the old exe too
        if (!on)
        {
            if (Enabled()) Schtasks($"/Delete /TN {TaskName} /F");
            return;
        }
        var xml = Path.Combine(Path.GetTempPath(), "Pulse-task.xml");
        File.WriteAllText(xml, TaskXml(Application.ExecutablePath, WindowsIdentity.GetCurrent().Name), Encoding.Unicode);
        try { Schtasks($"/Create /TN {TaskName} /XML \"{xml}\" /F"); }
        finally { File.Delete(xml); }
    }

    public static bool Enabled() => Run($"/Query /TN {TaskName}").Code == 0;

    static void Schtasks(string args)
    {
        var (code, err) = Run(args);
        if (code != 0) throw new Exception("автозапуск: " + (err.Trim() is { Length: > 0 } s ? s : $"schtasks код {code}"));
    }

    static (int Code, string Err) Run(string args)
    {
        using var p = Process.Start(new ProcessStartInfo("schtasks.exe", args)
        {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardError = true, RedirectStandardOutput = true,
        })!;
        var err = p.StandardError.ReadToEnd();
        p.StandardOutput.ReadToEnd();
        p.WaitForExit();
        return (p.ExitCode, err);
    }
}
