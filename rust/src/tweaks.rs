//! «Настройки Windows»: known settings of the user and of the whole PC, services and scheduled tasks, their journal, and the pages where Windows itself
//! shows them. «Оптимизация» switches many of them at once. The page supplies only ids.
use crate::board::NtQuerySystemInformation;
use crate::cards::library;
use crate::disk::Res;
use crate::launcher::scheduler;
use crate::programs::on_com_thread;
use crate::removal::system_directory;
use crate::winget::package;
use serde::Serialize;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use windows::Foundation::IAsyncOperationWithProgress;
use windows::Management::Deployment::{DeploymentOptions, DeploymentProgress, DeploymentResult, PackageManager};
use windows::Win32::Foundation::{LocalFree, HLOCAL, VARIANT_BOOL};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoAllowSetForegroundWindow, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::Win32::System::Power::PowerGetActiveScheme;
use windows::Win32::System::Registry::{HKEY, RegFlushKey};
use windows::Win32::System::Services::*;
use windows::Win32::UI::Accessibility::{SKF_HOTKEYACTIVE, SKF_STICKYKEYSON, STICKYKEYS};
use windows::Win32::UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, IShellItem, IShellItemArray, SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem};
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETMOUSE, SPI_GETSTICKYKEYS, SPI_SETMOUSE, SPI_SETSTICKYKEYS, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW};
use windows::core::{BSTR, GUID, HSTRING, Owned, PCSTR, PCWSTR, s, w};
use winreg::RegKey;
use winreg::enums::*;

/// Original values by option id; 4 = was not set.
const JOURNAL: &str = r"Software\Pulse\TweaksV1";
const NOT_SET: u32 = 4;
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const CONTENT: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";
const POLICY: &str = r"Software\Policies\Microsoft\Windows\DataCollection";

const SYSTEM: &str = r"Software\Policies\Microsoft\Windows\System";
const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";
const INTEGRITY: &str = r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity";
const INK: &str = r"Software\Microsoft\InputPersonalization";

const ADS: &str = "Реклама и рекомендации";
const PRIVATE: &str = "Конфиденциальность";
const DESKTOP: &str = "Рабочий стол и панель задач";
const FILES: &str = "Проводник";
const STARTUP: &str = "Вход в Windows и устройства";
const GAMES: &str = "Игры и фоновые задачи";
const SPEED: &str = "Скорость и память";
const SEARCH: &str = "Поиск и меню «Пуск»";
const BACKGROUND: &str = "Фоновые службы и задания";

/// «Оптимизация»: nobody misses these, one press does them all.
const JUNK: &[&str] = &[
    "game", "windowed", "sticky", "diagnostics", "adId", "personal", "tips", "softLanding", "welcome", "settings", "settings2", "settings3", "setup", "start", "silentApps", "oemApps",
    "lockTips", "feedback", "errorReports", "inkSend", "activityKeep", "activitySend", "suggested", "searchArt", "edgeBoost", "delivery", "diagTrack", "inventory", "maps", "nvTelemetry", "intelEnergy", "intelUsage",
    "hpAnalytics", "taskAppraiser", "taskAppraiserExp", "taskStartup", "taskCeip", "taskUsb", "taskProxy", "taskDisk", "taskEnergy", "taskReport", "taskFeedback", "taskFeedback2", "taskOffice", "taskOffice2",
];
/// And these take something away: only what the user has ticked.
const ASK: &[&str] = &[
    "powerMode", "mouse", "integrity", "capture", "widgetsApp", "phoneApp", "resume", "edgeBackground", "webSearch", "fileSearch", "printing", "compatibility", "aiService", "transparent", "animate",
];

/// What the number of a setting is.
#[derive(Clone, Copy)]
enum Place {
    User,    // a DWORD in HKCU
    Machine, // a DWORD in HKLM
    Service, // the start of the service `name`: 2 with Windows, 3 when it is needed, 4 never
    Task,    // the scheduled task `name`: 1 on, 0 off
    Own(fn() -> Res<Option<u32>>, fn(u32) -> Res<()>), // functions of its own
}
use Place::*;

struct Setting {
    id: &'static str,
    group: &'static str,
    title: &'static str,
    hint: &'static str,
    place: Place,
    path: &'static str,
    name: &'static str,
    target: u32,
}

const fn option(id: &'static str, group: &'static str, title: &'static str, hint: &'static str, path: &'static str, name: &'static str, target: u32) -> Setting {
    Setting { id, group, title, hint, place: User, path, name, target }
}

const fn machine(id: &'static str, group: &'static str, title: &'static str, hint: &'static str, path: &'static str, name: &'static str, target: u32) -> Setting {
    Setting { place: Machine, ..option(id, group, title, hint, path, name, target) }
}

const fn service(id: &'static str, title: &'static str, hint: &'static str, name: &'static str, target: u32) -> Setting {
    Setting { place: Service, ..option(id, BACKGROUND, title, hint, "", name, target) }
}

const fn task_off(id: &'static str, title: &'static str, hint: &'static str, name: &'static str) -> Setting {
    Setting { place: Task, ..option(id, BACKGROUND, title, hint, "", name, 0) }
}

