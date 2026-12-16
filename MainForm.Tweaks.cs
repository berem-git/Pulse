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

    // Where Windows itself shows the setting: a program with arguments, or a ms-settings: address.
    internal static (string File,string Arguments) WindowsPage(string? id)
    {
        static string Sys(string name)=>Path.Combine(Environment.SystemDirectory,name);
        return id switch {
            "animate"=>(Sys("SystemPropertiesPerformance.exe"),""),
            "extensions" or "hidden" or "thispc" or "sync" or "separate" or "merge" or "icons" or "path" or "compact"
                or "checks" or "folders" or "preload" or "navExpand" or "recentFiles" or "frequentFolders"=>(Sys("control.exe"),"folders"),
            "ducking"=>(Sys("control.exe"),"mmsys.cpl,,3"),
            "services"=>(Sys("mmc.exe"),"\""+Sys("services.msc")+"\""),
            "edgeBoost" or "edgeBackground"=>("msedge.exe","edge://settings/system"),
            "adId" or "settings" or "launches" or "languages"=>("ms-settings:privacy-general",""),
            "diagnostics" or "personal" or "privacy" or "feedback" or "errorReports"=>("ms-settings:privacy-feedback",""),
            "speech"=>("ms-settings:privacy-speech",""),
            "start" or "recentDocs"=>("ms-settings:personalization-start",""),
            "webSearch" or "searchArt"=>("ms-settings:search-permissions",""),
            "record" or "capture"=>("ms-settings:gaming-gamedvr",""),
            "game"=>("ms-settings:gaming-gamemode",""),
            "gamepadBar"=>("ms-settings:gaming-gamebar",""),
            "transparent"=>("ms-settings:colors",""),
            "taskview" or "startLeft" or "noCombine" or "seconds"=>("ms-settings:taskbar",""),
            "altTab" or "snapFlyout"=>("ms-settings:multitasking",""),
            "tips" or "welcome" or "setup" or "lockAlerts" or "notification" or "silentApps"=>("ms-settings:notifications",""),
            "lockTips"=>("ms-settings:lockscreen",""),
            "clipboardSync"=>("ms-settings:clipboard",""),
            "restartApps"=>("ms-settings:signinoptions",""),
            "startupDelay"=>("ms-settings:startupapps",""),
            "storageSense"=>("ms-settings:storagepolicies",""),
            "autoplay"=>("ms-settings:autoplay",""),
            "snipping"=>("ms-settings:easeofaccess-keyboard",""),
            "endTask"=>("ms-settings:developers",""),
            "security"=>("ms-settings:windowsdefender",""),
            "updates"=>("ms-settings:windowsupdate",""),
            "delivery"=>("ms-settings:delivery-optimization",""),
            "power"=>("ms-settings:powersleep",""),
            _=>throw new ArgumentException("Неизвестный раздел")
        };
    }

    static void OpenWindowsPage(string? id)
    {
        var (file,arguments)=WindowsPage(id);
        // Addresses and msedge.exe (found through App Paths) need the shell; system programs start directly.
        Process.Start(new ProcessStartInfo(file,arguments){UseShellExecute=!Path.IsPathRooted(file)})?.Dispose();
    }
}
