//! «Настройки Windows»: known DWORD settings of the user and one of the whole PC, their journal, and the pages where Windows itself shows them. The page supplies only an id.
use crate::disk::Res;
use crate::programs::on_com_thread;
use crate::removal::system_directory;
use serde::Serialize;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoAllowSetForegroundWindow, CoCreateInstance};
use windows::Win32::System::Registry::{HKEY, RegFlushKey};
use windows::Win32::UI::Shell::{AO_NONE, ApplicationActivationManager, IApplicationActivationManager};
use windows::core::{HSTRING, w};
use winreg::RegKey;
use winreg::enums::*;

/// Original values by option id; 4 = was not set.
const JOURNAL: &str = r"Software\Pulse\TweaksV1";
const NOT_SET: u32 = 4;
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const CONTENT: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";
const POLICY: &str = r"Software\Policies\Microsoft\Windows\DataCollection";

/// The one key of the whole PC (HKLM): Windows has no switch of the user for it.
const SYSTEM: &str = r"Software\Policies\Microsoft\Windows\System";
const INK: &str = r"Software\Microsoft\InputPersonalization";

const ADS: &str = "Реклама и рекомендации";
const PRIVATE: &str = "Конфиденциальность";
const DESKTOP: &str = "Рабочий стол и панель задач";
const FILES: &str = "Проводник";
const STARTUP: &str = "Вход в Windows и устройства";
const GAMES: &str = "Игры и фоновые задачи";
const SPEED: &str = "Скорость и память";
const SEARCH: &str = "Поиск и меню «Пуск»";

struct Setting {
    id: &'static str,
    group: &'static str,
    title: &'static str,
    hint: &'static str,
    path: &'static str,
    name: &'static str,
    target: u32,
}

const fn option(id: &'static str, group: &'static str, title: &'static str, hint: &'static str, path: &'static str, name: &'static str, target: u32) -> Setting {
    Setting { id, group, title, hint, path, name, target }
}