static OPTIONS: &[Setting] = &[
    option("diagnostics", PRIVATE, "Только обязательные данные диагностики",
        "Windows отправляет в Microsoft только минимум, нужный для обновлений и безопасности, без сведений о сайтах и приложениях. Переключатель дополнительных данных в «Параметрах» станет недоступен до отката.",
        POLICY, "AllowTelemetry", 1),
    option("adId", PRIVATE, "Отключить рекламный идентификатор",
        "Приложения из Microsoft Store не смогут узнавать вас по общему номеру и подбирать рекламу по вашим действиям. Рекламы меньше не станет, она перестанет быть персональной.",
        r"Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo", "Enabled", 0),
    option("personal", PRIVATE, "Отключить персональные предложения",
        "Microsoft не будет подбирать советы и рекламу по диагностическим данным, собранным с этого ПК.",
        r"Software\Microsoft\Windows\CurrentVersion\Privacy", "TailoredExperiencesWithDiagnosticDataEnabled", 0),
    option("launches", PRIVATE, "Не отслеживать запуски приложений",
        "Windows перестанет считать, какие программы вы запускаете. Раздел часто используемых в меню «Пуск» и подсказки в поиске станут менее точными.",
        EXPLORER, "Start_TrackProgs", 0),
    option("clipboardSync", PRIVATE, "Отключить синхронизацию буфера обмена",
        "Скопированный текст останется на этом ПК. Локальная история Win + V продолжит работать, если она включена.",
        r"Software\Microsoft\Clipboard", "EnableCloudClipboard", 0),
    option("lockAlerts", PRIVATE, "Скрыть уведомления на экране блокировки",
        "Скрывает обычные уведомления до входа в Windows. Для звонков и напоминаний действует отдельная настройка.",
        r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings", "NOC_GLOBAL_SETTING_ALLOW_TOASTS_ABOVE_LOCK", 0),
    option("tips", ADS, "Убрать советы Windows",
        "Windows перестанет показывать всплывающие советы о своих функциях и сервисах Microsoft.",
        CONTENT, "SubscribedContent-338389Enabled", 0),
    option("welcome", ADS, "Пропустить приветствие после обновлений",
        "После крупных обновлений при входе не будет открываться экран «Что нового» с предложением настроить сервисы Microsoft.",
        CONTENT, "SubscribedContent-310093Enabled", 0),
    option("settings", ADS, "Скрыть предложения в параметрах",
        "Скрывает рекламные блоки и предложения сервисов Microsoft в приложении «Параметры».",
        CONTENT, "SubscribedContent-338393Enabled", 0),
    option("setup", ADS, "Убрать напоминания о завершении настройки",
        "Windows перестанет предлагать «завершить настройку устройства»: подключить OneDrive, Microsoft 365 и телефон.",
        r"Software\Microsoft\Windows\CurrentVersion\UserProfileEngagement", "ScoobeSystemSettingEnabled", 0),
    option("sync", ADS, "Убрать предложения в Проводнике",
        "Скрывает уведомления поставщиков синхронизации, включая полезные сообщения OneDrive.",
        EXPLORER, "ShowSyncProviderNotifications", 0),
    option("start", ADS, "Скрыть советы в меню «Пуск»",
        "Убирает рекомендации приложений и подсказки в поддерживаемых версиях Windows 11.",
        EXPLORER, "Start_IrisRecommendations", 0),
    option("restartApps", STARTUP, "Не открывать приложения заново после входа",
        "Windows не будет автоматически восстанавливать приложения, поддерживающие перезапуск. Список автозагрузки не изменится.",
        r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon", "RestartApps", 0),
    option("autoplay", STARTUP, "Отключить автовоспроизведение носителей",
        "При подключении флешки или карты памяти Windows не предложит действие. Открыть устройство можно в Проводнике.",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\AutoplayHandlers", "DisableAutoplay", 1),
    option("preload", STARTUP, "Не загружать Проводник заранее",
        "Windows не будет заранее держать Проводник в памяти. Меньше фоновой работы после входа; первое окно Проводника откроется чуть медленнее.",
        EXPLORER, "ShouldPrelaunchFileExplorer", 0),
    option("record", GAMES, "Отключить фоновую запись игр",
        "Windows перестанет постоянно записывать последние минуты игры «на всякий случай». Снимает нагрузку с видеокарты и диска; запись вручную через Win + Alt + R остаётся.",
        r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "HistoricalCaptureEnabled", 0),
    option("game", GAMES, "Включить игровой режим",
        "Во время игры Windows откладывает установку обновлений и уведомления о перезагрузке и отдаёт игре больше ресурсов. На мощном ПК прирост небольшой.",
        r"Software\Microsoft\GameBar", "AutoGameModeEnabled", 1),
    option("transparent", DESKTOP, "Отключить прозрачность",
        "Меню «Пуск», панель задач и окна станут непрозрачными. Немного снижает нагрузку на видеокарту.",
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "EnableTransparency", 0),
    option("animate", DESKTOP, "Отключить анимации панели задач",
        "Значки на панели задач перестанут плавно сдвигаться и подпрыгивать. Панель откликается резче.",
        EXPLORER, "TaskbarAnimations", 0),
    option("endTask", DESKTOP, "Добавить «Завершить задачу» на панель задач",
        "Команда появится при правом клике по приложению. Принудительное завершение может привести к потере несохранённых изменений.",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarDeveloperSettings", "TaskbarEndTask", 1),
    option("snipping", DESKTOP, "Открывать «Ножницы» клавишей Print Screen",
        "Вместо копирования всего экрана можно выбрать область снимка. Проверьте сочетания клавиш сторонних программ.",
        r"Control Panel\Keyboard", "PrintScreenKeyForSnippingEnabled", 1),
    option("separate", FILES, "Открывать окна папок в отдельном процессе",
        "При сбое окна папки рабочий стол может продолжить работу. Потребуется немного больше памяти.",
        EXPLORER, "SeparateProcess", 1),
    option("merge", FILES, "Спрашивать перед объединением папок",
        "Показывает предупреждение при копировании в одноимённую папку. Выбор действий для отдельных файлов не меняется.",
        EXPLORER, "HideMergeConflicts", 0),
    option("icons", FILES, "Заменить эскизы значками",
        "Может ускорить открытие папок с большим количеством фото и видео. Предпросмотр на значках исчезнет.",
        EXPLORER, "IconsOnly", 1),
    option("path", FILES, "Показывать полный путь в заголовке окна",
        "Помогает различать одноимённые папки на разных дисках. На вкладках может остаться короткое имя.",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\CabinetState", "FullPath", 1),
    option("compact", FILES, "Уменьшить расстояние между файлами",
        "В списке и таблице Проводника на экране поместится больше строк.",
        EXPLORER, "UseCompactMode", 1),
    option("checks", FILES, "Выбирать файлы флажками",
        "Позволяет отметить несколько файлов и папок мышью без удержания Ctrl.",
        EXPLORER, "AutoCheckSelect", 1),
    option("folders", FILES, "Восстанавливать открытые папки при входе",
        "После следующего входа Windows откроет прежние окна Проводника. Это может замедлить вход.",
        EXPLORER, "PersistBrowsers", 1),
    option("extensions", FILES, "Показывать расширения файлов",
        "В Проводнике будет видно полное имя файла, включая .exe или .jpg. Так проще отличить документ от программы с похожим значком.",
        EXPLORER, "HideFileExt", 0),
    option("hidden", FILES, "Показывать скрытые файлы",
        "Защищённые системные файлы останутся скрыты, если их показ отключён.",
        EXPLORER, "Hidden", 1),
    option("thispc", FILES, "Открывать «Этот компьютер»",
        "Новое окно Проводника откроется на списке дисков, а не на главной странице с недавними файлами.",
        EXPLORER, "LaunchTo", 1),
    option("taskview", DESKTOP, "Скрыть кнопку представления задач",
        "Сочетание Win + Tab продолжит работать.",
        EXPLORER, "ShowTaskViewButton", 0),
    option("startupDelay", SPEED, "Запускать автозагрузку без паузы",
        "После входа Windows выжидает около 10 секунд, прежде чем запускать программы из автозагрузки. Без паузы они стартуют сразу; на медленном диске вход может ощущаться тяжелее.",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize", "StartupDelayInMSec", 0),
    option("edgeBoost", SPEED, "Не запускать Edge заранее",
        "Microsoft Edge перестанет загружать свои процессы при входе в Windows. Освобождает память; первое открытие браузера станет чуть дольше. В настройках Edge появится пометка «управляется организацией».",
        r"Software\Policies\Microsoft\Edge", "StartupBoostEnabled", 0),
    option("edgeBackground", SPEED, "Не оставлять Edge в фоне",
        "После закрытия окна браузера его расширения и службы не остаются в памяти. Уведомления сайтов при закрытом Edge приходить не будут.",
        r"Software\Policies\Microsoft\Edge", "BackgroundModeEnabled", 0),
    option("storageSense", SPEED, "Включить контроль памяти",
        "Windows сама удаляет временные файлы и старое содержимое корзины, когда на диске заканчивается место. Расписание и правила настраиваются в «Параметрах».",
        r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy", "01", 1),
    option("capture", GAMES, "Отключить запись через Game Bar",
        "Выключает запись, снимки и трансляции Game Bar целиком; Win + Alt + R перестанет работать. Убирает фоновую службу записи; оверлеи NVIDIA и Steam не затрагивает.",
        r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "AppCaptureEnabled", 0),
    option("gamepadBar", GAMES, "Не открывать Game Bar кнопкой геймпада",
        "Кнопка Xbox на геймпаде перестанет вызывать Game Bar поверх игры. Сочетание Win + G продолжит работать.",
        r"Software\Microsoft\GameBar", "UseNexusForGameBarEnabled", 0),
    option("ducking", GAMES, "Не приглушать звук во время звонков",
        "Windows перестанет сама убавлять громкость игры и музыки, когда замечает голосовой звонок в Discord или Teams.",
        r"Software\Microsoft\Multimedia\Audio", "UserDuckingPreference", 3),
    option("webSearch", SEARCH, "Убрать результаты из интернета в поиске Windows",
        "Поиск в меню «Пуск» показывает только программы, файлы и параметры, без Bing. Результаты появляются быстрее, а запросы не уходят в интернет. Нужен повторный вход.",
        r"Software\Policies\Microsoft\Windows\Explorer", "DisableSearchBoxSuggestions", 1),
    option("searchArt", SEARCH, "Убрать картинки и подборки в поиске",
        "Скрывает «главное в поиске»: иллюстрацию в поле поиска и подборки новостей в его окне.",
        r"Software\Microsoft\Windows\CurrentVersion\SearchSettings", "IsDynamicSearchBoxEnabled", 0),
    option("recentDocs", SEARCH, "Не запоминать недавно открытые файлы",
        "Недавние файлы исчезнут из меню «Пуск», списков переходов на панели задач и главной страницы Проводника.",
        EXPLORER, "Start_TrackDocs", 0),
    option("silentApps", ADS, "Не устанавливать рекомендованные приложения без спроса",
        "Windows не будет сама доустанавливать рекламные приложения и игры из Microsoft Store.",
        CONTENT, "SilentInstalledAppsEnabled", 0),
    option("lockTips", ADS, "Убрать факты и советы с экрана блокировки",
        "На экране блокировки остаются только картинка, время и уведомления, без подсказок и рекламы Microsoft.",
        CONTENT, "RotatingLockScreenOverlayEnabled", 0),
    option("feedback", PRIVATE, "Не просить оставить отзыв о Windows",
        "Windows перестанет показывать уведомления с просьбой оценить систему.",
        r"Software\Microsoft\Siuf\Rules", "NumberOfSIUFInPeriod", 0),
    option("errorReports", PRIVATE, "Не отправлять отчёты об ошибках",
        "После сбоя программы Windows не будет собирать и отправлять отчёт в Microsoft. Журналы событий на этом ПК сохраняются.",
        r"Software\Microsoft\Windows\Windows Error Reporting", "Disabled", 1),
    option("languages", PRIVATE, "Не сообщать сайтам список языков системы",
        "Сайты не смогут узнать, какие языки установлены в Windows. Язык страниц, возможно, придётся выбирать вручную.",
        r"Control Panel\International\User Profile", "HttpAcceptLanguageOptOut", 1),
    option("speech", PRIVATE, "Отключить распознавание речи в облаке",
        "Голос не отправляется в Microsoft. Диктовка Win + H и голосовой ввод в приложениях, которым нужен этот сервис, перестанут работать.",
        r"Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy", "HasAccepted", 0),
    machine("activity", PRIVATE, "Отключить журнал действий",
        "Windows перестанет записывать, какие приложения, файлы и сайты вы открывали, и отправлять этот список в Microsoft. Вместе с ним может перестать работать журнал буфера обмена Win + V. Действует для всех пользователей ПК. Переключатель в «Параметрах» может стать недоступен до отката.",
        SYSTEM, "EnableActivityFeed", 0),
    option("inkWords", PRIVATE, "Не изучать рукописный ввод",
        "Windows не будет собирать образцы почерка для личного словаря. Рукописный ввод продолжит работать, но распознавание перестанет подстраиваться под вас.",
        INK, "RestrictImplicitInkCollection", 1),
    option("typeWords", PRIVATE, "Не изучать набранный текст",
        "Windows не будет запоминать слова, которые вы печатаете, для личного словаря. Подсказки при вводе станут менее точными.",
        INK, "RestrictImplicitTextCollection", 1),
    option("inkSend", PRIVATE, "Не отправлять данные о вводе в Microsoft",
        "Образцы рукописного ввода и набранного текста не уходят в Microsoft для улучшения распознавания.",
        r"Software\Microsoft\Input\TIPC", "Enabled", 0),
    option("startLeft", DESKTOP, "Кнопка «Пуск» слева",
        "Значки панели задач выравниваются по левому краю, как в Windows 10.",
        EXPLORER, "TaskbarAl", 0),
    option("noCombine", DESKTOP, "Не группировать окна на панели задач",
        "Каждое окно получает отдельную кнопку с подписью. На панели помещается меньше значков.",
        EXPLORER, "TaskbarGlomLevel", 2),
    option("seconds", DESKTOP, "Показывать секунды в часах",
        "Часы на панели задач обновляются каждую секунду. На ноутбуке это немного увеличивает расход батареи.",
        EXPLORER, "ShowSecondsInSystemClock", 1),
    option("altTab", DESKTOP, "Показывать в Alt + Tab только окна",
        "Вкладки Microsoft Edge перестанут появляться как отдельные окна при переключении Alt + Tab.",
        EXPLORER, "MultiTaskingAltTabFilter", 3),
    option("snapFlyout", DESKTOP, "Не показывать макеты над кнопкой «Развернуть»",
        "Панель макетов прикрепления не всплывает при наведении на кнопку окна. Win + Z и перетаскивание к краю экрана продолжат работать.",
        EXPLORER, "EnableSnapAssistFlyout", 0),
    option("navExpand", FILES, "Раскрывать дерево папок до открытой",
        "Левая панель Проводника сама раскрывает и подсвечивает папку, в которой вы находитесь.",
        EXPLORER, "NavPaneExpandToCurrentFolder", 1),
    option("recentFiles", FILES, "Убрать недавние файлы с главной Проводника",
        "На главной странице Проводника не будет списка недавно открытых файлов.",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer", "ShowRecent", 0),
    option("frequentFolders", FILES, "Убрать частые папки из быстрого доступа",
        "В быстром доступе останутся только папки, которые вы закрепили сами.",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer", "ShowFrequent", 0),
    Setting { place: Own(power_mode, set_power_mode), ..option("powerMode", GAMES, "Режим питания «Максимальная производительность»",
        "Процессор реже сбрасывает частоту, игры идут ровнее. Больше нагрев, шум и расход энергии. Действует, пока ПК работает от розетки.",
        "", "Режим питания", 2) },
    Setting { place: Own(mouse, set_mouse), ..option("mouse", GAMES, "Отключить ускорение мыши",
        "Прицел сдвигается одинаково при быстром и медленном движении руки. Указатель на рабочем столе тоже станет двигаться иначе, к этому нужно привыкнуть.",
        "", "Повышенная точность указателя", 0) },
    Setting { place: Own(sticky, set_sticky), ..option("sticky", GAMES, "Не включать залипание клавиш по Shift",
        "Пять нажатий Shift подряд больше не вызывают окно «Залипание клавиш», которое сворачивает игру.",
        "", "Залипание клавиш по Shift", 0) },
    Setting { place: Own(windowed, set_windowed), ..option("windowed", GAMES, "Ускорить игры в окне",
        "Игры на DirectX 10 и 11, запущенные в окне или без рамки, Windows выводит на экран новым способом: меньше задержка, работают VRR и Auto HDR. Тот же переключатель есть в «Параметрах», «Дисплей», «Графика».",
        "", "Оптимизация для игр в окне (2 — не задано)", 1) },
    machine("hags", GAMES, "Включить планирование видеокарты",
        "Видеокарта сама распределяет свою работу. Без этого не работает генерация кадров DLSS. Занимает часть видеопамяти: на карте с 8 ГБ в тяжёлых играх её может не хватить. Нужна перезагрузка.",
        r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode", 2),
    machine("integrity", GAMES, "Отключить целостность памяти",
        "Снижает защиту Windows: вредоносному драйверу станет проще в неё проникнуть. FACEIT, Valorant и другие игры с античитом могут отказаться запускаться. Взамен игры получают несколько процентов скорости. Нужна перезагрузка.",
        INTEGRITY, "Enabled", 0),
    machine("fastStart", STARTUP, "Отключить быстрый запуск",
        "«Завершение работы» выключает ПК полностью, поэтому сбои драйверов не переходят в следующий сеанс. Включение станет дольше на несколько секунд.",
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Power", "HiberbootEnabled", 0),
    machine("widgets", SPEED, "Отключить виджеты",
        "Новости, погода и курсы на панели задач и в окне Win + W исчезнут, их процессы перестанут занимать память. Действует для всех пользователей ПК. Новые версии Windows не дают программам менять эту настройку, но кнопку виджетов можно скрыть в «Параметрах».",
        r"Software\Policies\Microsoft\Dsh", "AllowNewsAndInterests", 0),
    Setting { place: Own(|| apps(WIDGETS), |on| set_apps(WIDGETS, on)), ..option("widgetsApp", SPEED, "Удалить виджеты",
        "Новости, погода и курсы исчезнут с панели задач, из окна Win + W и с экрана блокировки. Просто закрыть их мало: Windows запускает их снова при входе, после сна и по расписанию. Если передумаете, часть файлов придётся скачать в Microsoft Store.",
        "", "Приложения Windows Web Experience Pack, Start Experiences App и Widgets Platform Runtime: 1 — есть, 0 — удалены", 0) },
    machine("delivery", SPEED, "Не раздавать обновления другим ПК",
        "Windows скачивает обновления только с серверов Microsoft и не отдаёт их другим компьютерам. Сами обновления приходят как раньше. Действует для всех пользователей ПК.",
        r"Software\Policies\Microsoft\Windows\DeliveryOptimization", "DODownloadMode", 0),
    machine("phoneLink", SPEED, "Отключить «Связь с телефоном»",
        "Звонки, сообщения и фото телефона на этом ПК перестанут работать, а сам телефон отвяжется. Действует для всех пользователей ПК.",
        SYSTEM, "EnableMmx", 0),
    Setting { place: Own(|| apps(PHONE), |on| set_apps(PHONE, on)), ..option("phoneApp", SPEED, "Удалить «Связь с телефоном»",
        "Звонки, сообщения и фото телефона на этом ПК и телефон в Проводнике перестанут работать. Просто закрыть программу мало: Windows запускает её снова при входе, после сна и по расписанию.",
        "", "Приложения Phone Link и Cross Device Experience Host: 1 — есть, 0 — удалены", 0) },
    option("resume", SPEED, "Не продолжать приложения с телефона",
        "Windows не предлагает открыть на ПК то, чем вы занимались на телефоне, и не держит для этого процесс в памяти.",
        r"Software\Microsoft\Windows\CurrentVersion\CrossDeviceResume\Configuration", "IsResumeAllowed", 0),
    machine("activityKeep", PRIVATE, "Не записывать открытые приложения и файлы",
        "Windows перестанет вести список того, что вы открывали. Журнал буфера обмена Win + V продолжит работать. Действует для всех пользователей ПК.",
        SYSTEM, "PublishUserActivities", 0),
    machine("activitySend", PRIVATE, "Не отправлять список открытого в Microsoft",
        "Сведения о том, какие приложения и файлы вы открывали, остаются на этом ПК. Действует для всех пользователей ПК.",
        SYSTEM, "UploadUserActivities", 0),
    option("suggested", ADS, "Убрать уведомления с предложениями",
        "Windows перестанет присылать уведомления «Предлагаемые» с рекламой своих функций и сервисов.",
        r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\Windows.SystemToast.Suggested", "Enabled", 0),
    option("settings2", ADS, "Скрыть предложения в параметрах, второй список",
        "Windows хранит переключатель «Показывать рекомендуемое содержимое» в трёх местах, это второе из них.",
        CONTENT, "SubscribedContent-353694Enabled", 0),
    option("settings3", ADS, "Скрыть предложения в параметрах, третий список",
        "Windows хранит переключатель «Показывать рекомендуемое содержимое» в трёх местах, это третье из них.",
        CONTENT, "SubscribedContent-353696Enabled", 0),
    option("softLanding", ADS, "Убрать подсказки о новых функциях",
        "Windows перестанет показывать всплывающие подсказки «попробуйте новое» во время работы.",
        CONTENT, "SoftLandingEnabled", 0),
    option("oemApps", ADS, "Не ставить приложения от производителя ПК",
        "Windows не будет сама доустанавливать приложения, которые продвигает производитель компьютера.",
        CONTENT, "OemPreInstalledAppsEnabled", 0),
    service("diagTrack", "Отключить службу телеметрии",
        "Служба DiagTrack собирает диагностику и отправляет её в Microsoft. Windows и обновления работают без неё, но участникам Windows Insider она нужна, чтобы получать новые сборки.",
        "DiagTrack", 4),
    service("inventory", "Не держать в памяти учёт программ",
        "Служба составляет для Microsoft список программ и драйверов, чтобы проверить их совместимость с обновлениями. Запустится сама, когда понадобится.",
        "InventorySvc", 3),
    service("maps", "Не запускать службу карт вместе с Windows",
        "Нужна только приложениям со скачанными картами. Запустится сама, когда понадобится.",
        "MapsBroker", 3),
    service("nvTelemetry", "Отключить телеметрию NVIDIA",
        "Старые драйверы NVIDIA отправляют статистику через отдельную службу. Видеокарта работает без неё.",
        "NvTelemetryContainer", 4),
    service("intelEnergy", "Отключить сбор статистики Intel",
        "Служба программы Intel, которая записывает расход энергии и отправляет статистику. На работу процессора не влияет.",
        "ESRV_SVC_QUEENCREEK", 4),
    service("intelUsage", "Отключить отчёты Intel об использовании",
        "Служба программы Intel, которая отправляет отчёты о том, как используется ПК. На работу процессора не влияет.",
        "SystemUsageReportSvc_QUEENCREEK", 4),
    service("hpAnalytics", "Отключить телеметрию HP",
        "Служба HP Touchpoint Analytics отправляет производителю сведения о ноутбуке. Сам ноутбук работает без неё.",
        "HpTouchpointAnalyticsService", 4),
    service("fileSearch", "Отключить индексацию файлов",
        "Поиск по файлам и письмам станет заметно медленнее. Программы в меню «Пуск» находятся как раньше. Диск и процессор перестают работать на индекс.",
        "WSearch", 4),
    service("printing", "Отключить печать",
        "Принтеры перестанут работать, «Печать в PDF» тоже. Подходит, если вы ничего не печатаете.",
        "Spooler", 4),
    service("compatibility", "Отключить помощник по совместимости",
        "Windows не подскажет, что делать, если старая программа не запускается.",
        "PcaSvc", 4),
    service("aiService", "Не запускать службу ИИ вместе с Windows",
        "Функции искусственного интеллекта в Windows будут включаться дольше или не включатся совсем.",
        "WSAIFabricSvc", 3),
    task_off("taskAppraiser", "Не проверять готовность к новой Windows",
        "Задание перебирает программы и драйверы для отчёта в Microsoft и временами заметно нагружает диск и процессор. Обновления безопасности приходят как раньше.",
        r"\Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser"),
    task_off("taskAppraiserExp", "Не проверять готовность к новой Windows, второе задание",
        "То же самое задание, которое новые сборки запускают отдельно.",
        r"\Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser Exp"),
    task_off("taskStartup", "Не считать программы автозагрузки",
        "Windows перестанет проверять автозагрузку и напоминать, что программ в ней много.",
        r"\Microsoft\Windows\Application Experience\StartupAppTask"),
    task_off("taskCeip", "Не собирать статистику использования",
        "Программа улучшения качества: раз в несколько часов отправляет в Microsoft сведения о работе Windows.",
        r"\Microsoft\Windows\Customer Experience Improvement Program\Consolidator"),
    task_off("taskUsb", "Не собирать статистику USB",
        "Та же программа улучшения качества, сведения об устройствах USB.",
        r"\Microsoft\Windows\Customer Experience Improvement Program\UsbCeip"),
    task_off("taskProxy", "Не отправлять отчёты о проверке диска",
        "Собирает данные автоматической проверки диска для Microsoft. Сама проверка остаётся.",
        r"\Microsoft\Windows\Autochk\Proxy"),
    task_off("taskDisk", "Не отправлять статистику дисков",
        "Собирает сведения о дисках для Microsoft. Состояние дисков по-прежнему видно в Pulse.",
        r"\Microsoft\Windows\DiskDiagnostic\Microsoft-Windows-DiskDiagnosticDataCollector"),
    task_off("taskEnergy", "Не отправлять отчёты об энергопотреблении",
        "Собирает для Microsoft сведения о том, сколько энергии тратит ПК.",
        r"\Microsoft\Windows\Sustainability\SustainabilityTelemetry"),
    task_off("taskReport", "Не составлять отчёт о расходе энергии",
        "Во время простоя Windows изучает расход энергии и пишет отчёт в свою папку. Найти его можно только вручную.",
        r"\Microsoft\Windows\Power Efficiency Diagnostics\AnalyzeSystem"),
    task_off("taskFeedback", "Не загружать опросы Microsoft",
        "Задание приносит вопросы «Оцените Windows».",
        r"\Microsoft\Windows\Feedback\Siuf\DmClient"),
    task_off("taskFeedback2", "Не загружать опросы Microsoft, второе задание",
        "Приносит вопросы по событию, а не по времени.",
        r"\Microsoft\Windows\Feedback\Siuf\DmClientOnScenarioDownload"),
    task_off("taskOffice", "Отключить телеметрию Office",
        "Office перестанет собирать статистику при входе в Windows. Документы и подписка работают как раньше.",
        r"\Microsoft\Office\OfficeTelemetryAgentLogOn2016"),
    task_off("taskOffice2", "Отключить монитор производительности Office",
        "Задание измеряет для Microsoft, как быстро работает Office. Документы и подписка работают как раньше.",
        r"\Microsoft\Office\Office Performance Monitor"),
];

#[derive(Serialize)]
struct Row {
    id: &'static str,
    group: &'static str,
    title: &'static str,
    hint: &'static str,
    state: &'static str,
    detail: String,
    setting: String,
    mark: &'static str, // for «Оптимизация»: "junk" goes with one press, "ask" only when the user has ticked it
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn read(hive: &RegKey, path: &str, name: &str) -> Res<Option<u32>> {
    let value = match hive.open_subkey(path).and_then(|key| key.get_raw_value(name)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        value => value.map_err(text)?,
    };
    match (value.vtype, value.bytes[..].try_into().map(u32::from_le_bytes)) {
        (REG_DWORD, Ok(n)) if n <= 4 => Ok(Some(n)),
        _ => Err("Нестандартное значение".into()),
    }
}

/// The tests have a PC of their own.
struct Pc<'a> {
    user: RegKey,
    machine: RegKey,
    put_service: &'a dyn Fn(&str, u32) -> Res<()>,
    task: &'a dyn Fn(&str, Option<bool>) -> Res<Option<bool>>, // is it on; switches it first
}

impl Pc<'_> {
    fn hive(&self, o: &Setting) -> &RegKey {
        if matches!(o.place, User) { &self.user } else { &self.machine }
    }

    /// None: Windows has no such value, service or task.
    fn read(&self, o: &Setting) -> Res<Option<u32>> {
        match o.place {
            User | Machine => read(self.hive(o), o.path, o.name),
            Service => read(&self.machine, &format!(r"{SERVICES}\{}", o.name), "Start"),
            Task => (self.task)(o.name, None).map(|on| on.map(u32::from)),
            Own(read, _) => read(),
        }
    }

    fn put(&self, o: &Setting, value: Option<u32>) -> Res<()> {
        match (o.place, value) {
            (User | Machine, Some(n)) => create(self.hive(o), o.path)?.set_value(o.name, &n).map_err(text),
            (User | Machine, None) => match create(self.hive(o), o.path)?.delete_value(o.name) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(text(e)),
                _ => Ok(()),
            },
            (Service, Some(n)) => (self.put_service)(o.name, n),
            (Task, Some(n)) => (self.task)(o.name, Some(n != 0)).map(drop),
            (Own(_, put), Some(n)) => put(n),
            (Service | Task | Own(..), None) => Err("Нет копии".into()), // it was there when the journal was written
        }
    }
}

fn create(hive: &RegKey, path: &str) -> Res<RegKey> {
    hive.create_subkey_with_flags(path, KEY_READ | KEY_WRITE).map(|(key, _)| key).map_err(text)
}

fn inspect(pc: &Pc, o: &Setting) -> Res<(&'static str, &'static str)> {
    let (user, machine) = (&pc.user, &pc.machine);
    let (current, saved) = (pc.read(o)?, read(user, JOURNAL, o.id)?);
    // Brought back by an update of Windows or from the Store: it can be removed again.
    if matches!(o.id, "widgetsApp" | "phoneApp") && current == Some(1) {
        return Ok(("apply", "Установлено"));
    }
    if let Some(saved) = saved {
        return Ok(if current == Some(o.target) {
            ("undo", "Применено через Pulse")
        } else if current == original(saved) {
            ("undo", "Исходное значение уже восстановлено")
        } else {
            ("locked", "Изменено вне Pulse")
        });
    }
    let word = |path: &str, name: &str| machine.open_subkey(path).and_then(|key| key.get_value::<String, _>(name)).unwrap_or_default();
    const WINDOWS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    match (o.place, current) {
        (Service | Task | Own(..), None) => return Ok(("absent", "Нет в этой Windows")),
        (Service, Some(n)) if n >= o.target => return Ok(("set", "Уже отключено")),
        (Machine, Some(n)) if n != o.target && o.path.starts_with(r"Software\Policies\") => return Ok(("locked", "Уже задано политикой")),
        _ => {}
    }
    if o.path == POLICY {
        if current.is_some() || read(machine, o.path, o.name)?.is_some() {
            return Ok(("locked", "Уже задано политикой"));
        }
        if !["Professional", "ProfessionalN", "ProfessionalWorkstation", "Education", "Enterprise"].contains(&word(WINDOWS, "EditionID").as_str()) {
            return Ok(("locked", "Для Windows Pro, Enterprise и Education"));
        }
    }
    // UCPD, a driver of Windows, refuses this value to every program, whatever its rights. Pulse does not get around it.
    if o.id == "widgets" && current != Some(o.target) && read(machine, &format!(r"{SERVICES}\UCPD"), "Start")?.is_some_and(|start| start < 4) {
        return Ok(("locked", "Закрыто защитой Windows"));
    }
    if o.id == "integrity" {
        if !integrity_runs() {
            return Ok(("absent", "Не включена"));
        }
        if read(machine, o.path, "Locked")? == Some(1) {
            return Ok(("locked", "Закреплено в BIOS"));
        }
    }
    // Two groups of cores: Windows must be free to park the one without the cache.
    let processor = word(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString");
    if o.id == "powerMode" && ["7900X3D", "7950X3D", "9900X3D", "9950X3D"].iter().any(|name| processor.contains(name)) {
        return Ok(("locked", "Замедлит игры на этом процессоре"));
    }
    if o.id == "preload" && word(&format!(r"{EXPLORER}\Folder\ShouldPrelaunchFileExplorer"), "ValueName") != o.name {
        return Ok(("locked", "Нет в этой сборке Windows"));
    }
    let minimum_build = match o.id {
        "start" | "seconds" => 22621,
        "endTask" | "noCombine" => 22631,
        "compact" | "startLeft" | "snapFlyout" => 22000,
        "restartApps" => 19041,
        _ => 0,
    };
    if word(WINDOWS, "CurrentBuildNumber").parse().unwrap_or(0) < minimum_build {
        return Ok(("locked", "Недоступно в этой версии Windows"));
    }
    Ok(match current {
        Some(NOT_SET) => ("locked", "Нестандартное значение"), // could not be told from "was not set" in the journal
        Some(n) if n == o.target => ("set", "Уже задано"),
        Some(_) => ("apply", "Доступно"),
        None => ("apply", "По умолчанию"),
    })
}

fn original(saved: u32) -> Option<u32> {
    (saved != NOT_SET).then_some(saved)
}

/// Without the services and tasks this Windows does not have.
fn rows(pc: &Pc) -> Vec<Row> {
    OPTIONS.iter().filter_map(|o| {
        let (state, detail, setting) = inspect(pc, o).and_then(|(state, detail)| {
            let current = pc.read(o)?.map_or("не задано".into(), text);
            let whole = match o.place {
                User => format!(r"HKCU\{}\{}", o.path, o.name),
                Machine => format!(r"HKLM\{}\{}", o.path, o.name),
                Service => format!("Служба {}, тип запуска", o.name),
                Task => format!("Задание {}", o.name),
                Own(..) => o.name.into(),
            };
            Ok((state, detail.into(), format!("{whole}  ·  {current} → {}", o.target)))
        }).unwrap_or_else(|e| ("locked", e, String::new()));
        (state != "absent").then_some(Row { id: o.id, group: o.group, title: o.title, hint: o.hint, state, detail, setting, mark: mark(pc, o.id) })
    }).collect()
}

fn mark(pc: &Pc, id: &str) -> &'static str {
    let insider = || pc.machine.open_subkey(r"SOFTWARE\Microsoft\WindowsSelfHost\Applicability").and_then(|key| key.get_value::<String, _>("BranchName")).is_ok_and(|name| !name.is_empty());
    match id {
        // Their policies do not stop the apps, «Оптимизация» removes those. What it has set before can still be undone there.
        "widgets" | "phoneLink" if read(&pc.user, JOURNAL, id) != Ok(None) => "ask",
        "diagTrack" | "diagnostics" if insider() => "ask", // no new builds without them
        _ if JUNK.contains(&id) => "junk",
        _ if ASK.contains(&id) => "ask",
        _ => "",
    }
}

fn change(pc: &Pc, id: &str, undo: bool) -> Res<()> {
    let o = OPTIONS.iter().find(|o| o.id == id).ok_or("Неизвестная настройка.")?;
    let current = pc.read(o)?;
    if inspect(pc, o)?.0 != if undo { "undo" } else { "apply" } {
        return Err("Состояние изменилось. Проверьте настройку.".into());
    }
    write(&create(&pc.user, JOURNAL)?, o, current, undo, &|| pc.read(o), &|value| pc.put(o, value))
}

/// All that can be changed at this moment; one that fails does not stop the others. How many were changed, and what went wrong.
fn change_many(pc: &Pc, ids: &[&str], undo: bool) -> (usize, Vec<String>) {
    let wanted = if undo { "undo" } else { "apply" };
    let (mut done, mut failed) = (0, vec![]);
    for o in OPTIONS.iter().filter(|o| ids.contains(&o.id)) {
        match inspect(pc, o) {
            Ok((state, _)) if state != wanted => {}
            Ok(_) => match change(pc, o.id, undo) {
                Ok(()) => done += 1,
                Err(e) => failed.push(format!("{}: {e}", o.title)),
            },
            Err(e) => failed.push(format!("{}: {e}", o.title)),
        }
    }
    (done, failed)
}

type Read<'a> = &'a dyn Fn() -> Res<Option<u32>>;
type Put<'a> = &'a dyn Fn(Option<u32>) -> Res<()>;

fn write(journal: &RegKey, o: &Setting, current: Option<u32>, undo: bool, now: Read, put: Put) -> Res<()> {
    let next = if undo { original(read(journal, "", o.id)?.ok_or("Нет копии")?) } else { Some(o.target) };
    if now()? != current {
        return Err("Настройка изменилась во время записи.".into());
    }
    if !undo {
        journal.set_value(o.id, &current.unwrap_or(NOT_SET)).map_err(text)?;
        unsafe { RegFlushKey(HKEY(journal.raw_handle())) }.ok().map_err(|e| e.message())?;
    }
    if let Err(e) = put(next) {
        if !undo && now() == Ok(current) {
            let _ = journal.delete_value(o.id);
        }
        return Err(e);
    }
    if now()? != next {
        return Err("Проверьте политику Windows.".into());
    }
    if undo { journal.delete_value(o.id).map_err(text) } else { Ok(()) }
}

/// Apps of the Store that Windows starts again whenever it likes: the family, and the name in the Store.
const WIDGETS: &[(&str, &str)] = &[("MicrosoftWindows.Client.WebExperience_cw5n1h2txyewy", "Windows Web Experience Pack"), ("Microsoft.StartExperiencesApp_8wekyb3d8bbwe", "Start Experiences App"),
    ("Microsoft.WidgetsPlatformRuntime_8wekyb3d8bbwe", "Widgets Platform Runtime")];
const PHONE: &[(&str, &str)] = &[("Microsoft.YourPhone_8wekyb3d8bbwe", "Phone Link"), ("MicrosoftWindows.CrossDevice_cw5n1h2txyewy", "Cross Device Experience Host")];

/// 1: this user has at least one of them.
fn apps(list: &[(&str, &str)]) -> Res<Option<u32>> {
    Ok(Some(list.iter().any(|(family, _)| package(family).is_some()).into()))
}

/// Only for this user. Back they come from what Windows still has on the disk; for the rest the page of the Store opens.
fn set_apps(list: &[(&str, &str)], on: u32) -> Res<()> {
    let manager = PackageManager::new().map_err(|e| e.message())?;
    let mut lost = vec![];
    for (family, name) in list {
        match package(family) {
            Some(package) if on == 0 => deployed(manager.RemovePackageAsync(&package)).map_err(|e| format!("{name}: {e}"))?,
            None if on != 0 && deployed(manager.RegisterPackageByFamilyNameAndOptionalPackagesAsync(&HSTRING::from(*family), None, DeploymentOptions::None, None, None)).is_err() => lost.push((family, *name)),
            _ => {}
        }
    }
    let Some((family, _)) = lost.first() else { return Ok(()) };
    let _ = open((format!("ms-windows-store://pdp/?PFN={family}"), String::new()));
    Err(format!("Windows не хранит файлы этих приложений, установите их в Microsoft Store: {}", lost.iter().map(|(_, name)| *name).collect::<Vec<_>>().join(", ")))
}

fn deployed(work: windows::core::Result<IAsyncOperationWithProgress<DeploymentResult, DeploymentProgress>>) -> Res<()> {
    let result = work.and_then(|work| work.get()).map_err(|e| e.message())?;
    match result.ExtendedErrorCode() {
        Ok(code) if code.is_ok() => Ok(()),
        Ok(code) => Err(format!("{} (код 0x{:08X})", code.message(), code.0)),
        Err(e) => Err(e.message()),
    }
}

/// 0 balanced, 1 the best efficiency, 2 the best performance; None: this Windows has no modes, or not with this plan.
fn power_mode() -> Res<Option<u32>> {
    let balanced = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
    let mut plan = std::ptr::null_mut();
    let active = unsafe {
        PowerGetActiveScheme(None, &mut plan).ok().map_err(|e| e.message())?;
        let active = *plan;
        let _ = LocalFree(HLOCAL(plan.cast()));
        active
    };
    let Some(get) = power_function(s!("PowerGetUserConfiguredACPowerMode")).filter(|_| active == balanced) else { return Ok(None) };
    let mut mode = GUID::zeroed();
    if unsafe { get(&mut mode) } != 0 {
        return Err("Windows не отдаёт режим питания".into());
    }
    POWER_MODES.iter().position(|known| *known == mode.to_u128()).map(|i| Some(i as u32)).ok_or("Нестандартное значение".into())
}

const POWER_MODES: [u128; 3] = [0, 0x961cc777_2547_4f9d_8174_7d86181b8a7a, 0xded574b5_45a0_4f42_8737_46345c09c238];

fn set_power_mode(mode: u32) -> Res<()> {
    let set = power_function(s!("PowerSetUserConfiguredACPowerMode")).ok_or("Нет в этой сборке Windows")?;
    match unsafe { set(&mut GUID::from_u128(POWER_MODES[mode as usize])) } {
        0 => Ok(()),
        code => Err(format!("Windows не приняла режим питания (код {code})")),
    }
}

/// Windows 11 has them, the crate does not.
fn power_function(name: PCSTR) -> Option<unsafe extern "system" fn(*mut GUID) -> u32> {
    let found = unsafe { GetProcAddress(library(w!("powrprof.dll"))?, name) }?;
    // SAFETY: both functions take a pointer to one GUID and return a code of Win32.
    Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut GUID) -> u32>(found) })
}

/// 1: the pointer goes further when the hand is faster, as Windows sets it.
fn mouse() -> Res<Option<u32>> {
    let mut speed = [0i32; 3];
    unsafe { SystemParametersInfoW(SPI_GETMOUSE, 0, Some(speed.as_mut_ptr().cast()), Default::default()) }.map_err(|e| e.message())?;
    match speed {
        [0, 0, 0] => Ok(Some(0)),
        [6, 10, 1] => Ok(Some(1)),
        _ => Err("Нестандартное значение".into()),
    }
}

fn set_mouse(on: u32) -> Res<()> {
    let mut speed = if on == 0 { [0i32; 3] } else { [6, 10, 1] };
    unsafe { SystemParametersInfoW(SPI_SETMOUSE, 0, Some(speed.as_mut_ptr().cast()), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) }.map_err(|e| e.message())
}

fn sticky_keys() -> Res<STICKYKEYS> {
    let mut keys = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, ..Default::default() };
    unsafe { SystemParametersInfoW(SPI_GETSTICKYKEYS, keys.cbSize, Some((&raw mut keys).cast()), Default::default()) }.map_err(|e| e.message())?;
    Ok(keys)
}

/// 1: five presses of Shift turn them on.
fn sticky() -> Res<Option<u32>> {
    let flags = sticky_keys()?.dwFlags;
    if flags.contains(SKF_STICKYKEYSON) {
        return Err("Вы пользуетесь залипанием клавиш".into());
    }
    Ok(Some(flags.contains(SKF_HOTKEYACTIVE).into()))
}

fn set_sticky(on: u32) -> Res<()> {
    let mut keys = sticky_keys()?;
    keys.dwFlags = if on == 0 { keys.dwFlags & !SKF_HOTKEYACTIVE } else { keys.dwFlags | SKF_HOTKEYACTIVE };
    unsafe { SystemParametersInfoW(SPI_SETSTICKYKEYS, keys.cbSize, Some((&raw mut keys).cast()), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) }.map_err(|e| e.message())
}

const DIRECTX: (&str, &str) = (r"Software\Microsoft\DirectX\UserGpuPreferences", "DirectXUserGlobalSettings");
const WINDOWED: &str = "SwapEffectUpgradeEnable=";

fn directx() -> Res<String> {
    match RegKey::predef(HKEY_CURRENT_USER).open_subkey(DIRECTX.0).and_then(|key| key.get_value::<String, _>(DIRECTX.1)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        value => value.map_err(text),
    }
}

/// Windows keeps it in one line with other settings of DirectX: «a=1;b=0;». 2: it is not there.
fn windowed() -> Res<Option<u32>> {
    Ok(Some(directx()?.split(';').find_map(|part| part.strip_prefix(WINDOWED)).map_or(2, |on| (on == "1").into())))
}

fn set_windowed(on: u32) -> Res<()> {
    let (key, line) = (create(&RegKey::predef(HKEY_CURRENT_USER), DIRECTX.0)?, with_windowed(&directx()?, on));
    if line.is_empty() { key.delete_value(DIRECTX.1) } else { key.set_value(DIRECTX.1, &line) }.map_err(text)
}

fn with_windowed(line: &str, on: u32) -> String {
    let rest: String = line.split(';').filter(|part| !part.is_empty() && !part.starts_with(WINDOWED)).map(|part| format!("{part};")).collect();
    if on == 2 { rest } else { format!("{rest}{WINDOWED}{on};") }
}

/// The registry says what is wished for, the kernel what is.
fn integrity_runs() -> bool {
    const CODE_INTEGRITY: i32 = 103;
    const RUNS: u32 = 0x400;
    let mut answer = [8u32, 0]; // its length, the flags
    unsafe { NtQuerySystemInformation(CODE_INTEGRITY, answer.as_mut_ptr().cast(), 8, &mut 0) == 0 && answer[1] & RUNS != 0 }
}

/// The next start of Windows takes it into account; one that runs is asked to stop at once, and it may refuse.
fn put_service(name: &str, start: u32) -> Res<()> {
    unsafe {
        let manager = Owned::new(OpenSCManagerW(None, None, SC_MANAGER_CONNECT).map_err(|e| e.message())?);
        let service = Owned::new(OpenServiceW(*manager, &HSTRING::from(name), SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_STOP).map_err(|e| e.message())?);
        let same = PCWSTR::null();
        ChangeServiceConfigW(*service, ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE), SERVICE_START_TYPE(start), SERVICE_ERROR(SERVICE_NO_CHANGE), same, same, None, same, same, same, same).map_err(|e| e.message())?;
        let _ = if start == SERVICE_AUTO_START.0 { StartServiceW(*service, None) } else { ControlService(*service, SERVICE_CONTROL_STOP, &mut SERVICE_STATUS::default()) };
    }
    Ok(())
}

/// None: there is no such task.
fn task(path: &str, switch: Option<bool>) -> Res<Option<bool>> {
    const NO_FILE: i32 = 0x8007_0002_u32 as i32;
    const NO_FOLDER: i32 = 0x8007_0003_u32 as i32;
    let work = || unsafe {
        let task = scheduler()?.1.GetTask(&BSTR::from(path))?;
        if let Some(on) = switch {
            task.SetEnabled(VARIANT_BOOL::from(on))?;
        }
        task.Enabled()
    };
    match on_com_thread(work)? {
        Ok(on) => Ok(Some(on.as_bool())),
        Err(e) if matches!(e.code().0, NO_FILE | NO_FOLDER) => Ok(None),
        Err(e) => Err(e.message()),
    }
}

/// Where Windows itself shows the setting: a program with arguments, or an address of Settings or of Windows Security.
fn page(id: &str) -> Res<(String, String)> {
    let system = |name: &str| format!(r"{}\{name}", system_directory());
    let console = |name| Ok((system("mmc.exe"), format!("\"{}\"", system(name))));
    match OPTIONS.iter().find(|o| o.id == id).map(|o| o.place) {
        Some(Service) => return console("services.msc"),
        Some(Task) => return console("taskschd.msc"),
        _ => {}
    }
    let (file, arguments) = match id {
        "animate" => return Ok((system("SystemPropertiesPerformance.exe"), String::new())),
        "extensions" | "hidden" | "thispc" | "sync" | "separate" | "merge" | "icons" | "path" | "compact"
            | "checks" | "folders" | "preload" | "navExpand" | "recentFiles" | "frequentFolders" => return Ok((system("control.exe"), "folders".into())),
        "ducking" => return Ok((system("control.exe"), "mmsys.cpl,,3".into())),
        "mouse" => return Ok((system("control.exe"), "main.cpl,,2".into())),
        "fastStart" => return Ok((system("control.exe"), "/name Microsoft.PowerOptions /page pageGlobalSettings".into())),
        "services" => return console("services.msc"),
        "edgeBoost" | "edgeBackground" => {
            let edge = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe")
                .and_then(|key| key.get_value::<String, _>("")).map_err(|_| "Microsoft Edge не найден.")?;
            return Ok((edge.trim_matches('"').into(), "edge://settings/system".into()));
        }
        "adId" | "settings" | "settings2" | "settings3" | "launches" | "languages" => ("ms-settings:privacy-general", ""),
        "diagnostics" | "personal" | "privacy" | "feedback" | "errorReports" | "inkSend" => ("ms-settings:privacy-feedback", ""),
        "speech" => ("ms-settings:privacy-speech", ""),
        // Not privacy-activityhistory: new builds of Windows have no such page and open nothing.
        "activity" | "activityKeep" | "activitySend" => ("ms-settings:privacy", ""),
        "inkWords" | "typeWords" => ("ms-settings:privacy-speechtyping", ""),
        "start" | "recentDocs" => ("ms-settings:personalization-start", ""),
        "webSearch" | "searchArt" => ("ms-settings:search-permissions", ""),
        "record" | "capture" => ("ms-settings:gaming-gamedvr", ""),
        "game" => ("ms-settings:gaming-gamemode", ""),
        "gamepadBar" => ("ms-settings:gaming-gamebar", ""),
        "transparent" => ("ms-settings:colors", ""),
        "taskview" | "widgets" | "widgetsApp" | "startLeft" | "noCombine" | "seconds" => ("ms-settings:taskbar", ""),
        "altTab" | "snapFlyout" => ("ms-settings:multitasking", ""),
        "tips" | "welcome" | "setup" | "lockAlerts" | "notification" | "silentApps" | "suggested" | "softLanding" | "oemApps" => ("ms-settings:notifications", ""),
        "lockTips" => ("ms-settings:lockscreen", ""),
        "clipboardSync" => ("ms-settings:clipboard", ""),
        "restartApps" => ("ms-settings:signinoptions", ""),
        "startupDelay" => ("ms-settings:startupapps", ""),
        "storageSense" => ("ms-settings:storagepolicies", ""),
        "autoplay" => ("ms-settings:autoplay", ""),
        "snipping" | "sticky" => ("ms-settings:easeofaccess-keyboard", ""),
        "endTask" => ("ms-settings:developers", ""),
        "windowed" | "hags" => ("ms-settings:display-advancedgraphics", ""),
        "phoneLink" | "phoneApp" => ("ms-settings:mobile-devices", ""),
        "resume" => ("ms-settings:appsfeatures", ""),
        // Not ms-settings:windowsdefender, for the same reason.
        "security" | "integrity" => ("windowsdefender:", ""),
        "updates" => ("ms-settings:windowsupdate", ""),
        "delivery" => ("ms-settings:delivery-optimization", ""),
        "power" | "powerMode" => ("ms-settings:powersleep", ""),
        _ => return Err("Неизвестный раздел".into()),
    };
    Ok((file.into(), arguments.into()))
}

/// Never by name through the shell: it looks at HKCU first, where any program can put its own ms-settings: or msedge.exe, and this process
/// would run it as administrator.
pub(crate) fn open((file, arguments): (String, String)) -> Res<()> {
    if std::path::Path::new(&file).is_absolute() {
        return std::process::Command::new(file).raw_arg(arguments).spawn().map(drop).map_err(text);
    }
    let app = match file.split(':').next() {
        Some("ms-settings") => "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
        Some("windowsdefender") => "Microsoft.SecHealthUI_8wekyb3d8bbwe!SecHealthUI",
        Some("ms-windows-store") => "Microsoft.WindowsStore_8wekyb3d8bbwe!App",
        _ => return Err("Неизвестный раздел".into()),
    };
    let activate = || unsafe {
        let manager: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_INPROC_SERVER)?;
        let _ = CoAllowSetForegroundWindow(&manager, None);
        // As an address and not as an argument: Settings opens its first page then.
        let address: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(&file), None)?;
        let addresses: IShellItemArray = SHCreateShellItemArrayFromShellItem(&address)?;
        manager.ActivateForProtocol(&HSTRING::from(app), &addresses)
    };
    on_com_thread(|| activate().map(drop).map_err(|e: windows::core::Error| e.message()))?
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let pc = Pc { user: RegKey::predef(HKEY_CURRENT_USER), machine: RegKey::predef(HKEY_LOCAL_MACHINE), put_service: &put_service, task: &task };
    let id = m["id"].as_str().unwrap_or_default();
    Some(match op {
        "tweakRows" => Ok(json!(rows(&pc))),
        "tweakChange" => change(&pc, id, m["undo"] == true).map(Value::from),
        // {done, failed}
        "tweakMany" => {
            let (done, failed) = change_many(&pc, &m["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>(), m["undo"] == true);
            Ok(json!({ "done": done, "failed": failed }))
        }
        "tweakPage" => page(id).and_then(open).map(Value::from),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    fn find(id: &str) -> &'static Setting {
        OPTIONS.iter().find(|o| o.id == id).unwrap()
    }

    #[test]
    fn every_option_has_a_page_and_its_own_id() {
        for (i, o) in OPTIONS.iter().enumerate() {
            let (file, _) = page(o.id).unwrap();
            assert!(file.starts_with("ms-settings:") || file.starts_with("windowsdefender:") || std::path::Path::new(&file).is_file(), "{file}: never a name for the shell to look up");
            assert!(OPTIONS[..i].iter().all(|other| other.id != o.id), "{}", o.id);
        }
        assert!(page("").is_err() && page("cmd.exe").is_err());
    }

    #[test]
    fn what_optimization_does_is_known_and_said_once() {
        for id in JUNK.iter().chain(ASK) {
            assert_eq!(JUNK.iter().chain(ASK).filter(|other| *other == id).count(), 1, "{id}");
            find(id);
        }
    }

    #[test]
    fn other_settings_of_directx_stay() {
        assert_eq!(with_windowed("", 1), "SwapEffectUpgradeEnable=1;");
        assert_eq!(with_windowed("VRROptimizeEnable=0;SwapEffectUpgradeEnable=0;AutoHDREnable=1", 1), "VRROptimizeEnable=0;AutoHDREnable=1;SwapEffectUpgradeEnable=1;");
        assert_eq!((with_windowed("SwapEffectUpgradeEnable=1;", 2), with_windowed("a=1;SwapEffectUpgradeEnable=1;", 2)), (String::new(), "a=1;".into()));
    }

    /// Asks Windows for an app that does not exist: both calls get through and nothing changes.
    #[test]
    #[ignore]
    fn windows_answers_about_apps() {
        let manager = PackageManager::new().unwrap();
        let none = HSTRING::from("Pulse.NoSuchApp_1.0.0.0_x64__8wekyb3d8bbwe");
        println!("remove: {}", deployed(manager.RemovePackageAsync(&none)).unwrap_err());
        let family = HSTRING::from("Pulse.NoSuchApp_8wekyb3d8bbwe");
        println!("return: {}", deployed(manager.RegisterPackageByFamilyNameAndOptionalPackagesAsync(&family, None, DeploymentOptions::None, None, None)).unwrap_err());
        for (family, name) in WIDGETS.iter().chain(PHONE) {
            println!("{name}: {:?}", package(family));
        }
    }

    /// Writes what is there already: Windows takes the calls and nothing changes.
    #[test]
    #[ignore]
    fn windows_takes_the_same_values() {
        for (name, read, put) in [("power mode", power_mode as fn() -> _, set_power_mode as fn(u32) -> _), ("mouse", mouse, set_mouse), ("sticky keys", sticky, set_sticky)] {
            let now = read().unwrap();
            println!("{name}: {now:?}");
            if let Some(value) = now {
                put(value).unwrap();
            }
            assert_eq!(read().unwrap(), now, "{name}");
        }
    }

    /// Only reads.
    #[test]
    #[ignore]
    fn the_real_settings() {
        let pc = Pc { user: RegKey::predef(HKEY_CURRENT_USER), machine: RegKey::predef(HKEY_LOCAL_MACHINE), put_service: &put_service, task: &task };
        for row in rows(&pc).iter().filter(|row| !row.mark.is_empty()) {
            println!("{} | {} | {} | {} | {}", row.mark, row.state, row.id, row.detail, row.setting);
        }
        println!("memory integrity runs: {}", integrity_runs());
    }

    /// Opens the pages named in PULSE_PAGES, or prints the addresses of all.
    #[test]
    #[ignore]
    fn the_real_pages() {
        let Ok(wanted) = std::env::var("PULSE_PAGES") else {
            let ids = ["taskview", "privacy", "notification", "delivery", "power", "security", "updates"].into_iter().chain(OPTIONS.iter().map(|o| o.id));
            let files: std::collections::BTreeSet<_> = ids.map(|id| page(id).unwrap().0).filter(|file| !std::path::Path::new(file).is_absolute()).collect();
            return println!("{}", files.into_iter().collect::<Vec<_>>().join(" "));
        };
        for file in wanted.split(' ') {
            open((file.into(), String::new())).unwrap();
        }
    }

    #[test]
    fn a_page_that_does_not_open_is_an_error() {
        for file in ["pulse-no-such-program.exe", r"C:\pulse-no-such-folder\x.exe"] {
            assert!(!open((file.into(), String::new())).unwrap_err().is_empty());
        }
    }

    #[test]
    fn a_change_is_journaled_checked_and_undone() {
        let parent = format!(r"Software\PulseTest-{}", std::process::id());
        let current_user = RegKey::predef(HKEY_CURRENT_USER);
        let (root, _) = current_user.create_subkey(format!(r"{parent}\tweaks")).unwrap();
        let hive = |name: &str| root.create_subkey(name).unwrap().0;
        let (user, machine) = (hive("user"), hive("machine"));
        let services = RefCell::new(vec![]);
        let tasks = RefCell::new(HashMap::from([(find("taskCeip").name.to_string(), true)]));
        let pc = Pc {
            user: hive("user"), machine: hive("machine"),
            put_service: &|name, start| {
                services.borrow_mut().push((name.to_string(), start));
                create(&machine, &format!(r"{SERVICES}\{name}"))?.set_value("Start", &start).map_err(text)
            },
            task: &|path, switch| Ok(tasks.borrow_mut().get_mut(path).map(|on| { *on = switch.unwrap_or(*on); *on })),
        };
        let (windows, _) = machine.create_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        windows.set_value("CurrentBuildNumber", &"22000").unwrap();
        windows.set_value("EditionID", &"Core").unwrap();
        let (explorer, _) = user.create_subkey(EXPLORER).unwrap();
        let state = |id: &str| {
            let row = rows(&pc).into_iter().find(|r| r.id == id).unwrap();
            (row.state, row.detail)
        };
        let is = |id: &str, state_wanted: &str, detail: &str| assert_eq!(state(id), (state_wanted, detail.to_string()), "{id}");
        let saved = |id: &str| read(&user, JOURNAL, id).unwrap();
        let value = |name: &str| read(&user, EXPLORER, name).unwrap();

        // A value that existed.
        explorer.set_value("HideFileExt", &1u32).unwrap();
        is("extensions", "apply", "Доступно");
        assert!(change(&pc, "extensions", true).is_err(), "nothing to undo yet");
        change(&pc, "extensions", false).unwrap();
        is("extensions", "undo", "Применено через Pulse");
        assert_eq!((value("HideFileExt"), saved("extensions")), (Some(0), Some(1)));
        assert!(change(&pc, "extensions", false).is_err(), "the journal is never overwritten");
        change(&pc, "extensions", true).unwrap();
        assert_eq!((value("HideFileExt"), saved("extensions")), (Some(1), None));

        // A value that did not.
        is("hidden", "apply", "По умолчанию");
        change(&pc, "hidden", false).unwrap();
        assert_eq!((value("Hidden"), saved("hidden")), (Some(1), Some(NOT_SET)));
        change(&pc, "hidden", true).unwrap();
        assert_eq!((value("Hidden"), saved("hidden")), (None, None));

        // Changed outside Pulse: left alone until it is the original again.
        change(&pc, "hidden", false).unwrap();
        explorer.set_value("Hidden", &2u32).unwrap();
        is("hidden", "locked", "Изменено вне Pulse");
        assert!(change(&pc, "hidden", true).is_err() && value("Hidden") == Some(2));
        explorer.delete_value("Hidden").unwrap();
        is("hidden", "undo", "Исходное значение уже восстановлено");
        change(&pc, "hidden", true).unwrap();
        assert_eq!(saved("hidden"), None);

        // Values Pulse does not know.
        explorer.set_value("LaunchTo", &5u32).unwrap();
        is("thispc", "locked", "Нестандартное значение");
        explorer.set_value("LaunchTo", &"1").unwrap();
        is("thispc", "locked", "Нестандартное значение");
        assert!(change(&pc, "thispc", false).is_err());
        assert_eq!(explorer.get_value::<String, _>("LaunchTo").unwrap(), "1");
        explorer.set_value("LaunchTo", &NOT_SET).unwrap();
        is("thispc", "locked", "Нестандартное значение");
        explorer.set_value("LaunchTo", &1u32).unwrap();
        is("thispc", "set", "Уже задано");

        // A failed write: a read-only key refuses it, another key hides it.
        let (journal, _) = user.create_subkey(JOURNAL).unwrap();
        let fails = |id: &str, current, undo, put: Put| write(&journal, find(id), current, undo, &|| pc.read(find(id)), put);
        assert!(fails("hidden", None, false, &|_| Err("no".into())).is_err());
        assert_eq!((value("Hidden"), saved("hidden")), (None, None), "the journal is rolled back");
        assert_eq!(fails("hidden", Some(0), false, &|_| Ok(())).unwrap_err(), "Настройка изменилась во время записи.");
        assert_eq!(fails("hidden", None, false, &|_| Ok(())).unwrap_err(), "Проверьте политику Windows.");
        change(&pc, "extensions", false).unwrap();
        assert!(fails("extensions", Some(0), true, &|_| Err("no".into())).is_err());
        assert_eq!((value("HideFileExt"), saved("extensions")), (Some(0), Some(1)), "a failed undo keeps the journal");

        // What this Windows does not have.
        is("seconds", "locked", "Недоступно в этой версии Windows");
        is("compact", "apply", "По умолчанию");
        is("preload", "locked", "Нет в этой сборке Windows");
        is("diagnostics", "locked", "Для Windows Pro, Enterprise и Education");
        windows.set_value("EditionID", &"Professional").unwrap();
        is("diagnostics", "apply", "По умолчанию");
        machine.create_subkey(POLICY).unwrap().0.set_value("AllowTelemetry", &3u32).unwrap();
        is("diagnostics", "locked", "Уже задано политикой");

        // A setting of the whole PC: the value goes to HKLM, the journal stays with the user, the rest of the key is left alone.
        let (system, _) = machine.create_subkey(SYSTEM).unwrap();
        system.set_value("EnableSmartScreen", &0u32).unwrap();
        let feed = |hive: &RegKey| read(hive, SYSTEM, "EnableActivityFeed").unwrap();
        change(&pc, "activity", false).unwrap();
        is("activity", "undo", "Применено через Pulse");
        assert_eq!((feed(&machine), feed(&user), saved("activity")), (Some(0), None, Some(NOT_SET)));
        assert!(rows(&pc).iter().any(|r| r.id == "activity" && r.setting.starts_with(r"HKLM\")));
        change(&pc, "activity", true).unwrap();
        assert_eq!((feed(&machine), saved("activity"), read(&machine, SYSTEM, "EnableSmartScreen").unwrap()), (None, None, Some(0)));
        system.set_value("EnableActivityFeed", &1u32).unwrap();
        is("activity", "locked", "Уже задано политикой");

        // A service: only an existing one, never one that is stricter already, and the start comes back.
        let start = |name: &str| read(&machine, &format!(r"{SERVICES}\{name}"), "Start").unwrap();
        assert!(rows(&pc).iter().all(|r| r.id != "printing"));
        assert!(change(&pc, "printing", false).is_err());
        for (name, start) in [("Spooler", 2u32), ("MapsBroker", 4)] {
            machine.create_subkey(format!(r"{SERVICES}\{name}")).unwrap().0.set_value("Start", &start).unwrap();
        }
        is("maps", "set", "Уже отключено");
        change(&pc, "printing", false).unwrap();
        assert_eq!((start("Spooler"), saved("printing")), (Some(4), Some(2)));
        change(&pc, "printing", true).unwrap();
        assert_eq!((start("Spooler"), saved("printing")), (Some(2), None));
        assert_eq!(*services.borrow(), [("Spooler".to_string(), 4), ("Spooler".to_string(), 2)]);

        // Many at once: what cannot be changed is passed over, what fails does not stop the others.
        let failing = Pc { put_service: &|_, _| Err("нет доступа".into()), user: hive("user"), machine: hive("machine"), task: pc.task };
        let ids = ["printing", "taskCeip", "maps", "compact", "taskUsb", "no such"];
        assert_eq!(change_many(&failing, &ids, false), (2, vec!["Отключить печать: нет доступа".to_string()]));
        assert_eq!((saved("printing"), saved("taskCeip"), saved("compact")), (None, Some(1), Some(NOT_SET)));
        assert_eq!(state("taskCeip"), ("undo", "Применено через Pulse".into()));
        assert_eq!(change_many(&pc, &ids, false), (1, vec![]), "only the one that has failed before");
        assert_eq!(change_many(&pc, &ids, true), (3, vec![]));
        assert_eq!((start("Spooler"), tasks.borrow().values().copied().collect::<Vec<_>>(), saved("taskCeip")), (Some(2), vec![true], None));

        // A driver of Windows guards the widgets.
        is("widgets", "apply", "По умолчанию");
        let (guard, _) = machine.create_subkey(format!(r"{SERVICES}\UCPD")).unwrap();
        guard.set_value("Start", &1u32).unwrap();
        is("widgets", "locked", "Закрыто защитой Windows");
        assert_eq!(change_many(&pc, &["widgets"], false), (0, vec![]), "not even tried");
        guard.set_value("Start", &4u32).unwrap();
        is("widgets", "apply", "По умолчанию");

        // The policies of the widgets and of the phone are offered no more, only undone. Builds of Insider are asked about.
        assert_eq!((mark(&pc, "widgets"), mark(&pc, "phoneLink"), mark(&pc, "diagTrack"), mark(&pc, "extensions")), ("", "", "junk", ""));
        change(&pc, "phoneLink", false).unwrap();
        assert_eq!((state("phoneLink").0, mark(&pc, "phoneLink")), ("undo", "ask"));
        change(&pc, "phoneLink", true).unwrap();
        machine.create_subkey(r"SOFTWARE\Microsoft\WindowsSelfHost\Applicability").unwrap().0.set_value("BranchName", &"Dev").unwrap();
        assert_eq!(mark(&pc, "diagTrack"), "ask");

        current_user.delete_subkey_all(format!(r"{parent}\tweaks")).unwrap();
        let _ = current_user.delete_subkey(&parent); // stays while another test has a key there
    }
}
