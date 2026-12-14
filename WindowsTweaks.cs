using Microsoft.Win32;

// Only known per-user DWORD settings. The web view never supplies a path, value or command.
sealed class WindowsTweaks(RegistryKey user, RegistryKey machine)
{
    const string Backup = @"Software\Pulse\TweaksV1";
    const string Win = @"Software\Microsoft\Windows\CurrentVersion\";
    const string Explorer = Win + @"Explorer\Advanced";
    const string Content = Win + "ContentDeliveryManager";
    const string Privacy = @"Software\Policies\Microsoft\Windows\DataCollection";
    const string Ads = "Реклама и рекомендации";
    const string Private = "Конфиденциальность";
    const string Desktop = "Рабочий стол и панель задач";
    const string Files = "Проводник";
    const string Startup = "Вход в Windows и устройства";
    const string Games = "Игры и фоновые задачи";

    record Option(string Id, string Group, string Title, string Hint, string Path, string Name, int Target = 0);
    static readonly Option[] Options = [
        new("diagnostics",Private,"Только обязательные данные диагностики","Ограничивает телеметрию Windows для вашего профиля. Переключатель дополнительных данных в параметрах станет недоступен до отката.",Privacy,"AllowTelemetry",1),
        new("adId",Private,"Отключить рекламный идентификатор","Приложения не смогут использовать этот идентификатор для подбора рекламы.",Win+"AdvertisingInfo","Enabled"),
        new("personal",Private,"Отключить персональные предложения","Запрещает использовать диагностические данные для рекомендаций Windows.",Win+"Privacy","TailoredExperiencesWithDiagnosticDataEnabled"),
        new("launches",Private,"Не отслеживать запуски приложений","Список часто используемых программ в меню «Пуск» станет менее персональным.",Explorer,"Start_TrackProgs"),
        new("clipboardSync",Private,"Отключить синхронизацию буфера обмена","Скопированный текст останется на этом ПК. Локальная история Win + V продолжит работать, если она включена.",@"Software\Microsoft\Clipboard","EnableCloudClipboard"),
        new("lockAlerts",Private,"Скрыть уведомления на экране блокировки","Скрывает обычные уведомления до входа в Windows. Для звонков и напоминаний действует отдельная настройка.",Win+@"Notifications\Settings","NOC_GLOBAL_SETTING_ALLOW_TOASTS_ABOVE_LOCK"),
        new("tips",Ads,"Убрать советы Windows","Скрывает подсказки по использованию системы.",Content,"SubscribedContent-338389Enabled"),
        new("welcome",Ads,"Пропустить приветствие после обновлений","Скрывает экран с обзором новых возможностей.",Content,"SubscribedContent-310093Enabled"),
        new("settings",Ads,"Скрыть предложения в параметрах","Убирает часть рекомендаций в приложении «Параметры».",Content,"SubscribedContent-338393Enabled"),
        new("setup",Ads,"Убрать напоминания о завершении настройки","Скрывает приглашения подключить дополнительные сервисы Microsoft.",Win+@"UserProfileEngagement","ScoobeSystemSettingEnabled"),
        new("sync",Ads,"Убрать предложения в Проводнике","Скрывает уведомления поставщиков синхронизации, включая полезные сообщения OneDrive.",Explorer,"ShowSyncProviderNotifications"),
        new("start",Ads,"Скрыть советы в меню «Пуск»","Убирает рекомендации приложений и подсказки в поддерживаемых версиях Windows 11.",Explorer,"Start_IrisRecommendations"),
        new("restartApps",Startup,"Не открывать приложения заново после входа","Windows не будет автоматически восстанавливать приложения, поддерживающие перезапуск. Список автозагрузки не изменится.",@"Software\Microsoft\Windows NT\CurrentVersion\Winlogon","RestartApps"),
        new("autoplay",Startup,"Отключить автовоспроизведение носителей","При подключении флешки или карты памяти Windows не предложит действие. Открыть устройство можно в Проводнике.",Win+@"Explorer\AutoplayHandlers","DisableAutoplay",1),
        new("preload",Startup,"Не загружать Проводник заранее","Сокращает фоновую работу при входе. Первое окно Проводника может открываться дольше.",Explorer,"ShouldPrelaunchFileExplorer"),
        new("record",Games,"Отключить фоновую запись игр","Отключает запись прошедших игровых моментов. Ручная запись остаётся доступной.",Win+"GameDVR","HistoricalCaptureEnabled"),
        new("game",Games,"Включить игровой режим","Windows может отдавать приоритет игре. Эффект зависит от нагрузки.",@"Software\Microsoft\GameBar","AutoGameModeEnabled",1),
        new("transparent",Desktop,"Отключить прозрачность","Отключает эффект прозрачности окон и панели задач.",Win+@"Themes\Personalize","EnableTransparency"),
        new("animate",Desktop,"Отключить анимации панели задач","Уменьшает движение значков и эскизов.",Explorer,"TaskbarAnimations"),
        new("endTask",Desktop,"Добавить «Завершить задачу» на панель задач","Команда появится при правом клике по приложению. Принудительное завершение может привести к потере несохранённых изменений.",Explorer+@"\TaskbarDeveloperSettings","TaskbarEndTask",1),
        new("snipping",Desktop,"Открывать «Ножницы» клавишей Print Screen","Вместо копирования всего экрана можно выбрать область снимка. Проверьте сочетания клавиш сторонних программ.",@"Control Panel\Keyboard","PrintScreenKeyForSnippingEnabled",1),
        new("separate",Files,"Открывать окна папок в отдельном процессе","При сбое окна папки рабочий стол может продолжить работу. Потребуется немного больше памяти.",Explorer,"SeparateProcess",1),
        new("merge",Files,"Спрашивать перед объединением папок","Показывает предупреждение при копировании в одноимённую папку. Выбор действий для отдельных файлов не меняется.",Explorer,"HideMergeConflicts"),
        new("icons",Files,"Заменить эскизы значками","Может ускорить открытие папок с большим количеством фото и видео. Предпросмотр на значках исчезнет.",Explorer,"IconsOnly",1),
        new("path",Files,"Показывать полный путь в заголовке окна","Помогает различать одноимённые папки на разных дисках. На вкладках может остаться короткое имя.",Win+@"Explorer\CabinetState","FullPath",1),
        new("compact",Files,"Уменьшить расстояние между файлами","В списке и таблице Проводника на экране поместится больше строк.",Explorer,"UseCompactMode",1),
        new("checks",Files,"Выбирать файлы флажками","Позволяет отметить несколько файлов и папок мышью без удержания Ctrl.",Explorer,"AutoCheckSelect",1),
        new("folders",Files,"Восстанавливать открытые папки при входе","После следующего входа Windows откроет прежние окна Проводника. Это может замедлить вход.",Explorer,"PersistBrowsers",1),
        new("extensions",Files,"Показывать расширения файлов","В Проводнике будет видно полное имя, включая .exe или .jpg.",Explorer,"HideFileExt"),
        new("hidden",Files,"Показывать скрытые файлы","Защищённые системные файлы останутся скрыты, если их показ отключён.",Explorer,"Hidden",1),
        new("thispc",Files,"Открывать «Этот компьютер»","Проводник будет открываться со списка дисков.",Explorer,"LaunchTo",1),
        new("taskview",Desktop,"Скрыть кнопку представления задач","Сочетание Win + Tab продолжит работать.",Explorer,"ShowTaskViewButton")
    ];
    public record Row(string Id,string Group,string Title,string Hint,string State,string Detail,string Setting);
    static int? Read(RegistryKey hive,string path,string name)
    {
        using var k=hive.OpenSubKey(path);
        if (k==null || !k.GetValueNames().Contains(name,StringComparer.OrdinalIgnoreCase)) return null;
        return k.GetValue(name, null, RegistryValueOptions.DoNotExpandEnvironmentNames) is int n && n >= 0 && n <= 4
            ? n : throw new IOException("Нестандартное значение");
    }
    static int? Current(RegistryKey hive,Option o) => Read(hive,o.Path,o.Name);
    (string State,string Detail) Inspect(Option o)
    {
        int? current=Current(user,o), saved=Read(user,Backup,o.Id);
        if (saved!=null)
            return current==o.Target ? ("undo","Применено через Pulse") :
                current==(saved==4?null:saved) ? ("undo","Исходное значение уже восстановлено") : ("locked","Изменено вне Pulse");
        if (o.Path==Privacy)
        {
            if (current!=null || Current(machine,o)!=null) return ("locked","Уже задано политикой");
            using var key=machine.OpenSubKey(@"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
            if (key?.GetValue("EditionID") is not ("Professional" or "ProfessionalN" or "ProfessionalWorkstation" or "Education" or "Enterprise"))
                return ("locked","Для Windows Pro, Enterprise и Education");
        }
        if (o.Id=="preload")
        {
            using var option=machine.OpenSubKey(@"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Advanced\Folder\ShouldPrelaunchFileExplorer");
            if (option?.GetValue("ValueName") as string != o.Name) return ("locked","Нет в этой сборке Windows");
        }
        int minimumBuild=o.Id switch { "start"=>22621, "endTask"=>22631, "compact"=>22000, "restartApps"=>19041, _=>0 };
        if (Environment.OSVersion.Version.Build < minimumBuild)
            return ("locked","Недоступно в этой версии Windows");
        if (current==4) return ("locked","Нестандартное значение");
        return current==o.Target ? ("set","Уже задано") : ("apply",current==null?"По умолчанию":"Доступно");
    }
    public Row[] Rows() => Options.Select(o=>{
        try {
            var (state,detail)=Inspect(o);
            return new Row(o.Id,o.Group,o.Title,o.Hint,state,detail,$@"HKCU\{o.Path}\{o.Name}  ·  {Current(user,o)?.ToString() ?? "не задано"} → {o.Target}");
        } catch (Exception e) { return new Row(o.Id,o.Group,o.Title,o.Hint,"locked",e.Message,""); }
    }).ToArray();

    public void Change(string id,bool undo)
    {
        var o=Options.Single(x=>x.Id==id);
        var current=Current(user,o);
        if (Inspect(o).State!=(undo?"undo":"apply")) throw new IOException("Состояние изменилось. Проверьте настройку.");
        using var journal=user.CreateSubKey(Backup);
        int original=undo ? Read(user,Backup,id) ?? throw new IOException("Нет копии") : current ?? 4;
        using var key=user.CreateSubKey(o.Path);
        if (Current(user,o)!=current) throw new IOException("Настройка изменилась во время записи.");
        int? next=undo ? original==4?null:original : o.Target;
        if (!undo) { journal.SetValue(id,original,RegistryValueKind.DWord); journal.Flush(); }
        try
        {
            if (next==null) key.DeleteValue(o.Name,false);
            else key.SetValue(o.Name,next.Value,RegistryValueKind.DWord);
        }
        catch
        {
            if (!undo && Current(user,o)==current) journal.DeleteValue(id,false);
            throw;
        }
        if (Current(user,o)!=next) throw new IOException("Проверьте политику Windows.");
        if (undo) journal.DeleteValue(id);
    }
}