static OPTIONS: [Setting; 60] = [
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
    option("activity", PRIVATE, "Отключить журнал действий",
        "Windows перестанет записывать, какие приложения, файлы и сайты вы открывали, и отправлять этот список в Microsoft. Действует для всех пользователей ПК. Переключатель в «Параметрах» может стать недоступен до отката.",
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

fn hive<'a>(user: &'a RegKey, machine: &'a RegKey, o: &Setting) -> &'a RegKey {
    if o.path == SYSTEM { machine } else { user }
}

fn inspect(user: &RegKey, machine: &RegKey, o: &Setting) -> Res<(&'static str, &'static str)> {
    let (current, saved) = (read(hive(user, machine, o), o.path, o.name)?, read(user, JOURNAL, o.id)?);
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
    if o.path == SYSTEM && current.is_some() {
        return Ok(("locked", "Уже задано политикой"));
    }
    if o.path == POLICY {
        if current.is_some() || read(machine, o.path, o.name)?.is_some() {
            return Ok(("locked", "Уже задано политикой"));
        }
        if !["Professional", "ProfessionalN", "ProfessionalWorkstation", "Education", "Enterprise"].contains(&word(WINDOWS, "EditionID").as_str()) {
            return Ok(("locked", "Для Windows Pro, Enterprise и Education"));
        }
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

fn rows(user: &RegKey, machine: &RegKey) -> Vec<Row> {
    OPTIONS.iter().map(|o| {
        let (state, detail, setting) = inspect(user, machine, o).and_then(|(state, detail)| {
            let current = read(hive(user, machine, o), o.path, o.name)?.map_or("не задано".into(), text);
            let root = if o.path == SYSTEM { "HKLM" } else { "HKCU" };
            Ok((state, detail.into(), format!(r"{root}\{}\{}  ·  {current} → {}", o.path, o.name, o.target)))
        }).unwrap_or_else(|e| ("locked", e, String::new()));
        Row { id: o.id, group: o.group, title: o.title, hint: o.hint, state, detail, setting }
    }).collect()
}

fn change(user: &RegKey, machine: &RegKey, id: &str, undo: bool) -> Res<()> {
    let o = OPTIONS.iter().find(|o| o.id == id).ok_or("Неизвестная настройка.")?;
    let hive = hive(user, machine, o);
    let current = read(hive, o.path, o.name)?;
    if inspect(user, machine, o)?.0 != if undo { "undo" } else { "apply" } {
        return Err("Состояние изменилось. Проверьте настройку.".into());
    }
    let create = |hive: &RegKey, path| hive.create_subkey_with_flags(path, KEY_READ | KEY_WRITE).map(|(key, _)| key).map_err(text);
    let (journal, key) = (create(user, JOURNAL)?, create(hive, o.path)?);
    write(hive, &journal, &key, o, current, undo)
}

fn write(hive: &RegKey, journal: &RegKey, key: &RegKey, o: &Setting, current: Option<u32>, undo: bool) -> Res<()> {
    let next = if undo { original(read(journal, "", o.id)?.ok_or("Нет копии")?) } else { Some(o.target) };
    if read(hive, o.path, o.name)? != current {
        return Err("Настройка изменилась во время записи.".into());
    }
    if !undo {
        journal.set_value(o.id, &current.unwrap_or(NOT_SET)).map_err(text)?;
        unsafe { RegFlushKey(HKEY(journal.raw_handle())) }.ok().map_err(|e| e.message())?;
    }
    let written = match next {
        Some(n) => key.set_value(o.name, &n),
        None => key.delete_value(o.name).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) }),
    };
    if let Err(e) = written {
        if !undo && read(hive, o.path, o.name) == Ok(current) {
            let _ = journal.delete_value(o.id);
        }
        return Err(text(e));
    }
    if read(hive, o.path, o.name)? != next {
        return Err("Проверьте политику Windows.".into());
    }
    if undo { journal.delete_value(o.id).map_err(text) } else { Ok(()) }
}

/// Where Windows itself shows the setting: a program with arguments, or a ms-settings: address.
fn page(id: &str) -> Res<(String, String)> {
    let system = |name: &str| format!(r"{}\{name}", system_directory());
    let (file, arguments) = match id {
        "animate" => return Ok((system("SystemPropertiesPerformance.exe"), String::new())),
        "extensions" | "hidden" | "thispc" | "sync" | "separate" | "merge" | "icons" | "path" | "compact"
            | "checks" | "folders" | "preload" | "navExpand" | "recentFiles" | "frequentFolders" => return Ok((system("control.exe"), "folders".into())),
        "ducking" => return Ok((system("control.exe"), "mmsys.cpl,,3".into())),
        "services" => return Ok((system("mmc.exe"), format!("\"{}\"", system("services.msc")))),
        "edgeBoost" | "edgeBackground" => {
            let edge = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe")
                .and_then(|key| key.get_value::<String, _>("")).map_err(|_| "Microsoft Edge не найден.")?;
            return Ok((edge.trim_matches('"').into(), "edge://settings/system".into()));
        }
        "adId" | "settings" | "launches" | "languages" => ("ms-settings:privacy-general", ""),
        "diagnostics" | "personal" | "privacy" | "feedback" | "errorReports" | "inkSend" => ("ms-settings:privacy-feedback", ""),
        "speech" => ("ms-settings:privacy-speech", ""),
        "activity" => ("ms-settings:privacy-activityhistory", ""),
        "inkWords" | "typeWords" => ("ms-settings:privacy-speechtyping", ""),
        "start" | "recentDocs" => ("ms-settings:personalization-start", ""),
        "webSearch" | "searchArt" => ("ms-settings:search-permissions", ""),
        "record" | "capture" => ("ms-settings:gaming-gamedvr", ""),
        "game" => ("ms-settings:gaming-gamemode", ""),
        "gamepadBar" => ("ms-settings:gaming-gamebar", ""),
        "transparent" => ("ms-settings:colors", ""),
        "taskview" | "startLeft" | "noCombine" | "seconds" => ("ms-settings:taskbar", ""),
        "altTab" | "snapFlyout" => ("ms-settings:multitasking", ""),
        "tips" | "welcome" | "setup" | "lockAlerts" | "notification" | "silentApps" => ("ms-settings:notifications", ""),
        "lockTips" => ("ms-settings:lockscreen", ""),
        "clipboardSync" => ("ms-settings:clipboard", ""),
        "restartApps" => ("ms-settings:signinoptions", ""),
        "startupDelay" => ("ms-settings:startupapps", ""),
        "storageSense" => ("ms-settings:storagepolicies", ""),
        "autoplay" => ("ms-settings:autoplay", ""),
        "snipping" => ("ms-settings:easeofaccess-keyboard", ""),
        "endTask" => ("ms-settings:developers", ""),
        "security" => ("ms-settings:windowsdefender", ""),
        "updates" => ("ms-settings:windowsupdate", ""),
        "delivery" => ("ms-settings:delivery-optimization", ""),
        "power" => ("ms-settings:powersleep", ""),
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
    if !file.starts_with("ms-settings:") {
        return Err("Неизвестный раздел".into());
    }
    let activate = || unsafe {
        let manager: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_INPROC_SERVER)?;
        let _ = CoAllowSetForegroundWindow(&manager, None);
        manager.ActivateApplication(w!("windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"), &HSTRING::from(&file), AO_NONE)
    };
    on_com_thread(|| activate().map(drop).map_err(|e: windows::core::Error| e.message()))?
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let (user, machine) = (RegKey::predef(HKEY_CURRENT_USER), RegKey::predef(HKEY_LOCAL_MACHINE));
    let id = m["id"].as_str().unwrap_or_default();
    Some(match op {
        "tweakRows" => Ok(json!(rows(&user, &machine))),
        "tweakChange" => change(&user, &machine, id, m["undo"] == true).map(Value::from),
        "tweakPage" => page(id).and_then(open).map(Value::from),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_option_has_a_page_and_its_own_id() {
        for (i, o) in OPTIONS.iter().enumerate() {
            let (file, _) = page(o.id).unwrap();
            assert!(file.starts_with("ms-settings:") || std::path::Path::new(&file).is_file(), "{file}: never a name for the shell to look up");
            assert!(OPTIONS[..i].iter().all(|other| other.id != o.id), "{}", o.id);
        }
        assert!(page("").is_err() && page("cmd.exe").is_err());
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
        let (windows, _) = machine.create_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        windows.set_value("CurrentBuildNumber", &"22000").unwrap();
        windows.set_value("EditionID", &"Core").unwrap();
        let (explorer, _) = user.create_subkey(EXPLORER).unwrap();
        let state = |id: &str| {
            let row = rows(&user, &machine).into_iter().find(|r| r.id == id).unwrap();
            (row.state, row.detail)
        };
        let is = |id: &str, state_wanted: &str, detail: &str| assert_eq!(state(id), (state_wanted, detail.to_string()), "{id}");
        let saved = |id: &str| read(&user, JOURNAL, id).unwrap();
        let value = |name: &str| read(&user, EXPLORER, name).unwrap();

        // A value that existed.
        explorer.set_value("HideFileExt", &1u32).unwrap();
        is("extensions", "apply", "Доступно");
        assert!(change(&user, &machine, "extensions", true).is_err(), "nothing to undo yet");
        change(&user, &machine, "extensions", false).unwrap();
        is("extensions", "undo", "Применено через Pulse");
        assert_eq!((value("HideFileExt"), saved("extensions")), (Some(0), Some(1)));
        assert!(change(&user, &machine, "extensions", false).is_err(), "the journal is never overwritten");
        change(&user, &machine, "extensions", true).unwrap();
        assert_eq!((value("HideFileExt"), saved("extensions")), (Some(1), None));

        // A value that did not.
        is("hidden", "apply", "По умолчанию");
        change(&user, &machine, "hidden", false).unwrap();
        assert_eq!((value("Hidden"), saved("hidden")), (Some(1), Some(NOT_SET)));
        change(&user, &machine, "hidden", true).unwrap();
        assert_eq!((value("Hidden"), saved("hidden")), (None, None));

        // Changed outside Pulse: left alone until it is the original again.
        change(&user, &machine, "hidden", false).unwrap();
        explorer.set_value("Hidden", &2u32).unwrap();
        is("hidden", "locked", "Изменено вне Pulse");
        assert!(change(&user, &machine, "hidden", true).is_err() && value("Hidden") == Some(2));
        explorer.delete_value("Hidden").unwrap();
        is("hidden", "undo", "Исходное значение уже восстановлено");
        change(&user, &machine, "hidden", true).unwrap();
        assert_eq!(saved("hidden"), None);

        // Values Pulse does not know.
        explorer.set_value("LaunchTo", &5u32).unwrap();
        is("thispc", "locked", "Нестандартное значение");
        explorer.set_value("LaunchTo", &"1").unwrap();
        is("thispc", "locked", "Нестандартное значение");
        assert!(change(&user, &machine, "thispc", false).is_err());
        assert_eq!(explorer.get_value::<String, _>("LaunchTo").unwrap(), "1");
        explorer.set_value("LaunchTo", &NOT_SET).unwrap();
        is("thispc", "locked", "Нестандартное значение");
        explorer.set_value("LaunchTo", &1u32).unwrap();
        is("thispc", "set", "Уже задано");

        // A failed write: a read-only key refuses it, another key hides it.
        let (journal, _) = user.create_subkey(JOURNAL).unwrap();
        let find = |id: &str| OPTIONS.iter().find(|o| o.id == id).unwrap();
        let read_only = user.open_subkey_with_flags(EXPLORER, KEY_READ).unwrap();
        assert!(write(&user, &journal, &read_only, find("hidden"), None, false).is_err());
        assert_eq!((value("Hidden"), saved("hidden")), (None, None), "the journal is rolled back");
        assert_eq!(write(&user, &journal, &explorer, find("hidden"), Some(0), false).unwrap_err(), "Настройка изменилась во время записи.");
        assert_eq!(write(&user, &journal, &root, find("hidden"), None, false).unwrap_err(), "Проверьте политику Windows.");
        change(&user, &machine, "extensions", false).unwrap();
        assert!(write(&user, &journal, &read_only, find("extensions"), Some(0), true).is_err());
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
        change(&user, &machine, "activity", false).unwrap();
        is("activity", "undo", "Применено через Pulse");
        assert_eq!((feed(&machine), feed(&user), saved("activity")), (Some(0), None, Some(NOT_SET)));
        assert!(rows(&user, &machine).iter().any(|r| r.id == "activity" && r.setting.starts_with(r"HKLM\")));
        change(&user, &machine, "activity", true).unwrap();
        assert_eq!((feed(&machine), saved("activity"), read(&machine, SYSTEM, "EnableSmartScreen").unwrap()), (None, None, Some(0)));
        system.set_value("EnableActivityFeed", &1u32).unwrap();
        is("activity", "locked", "Уже задано политикой");

        current_user.delete_subkey_all(format!(r"{parent}\tweaks")).unwrap();
        let _ = current_user.delete_subkey(&parent); // stays while another test has a key there
    }
}
