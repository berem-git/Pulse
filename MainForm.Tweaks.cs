using Microsoft.Win32;
using System.Diagnostics;

sealed partial class MainForm
{
    readonly WindowsTweaks tweaks = new(Registry.CurrentUser,Registry.LocalMachine);
    void ShowTweaks(string? id,bool undo)
    {
        string status = "";
        try
        {
            if (id == null) return;
            var row=tweaks.Rows().Single(r=>r.Id==id);
            var prompt=undo ? "Восстановить исходное значение?" : "Применить для текущего пользователя?";
            if (MessageBox.Show(this,$"{row.Title}\n\n{row.Hint}\n\n{prompt}","Pulse · Твики",
                MessageBoxButtons.YesNo,MessageBoxIcon.Question,MessageBoxDefaultButton.Button2)!=DialogResult.Yes) return;
            tweaks.Change(id,undo);
            status=undo?"Исходное значение восстановлено.":"Настройка сохранена. Для некоторых изменений нужен повторный вход в Windows.";
        }
        catch(Exception e){status=e.Message;}
        finally {Send(new {type="tweaks",rows=tweaks.Rows(),status});}
    }

    static void OpenWindowsPage(string? id)
    {
        if (id is "extensions" or "hidden" or "thispc" or "sync" or "animate"
            or "separate" or "merge" or "icons" or "path" or "compact" or "checks" or "folders" or "preload")
        {
            Process.Start(new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,
                id=="animate"?"SystemPropertiesPerformance.exe":"control.exe"),id=="animate"?"":"folders")
                {UseShellExecute=false})?.Dispose();
            return;
        }
        var uri=id switch {
            "adId" or "settings" or "launches"=>"ms-settings:privacy-general",
            "diagnostics" or "personal"=>"ms-settings:privacy-feedback",
            "start"=>"ms-settings:personalization-start",
            "record"=>"ms-settings:gaming-gamedvr",
            "game"=>"ms-settings:gaming-gamemode",
            "transparent"=>"ms-settings:colors",
            "taskview"=>"ms-settings:taskbar",
            "tips" or "welcome" or "setup"=>"ms-settings:notifications",
            "clipboardSync"=>"ms-settings:clipboard",
            "lockAlerts"=>"ms-settings:notifications",
            "restartApps"=>"ms-settings:signinoptions",
            "autoplay"=>"ms-settings:autoplay",
            "snipping"=>"ms-settings:easeofaccess-keyboard",
            "endTask"=>"ms-settings:developers",
            "security"=>"ms-settings:windowsdefender",
            "updates"=>"ms-settings:windowsupdate",
            "privacy"=>"ms-settings:privacy-feedback",
            "delivery"=>"ms-settings:delivery-optimization",
            "power"=>"ms-settings:powersleep",
            "notification"=>"ms-settings:notifications",
            "services"=>null,
            _=>throw new ArgumentException("Неизвестный раздел")
        };
        using var process=Process.Start(uri==null ?
            new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"mmc.exe"))
                {UseShellExecute=false,ArgumentList={Path.Combine(Environment.SystemDirectory,"services.msc")}} :
            new ProcessStartInfo(uri){UseShellExecute=true});
    }
}
