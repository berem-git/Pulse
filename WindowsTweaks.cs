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
    const string Speed = "Скорость и память";
    const string Search = "Поиск и меню «Пуск»";

    record Option(string Id, string Group, string Title, string Hint, string Path, string Name, int Target = 0);
    static readonly Option[] Options = [
        new("diagnostics",Private,"Только обязательные данные диагностики","Windows отправляет в Microsoft только минимум, нужный для обновлений и безопасности, без сведений о сайтах и приложениях. Переключатель дополнительных данных в «Параметрах» станет недоступен до отката.",Privacy,"AllowTelemetry",1),
        new("adId",Private,"Отключить рекламный идентификатор","Приложения из Microsoft Store не смогут узнавать вас по общему номеру и подбирать рекламу по вашим действиям. Рекламы меньше не станет, она перестанет быть персональной.",Win+"AdvertisingInfo","Enabled"),
        new("personal",Private,"Отключить персональные предложения","Microsoft не будет подбирать советы и рекламу по диагностическим данным, собранным с этого ПК.",Win+"Privacy","TailoredExperiencesWithDiagnosticDataEnabled"),
        new("launches",Private,"Не отслеживать запуски приложений","Windows перестанет считать, какие программы вы запускаете. Раздел часто используемых в меню «Пуск» и подсказки в поиске станут менее точными.",Explorer,"Start_TrackProgs"),
        new("clipboardSync",Private,"Отключить синхронизацию буфера обмена","Скопированный текст останется на этом ПК. Локальная история Win + V продолжит работать, если она включена.",@"Software\Microsoft\Clipboard","EnableCloudClipboard"),
        new("lockAlerts",Private,"Скрыть уведомления на экране блокировки","Скрывает обычные уведомления до входа в Windows. Для звонков и напоминаний действует отдельная настройка.",Win+@"Notifications\Settings","NOC_GLOBAL_SETTING_ALLOW_TOASTS_ABOVE_LOCK"),
        new("tips",Ads,"Убрать советы Windows","Windows перестанет показывать всплывающие советы о своих функциях и сервисах Microsoft.",Content,"SubscribedContent-338389Enabled"),
        new("welcome",Ads,"Пропустить приветствие после обновлений","После крупных обновлений при входе не будет открываться экран «Что нового» с предложением настроить сервисы Microsoft.",Content,"SubscribedContent-310093Enabled"),
        new("settings",Ads,"Скрыть предложения в параметрах","Скрывает рекламные блоки и предложения сервисов Microsoft в приложении «Параметры».",Content,"SubscribedContent-338393Enabled"),
        new("setup",Ads,"Убрать напоминания о завершении настройки","Windows перестанет предлагать «завершить настройку устройства»: подключить OneDrive, Microsoft 365 и телефон.",Win+@"UserProfileEngagement","ScoobeSystemSettingEnabled"),
        new("sync",Ads,"Убрать предложения в Проводнике","Скрывает уведомления поставщиков синхронизации, включая полезные сообщения OneDrive.",Explorer,"ShowSyncProviderNotifications"),
        new("start",Ads,"Скрыть советы в меню «Пуск»","Убирает рекомендации приложений и подсказки в поддерживаемых версиях Windows 11.",Explorer,"Start_IrisRecommendations"),
        new("restartApps",Startup,"Не открывать приложения заново после входа","Windows не будет автоматически восстанавливать приложения, поддерживающие перезапуск. Список автозагрузки не изменится.",@"Software\Microsoft\Windows NT\CurrentVersion\Winlogon","RestartApps"),
        new("autoplay",Startup,"Отключить автовоспроизведение носителей","При подключении флешки или карты памяти Windows не предложит действие. Открыть устройство можно в Проводнике.",Win+@"Explorer\AutoplayHandlers","DisableAutoplay",1),
        new("preload",Startup,"Не загружать Проводник заранее","Windows не будет заранее держать Проводник в памяти. Меньше фоновой работы после входа; первое окно Проводника откроется чуть медленнее.",Explorer,"ShouldPrelaunchFileExplorer"),
        new("record",Games,"Отключить фоновую запись игр","Windows перестанет постоянно записывать последние минуты игры «на всякий случай». Снимает нагрузку с видеокарты и диска; запись вручную через Win + Alt + R остаётся.",Win+"GameDVR","HistoricalCaptureEnabled"),
        new("game",Games,"Включить игровой режим","Во время игры Windows откладывает установку обновлений и уведомления о перезагрузке и отдаёт игре больше ресурсов. На мощном ПК прирост небольшой.",@"Software\Microsoft\GameBar","AutoGameModeEnabled",1),
        new("transparent",Desktop,"Отключить прозрачность","Меню «Пуск», панель задач и окна станут непрозрачными. Немного снижает нагрузку на видеокарту.",Win+@"Themes\Personalize","EnableTransparency"),
        new("animate",Desktop,"Отключить анимации панели задач","Значки на панели задач перестанут плавно сдвигаться и подпрыгивать. Панель откликается резче.",Explorer,"TaskbarAnimations"),
        new("endTask",Desktop,"Добавить «Завершить задачу» на панель задач","Команда появится при правом клике по приложению. Принудительное завершение может привести к потере несохранённых изменений.",Explorer+@"\TaskbarDeveloperSettings","TaskbarEndTask",1),
        new("snipping",Desktop,"Открывать «Ножницы» клавишей Print Screen","Вместо копирования всего экрана можно выбрать область снимка. Проверьте сочетания клавиш сторонних программ.",@"Control Panel\Keyboard","PrintScreenKeyForSnippingEnabled",1),
        new("separate",Files,"Открывать окна папок в отдельном процессе","При сбое окна папки рабочий стол может продолжить работу. Потребуется немного больше памяти.",Explorer,"SeparateProcess",1),
        new("merge",Files,"Спрашивать перед объединением папок","Показывает предупреждение при копировании в одноимённую папку. Выбор действий для отдельных файлов не меняется.",Explorer,"HideMergeConflicts"),
        new("icons",Files,"Заменить эскизы значками","Может ускорить открытие папок с большим количеством фото и видео. Предпросмотр на значках исчезнет.",Explorer,"IconsOnly",1),
        new("path",Files,"Показывать полный путь в заголовке окна","Помогает различать одноимённые папки на разных дисках. На вкладках может остаться короткое имя.",Win+@"Explorer\CabinetState","FullPath",1),
        new("compact",Files,"Уменьшить расстояние между файлами","В списке и таблице Проводника на экране поместится больше строк.",Explorer,"UseCompactMode",1),
        new("checks",Files,"Выбирать файлы флажками","Позволяет отметить несколько файлов и папок мышью без удержания Ctrl.",Explorer,"AutoCheckSelect",1),
        new("folders",Files,"Восстанавливать открытые папки при входе","После следующего входа Windows откроет прежние окна Проводника. Это может замедлить вход.",Explorer,"PersistBrowsers",1),
        new("extensions",Files,"Показывать расширения файлов","В Проводнике будет видно полное имя файла, включая .exe или .jpg. Так проще отличить документ от программы с похожим значком.",Explorer,"HideFileExt"),
        new("hidden",Files,"Показывать скрытые файлы","Защищённые системные файлы останутся скрыты, если их показ отключён.",Explorer,"Hidden",1),
        new("thispc",Files,"Открывать «Этот компьютер»","Новое окно Проводника откроется на списке дисков, а не на главной странице с недавними файлами.",Explorer,"LaunchTo",1),
        new("taskview",Desktop,"Скрыть кнопку представления задач","Сочетание Win + Tab продолжит работать.",Explorer,"ShowTaskViewButton"),
        new("startupDelay",Speed,"Запускать автозагрузку без паузы","После входа Windows выжидает около 10 секунд, прежде чем запускать программы из автозагрузки. Без паузы они стартуют сразу; на медленном диске вход может ощущаться тяжелее.",Win+@"Explorer\Serialize","StartupDelayInMSec"),
        new("edgeBoost",Speed,"Не запускать Edge заранее","Microsoft Edge перестанет загружать свои процессы при входе в Windows. Освобождает память; первое открытие браузера станет чуть дольше. В настройках Edge появится пометка «управляется организацией».",@"Software\Policies\Microsoft\Edge","StartupBoostEnabled"),
        new("edgeBackground",Speed,"Не оставлять Edge в фоне","После закрытия окна браузера его расширения и службы не остаются в памяти. Уведомления сайтов при закрытом Edge приходить не будут.",@"Software\Policies\Microsoft\Edge","BackgroundModeEnabled"),
        new("storageSense",Speed,"Включить контроль памяти","Windows сама удаляет временные файлы и старое содержимое корзины, когда на диске заканчивается место. Расписание и правила настраиваются в «Параметрах».",Win+@"StorageSense\Parameters\StoragePolicy","01",1),
        new("capture",Games,"Отключить запись через Game Bar","Выключает запись, снимки и трансляции Game Bar целиком; Win + Alt + R перестанет работать. Убирает фоновую службу записи; оверлеи NVIDIA и Steam не затрагивает.",Win+"GameDVR","AppCaptureEnabled"),
        new("gamepadBar",Games,"Не открывать Game Bar кнопкой геймпада","Кнопка Xbox на геймпаде перестанет вызывать Game Bar поверх игры. Сочетание Win + G продолжит работать.",@"Software\Microsoft\GameBar","UseNexusForGameBarEnabled"),
        new("ducking",Games,"Не приглушать звук во время звонков","Windows перестанет сама убавлять громкость игры и музыки, когда замечает голосовой звонок в Discord или Teams.",@"Software\Microsoft\Multimedia\Audio","UserDuckingPreference",3),
        new("webSearch",Search,"Убрать результаты из интернета в поиске Windows","Поиск в меню «Пуск» показывает только программы, файлы и параметры, без Bing. Результаты появляются быстрее, а запросы не уходят в интернет. Нужен повторный вход.",@"Software\Policies\Microsoft\Windows\Explorer","DisableSearchBoxSuggestions",1),
        new("searchArt",Search,"Убрать картинки и подборки в поиске","Скрывает «главное в поиске»: иллюстрацию в поле поиска и подборки новостей в его окне.",Win+"SearchSettings","IsDynamicSearchBoxEnabled"),
        new("recentDocs",Search,"Не запоминать недавно открытые файлы","Недавние файлы исчезнут из меню «Пуск», списков переходов на панели задач и главной страницы Проводника.",Explorer,"Start_TrackDocs"),
        new("silentApps",Ads,"Не устанавливать рекомендованные приложения без спроса","Windows не будет сама доустанавливать рекламные приложения и игры из Microsoft Store.",Content,"SilentInstalledAppsEnabled"),
        new("lockTips",Ads,"Убрать факты и советы с экрана блокировки","На экране блокировки остаются только картинка, время и уведомления, без подсказок и рекламы Microsoft.",Content,"RotatingLockScreenOverlayEnabled"),
        new("feedback",Private,"Не просить оставить отзыв о Windows","Windows перестанет показывать уведомления с просьбой оценить систему.",@"Software\Microsoft\Siuf\Rules","NumberOfSIUFInPeriod"),
        new("errorReports",Private,"Не отправлять отчёты об ошибках","После сбоя программы Windows не будет собирать и отправлять отчёт в Microsoft. Журналы событий на этом ПК сохраняются.",@"Software\Microsoft\Windows\Windows Error Reporting","Disabled",1),
        new("languages",Private,"Не сообщать сайтам список языков системы","Сайты не смогут узнать, какие языки установлены в Windows. Язык страниц, возможно, придётся выбирать вручную.",@"Control Panel\International\User Profile","HttpAcceptLanguageOptOut",1),
        new("speech",Private,"Отключить распознавание речи в облаке","Голос не отправляется в Microsoft. Диктовка Win + H и голосовой ввод в приложениях, которым нужен этот сервис, перестанут работать.",@"Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy","HasAccepted"),
        new("startLeft",Desktop,"Кнопка «Пуск» слева","Значки панели задач выравниваются по левому краю, как в Windows 10.",Explorer,"TaskbarAl"),
        new("noCombine",Desktop,"Не группировать окна на панели задач","Каждое окно получает отдельную кнопку с подписью. На панели помещается меньше значков.",Explorer,"TaskbarGlomLevel",2),
        new("seconds",Desktop,"Показывать секунды в часах","Часы на панели задач обновляются каждую секунду. На ноутбуке это немного увеличивает расход батареи.",Explorer,"ShowSecondsInSystemClock",1),
        new("altTab",Desktop,"Показывать в Alt + Tab только окна","Вкладки Microsoft Edge перестанут появляться как отдельные окна при переключении Alt + Tab.",Explorer,"MultiTaskingAltTabFilter",3),
        new("snapFlyout",Desktop,"Не показывать макеты над кнопкой «Развернуть»","Панель макетов прикрепления не всплывает при наведении на кнопку окна. Win + Z и перетаскивание к краю экрана продолжат работать.",Explorer,"EnableSnapAssistFlyout"),
        new("navExpand",Files,"Раскрывать дерево папок до открытой","Левая панель Проводника сама раскрывает и подсвечивает папку, в которой вы находитесь.",Explorer,"NavPaneExpandToCurrentFolder",1),
        new("recentFiles",Files,"Убрать недавние файлы с главной Проводника","На главной странице Проводника не будет списка недавно открытых файлов.",Win+"Explorer","ShowRecent"),
        new("frequentFolders",Files,"Убрать частые папки из быстрого доступа","В быстром доступе останутся только папки, которые вы закрепили сами.",Win+"Explorer","ShowFrequent")
    ];
    public static IEnumerable<string> Ids => Options.Select(o=>o.Id);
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
        int minimumBuild=o.Id switch { "start" or "seconds"=>22621, "endTask" or "noCombine"=>22631, "compact" or "startLeft" or "snapFlyout"=>22000, "restartApps"=>19041, _=>0 };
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
