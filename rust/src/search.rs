//! What the search line finds: the programs of the Start menu and the Microsoft Store, files and folders of the fixed drives. Everything is read
//! when the line is opened and forgotten some minutes after it is closed: in the tray nothing is kept or watched, and the index of Windows, which
//! may be switched off, is not needed.
use crate::disk::{DiskIndex, POOL, compare_names, contains};
use crate::programs::on_com_thread;
use crate::shared::Res;
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2, KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::core::{GUID, HSTRING};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    All,
    Programs,
    Folders,
    Files,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub folder: String, // it lies in, "" for a program
    pub target: String, // what Explorer is asked to open
    pub kind: Kind,     // never `All`
}

const MOST: usize = 50;
const PROGRAMS: usize = 6; // among everything: the files have to be seen too
/// shortcut: the tables of all drives are read anew when they are older than this, about a second for each; follow the USN journal when that takes too long.
const FRESH: Duration = Duration::from_secs(60);

// ---------- programs ----------

#[derive(Clone, Debug)]
struct Program {
    name: String,
    id: String,    // in shell:AppsFolder
    other: String, // the name of its file or package: «calc» finds «Калькулятор»
}

impl Program {
    /// None: a document, a page or a folder somebody has put into the Start menu.
    fn new(name: String, id: String) -> Option<Self> {
        let lower = id.to_lowercase();
        let other = if let Some((package, _)) = lower.split_once('!') {
            let name = package.split('_').next().unwrap_or_default().rsplit('.').next().unwrap_or_default();
            name.strip_prefix("windows").or(name.strip_prefix("ms")).unwrap_or(name).to_string()
        } else if lower.contains('\\') {
            let (file, kind) = lower.rsplit('\\').next().unwrap_or_default().rsplit_once('.')?;
            if !["exe", "com", "bat", "cmd", "msc", "cpl", "lnk", "appref-ms"].contains(&kind) {
                return None;
            }
            file.to_string()
        } else {
            String::new()
        };
        (!lower.starts_with("http:") && !lower.starts_with("https:")).then_some(Self { name, id, other })
    }

    fn found(&self) -> Found {
        Found { name: self.name.clone(), folder: String::new(), target: format!(r"shell:AppsFolder\{}", self.id), kind: Kind::Programs }
    }
}

/// On a COM thread.
fn read_programs() -> windows::core::Result<Vec<Program>> {
    let mut programs = vec![];
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, HANDLE::default())?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let (mut item, mut count) = ([None], 0);
            items.Next(&mut item, Some(&mut count))?;
            let [Some(item)] = item else { break };
            let text = |kind: SIGDN| -> Option<String> {
                let text = item.GetDisplayName(kind).ok()?;
                let copy = text.to_string().ok();
                CoTaskMemFree(Some(text.0 as _));
                copy
            };
            if let (Some(name), Some(id)) = (text(SIGDN_NORMALDISPLAY), text(SIGDN_PARENTRELATIVEPARSING)) {
                programs.extend(Program::new(name, id));
            }
        }
    }
    programs.sort_by_cached_key(|program| Alphabet(program.name.encode_utf16().collect()));
    Ok(programs)
}

#[derive(PartialEq, Eq)]
struct Alphabet(Vec<u16>);
impl Ord for Alphabet {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering { compare_names(&self.0, &other.0) }
}
impl PartialOrd for Alphabet {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(other)) }
}

// ---------- drives ----------

struct Drive {
    index: DiskIndex,
    inside: Vec<u8>, // of every folder: how far down what lies in it goes
}

type Rank = (u8, (bool, bool), u8, usize, u32, Reverse<u32>);

/// Goes down below anything that only holds the words somewhere.
const JUNK: u8 = 4;
const NEVER: u8 = u8::MAX;

/// What a folder does to everything inside; the folder itself is found as any other.
fn weight(name: &str, top: bool) -> u8 {
    let lower = name.to_lowercase();
    match lower.as_str() {
        "$recycle.bin" | "system volume information" if top => NEVER,
        "windows" | "windows.old" | "programdata" | "recovery" if top => JUNK,
        "appdata" | "node_modules" | "__pycache__" => JUNK,
        "program files" | "program files (x86)" if top => 1,
        "steamapps" => 1,
        _ if lower.starts_with(['.', '$']) => JUNK,
        _ => 0,
    }
}

impl Drive {
    fn read(root: &str) -> Res<Self> {
        Ok(Self::new(DiskIndex::scan(root, &mut |_| true)?))
    }

    fn new(index: DiskIndex) -> Self {
        let mut inside = vec![0; index.nodes.len()];
        for (id, node) in index.nodes.iter().enumerate().skip(1) { // a folder always comes before what is in it
            if node.files >= 0 {
                inside[id] = inside[node.parent as usize].max(weight(index.name(id), node.parent == 0));
            }
        }
        Self { index, inside }
    }

    /// How far the folders over a name are from the `written` ones, 0 = exactly these. Others may lie between them, but `listed`: not below the last one.
    fn above(&self, parent: i32, written: &[String], listed: bool) -> Option<u8> {
        let (mut at, mut misses) = (parent, 0u8);
        for (nth, part) in written.iter().rev().enumerate() {
            loop {
                let name = self.index.name(usize::try_from(at).ok()?);
                at = self.index.nodes[at as usize].parent;
                if contains(name, part) {
                    misses = misses.saturating_add((name.trim_end_matches('\\').to_lowercase() != *part) as u8);
                    break;
                }
                if listed && nth == 0 {
                    return None;
                }
                misses = misses.saturating_add(1);
            }
        }
        (!written.is_empty() || !listed || parent == 0).then_some(misses)
    }

    /// Smaller is better. Of a path: how well it fits, junk last, folders before files. Then the name and where it lies, what is not deep down, short names, the newest.
    fn rank(&self, id: usize, query: &Query, kind: Kind) -> Option<Rank> {
        let node = &self.index.nodes[id];
        let wanted = match kind {
            Kind::All => true,
            Kind::Folders => node.files >= 0,
            Kind::Files => node.files < 0,
            Kind::Programs => false,
        };
        let name = self.index.name(id);
        let place = self.inside[node.parent as usize];
        if !wanted || place == NEVER || !query.words.iter().all(|word| contains(name, word)) {
            return None;
        }
        let fit = query.fit(&name.to_lowercase())?;
        let listed = query.words.is_empty(); // all there is in a folder, by the alphabet
        let misses = query.above.as_ref().map_or(Some(0), |above| self.above(node.parent, above, listed))?;
        let depth = std::iter::successors(Some(node.parent), |&id| Some(self.index.nodes[id as usize].parent)).take_while(|&id| id > 0).count();
        let (fit, length, changed) = if listed { (name.starts_with(['$', '.']) as u8, 0, 0) } else { (fit, node.length, node.changed) };
        Some((misses, if query.above.is_some() { (place >= JUNK, node.files < 0) } else { (false, false) }, fit + place, depth, length, Reverse(changed)))
    }

    fn best(&self, query: &Query, kind: Kind) -> Vec<(Rank, Found)> {
        let mut best: Vec<_> = POOL.install(|| (1..self.index.nodes.len()).into_par_iter().filter_map(|id| Some((self.rank(id, query, kind)?, id))).collect());
        if best.len() > MOST {
            best.select_nth_unstable(MOST);
            best.truncate(MOST);
        }
        best.into_iter().filter_map(|(rank, id)| {
            let folder = self.index.full_path(self.index.nodes[id].parent as usize).ok()?;
            let kind = if self.index.nodes[id].files < 0 { Kind::Files } else { Kind::Folders };
            Some((rank, Found { name: self.index.name(id).into(), target: self.index.full_path(id).ok()?, folder, kind }))
        }).collect()
    }
}

fn fixed_drives() -> Vec<String> {
    const FIXED: u32 = 3;
    let present = unsafe { GetLogicalDrives() };
    (0..26).filter(|bit| present >> bit & 1 != 0).map(|bit| format!(r"{}:\", (b'A' + bit as u8) as char))
        .filter(|root| unsafe { GetDriveTypeW(&HSTRING::from(root)) } == FIXED).collect()
}

// ---------- the search ----------

struct Query {
    text: String, // lowered
    words: Vec<String>,
    above: Option<Vec<String>>, // the folders before the name in a path, lowered; None: no path
}

pub fn is_path(text: &str) -> bool {
    text.contains(['/', '\\'])
}

impl Query {
    fn new(text: &str) -> Self {
        let text = text.trim().trim_matches('"').to_lowercase(); // Explorer copies a path in quotes
        let (above, name) = text.rsplit_once(['/', '\\']).map_or((None, text.as_str()), |(above, name)| (Some(above), name));
        let above = above.map(|above| above.split(['/', '\\']).map(str::trim).filter(|part| !part.is_empty()).map(String::from).collect());
        let words: Vec<String> = name.split_whitespace().map(String::from).collect();
        Self { text: words.join(" "), words, above }
    }

    /// 0: the whole name, 1: its start, 2: starts of its words, 3: somewhere in it. `name` is lowered.
    fn fit(&self, name: &str) -> Option<u8> {
        let starts = |word: &str| name.match_indices(word).any(|(at, _)| !name[..at].chars().next_back().is_some_and(char::is_alphanumeric));
        let whole = name == self.text || name.rsplit_once('.').is_some_and(|(stem, _)| stem == self.text);
        self.words.iter().all(|word| name.contains(word.as_str())).then(|| match () {
            _ if whole || self.words.is_empty() => 0,
            _ if name.starts_with(&self.text) => 1,
            _ if self.words.iter().all(|word| starts(word)) => 2,
            _ => 3,
        })
    }
}

static KNOWN_PROGRAMS: Mutex<Vec<Program>> = Mutex::new(vec![]);
static DRIVES: Mutex<BTreeMap<String, Arc<Drive>>> = Mutex::new(BTreeMap::new());
static READ: Mutex<Option<Instant>> = Mutex::new(None);
static READING: AtomicBool = AtomicBool::new(false);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The list of files is not complete yet.
pub fn reading() -> bool {
    READING.load(Relaxed)
}

/// Reads the programs, then one drive after another; `told` is called when there is more to search in. What was read before is searched until then.
pub fn read(told: impl Fn()) {
    if lock(&READ).is_some_and(|read| read.elapsed() < FRESH) || READING.swap(true, Relaxed) {
        return;
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) { READING.store(false, Relaxed) } // also after a panic
    }
    let done = Done;
    if let Ok(Ok(programs)) = on_com_thread(read_programs) {
        *lock(&KNOWN_PROGRAMS) = programs;
        told();
    }
    let roots = fixed_drives();
    lock(&DRIVES).retain(|root, _| roots.contains(root));
    for root in roots {
        if let Ok(drive) = Drive::read(&root) { // a locked or empty one has nothing to find
            lock(&DRIVES).insert(root, Arc::new(drive));
            told();
        }
    }
    *lock(&READ) = Some(Instant::now());
    drop(done);
    told();
}

/// Gives the memory back. False: it is being filled right now.
pub fn forget() -> bool {
    if reading() {
        return false;
    }
    lock(&KNOWN_PROGRAMS).clear();
    lock(&DRIVES).clear();
    *lock(&READ) = None;
    true
}

/// The list of a library names the folder of each of its games.
fn steam_folder(game: &str) -> Option<String> {
    let list = find(&format!("appmanifest_{game}.acf"), Kind::Files).into_iter().next()?;
    let folder = Path::new(&list.folder).join("common").join(installed_in(&std::fs::read_to_string(&list.target).ok()?)?);
    folder.is_dir().then(|| folder.to_string_lossy().into_owned())
}

/// `"installdir"  "A Way Out"`
fn installed_in(list: &str) -> Option<&str> {
    list.lines().find_map(|line| line.trim().strip_prefix("\"installdir\"")).map(|name| name.trim().trim_matches('"')).filter(|name| !name.is_empty())
}

const FILE: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xB9B4B3FC_2B51_4A42_B5D8_324146AFCF25), pid: 2 }; // System.Link.TargetParsingPath
const MODEL: GUID = GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3); // System.AppUserModel
const HOST: PROPERTYKEY = PROPERTYKEY { fmtid: MODEL, pid: 14 }; // HostEnvironment: 1 an app of the Store, 2 an ordinary program from the Store
const PACKAGE: PROPERTYKEY = PROPERTYKEY { fmtid: MODEL, pid: 15 }; // PackageInstallPath

fn text_of(item: &IShellItem2, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let text = item.GetString(key).ok()?;
        let copy = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as _));
        copy
    }
}

/// Windows can start it as administrator.
pub fn elevates(found: &Found) -> bool {
    let runs = |path: &str| Path::new(path).extension().is_some_and(|kind| ["exe", "bat", "cmd", "msc"].iter().any(|runs| kind.eq_ignore_ascii_case(runs)));
    match found.kind {
        Kind::Files => runs(&found.target),
        Kind::Programs => on_com_thread(|| unsafe {
            SHCreateItemFromParsingName::<_, _, IShellItem2>(&HSTRING::from(&found.target), None)
                .is_ok_and(|item| item.GetUInt32(&HOST) == Ok(2) || text_of(&item, &FILE).is_some_and(|path| runs(&path)))
        }).unwrap_or(false),
        _ => false,
    }
}

/// Where it lies: a file, a folder, for a program from the Store the folder of its package.
pub fn place(found: &Found) -> Res<String> {
    if found.kind != Kind::Programs {
        return Ok(found.target.clone());
    }
    if let Some((_, game)) = found.target.split_once("steam://rungameid/") {
        return steam_folder(game).ok_or_else(|| "папка игры не найдена".into());
    }
    on_com_thread(|| unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(&found.target), None).ok()?;
        [FILE, PACKAGE].iter().find_map(|key| text_of(&item, key).filter(|path| Path::new(path).is_absolute() && Path::new(path).exists()))
    })?.ok_or_else(|| "у этой программы нет своего файла".into())
}

/// The best first. Without a text: all the programs. A path: what lies there.
pub fn find(text: &str, kind: Kind) -> Vec<Found> {
    let drives: Vec<_> = lock(&DRIVES).values().cloned().collect();
    let programs = lock(&KNOWN_PROGRAMS).clone();
    search(&programs, &drives, text, kind)
}

fn search(programs: &[Program], drives: &[Arc<Drive>], text: &str, kind: Kind) -> Vec<Found> {
    let query = Query::new(text);
    let mut found = vec![];
    if matches!(kind, Kind::All | Kind::Programs) && query.above.is_none() {
        let mut best: Vec<_> = programs.iter().filter_map(|program| {
            let fit = query.fit(&program.name.to_lowercase()).or_else(|| query.fit(&program.other).filter(|&fit| fit < 2).map(|_| 1))?; // «steam» is not in «MSTeams»
            Some((fit, program))
        }).collect();
        best.sort_by_key(|(fit, _)| *fit); // stable: in alphabetical order otherwise
        let most = if kind == Kind::All && !query.words.is_empty() { PROGRAMS } else { usize::MAX };
        found.extend(best.into_iter().take(most).map(|(_, program)| program.found()));
    }
    if kind != Kind::Programs && (query.above.is_some() || !query.words.is_empty()) {
        let mut best: Vec<_> = drives.iter().flat_map(|drive| drive.best(&query, kind)).collect();
        best.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.target.to_lowercase().cmp(&b.1.target.to_lowercase())));
        found.extend(best.into_iter().take(MOST).map(|(_, found)| found));
    }
    found
}

/// The ending of a file in lower case, without the point.
pub fn ending(name: &str) -> String {
    Path::new(name).extension().map(|kind| kind.to_string_lossy().to_lowercase()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn programs() -> Vec<Program> {
        [("Word", "Microsoft.Office.WINWORD.EXE.15"), ("Калькулятор", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), ("Командная строка", r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\cmd.exe"),
            ("Git CMD", "Microsoft.AutoGenerated.{29591C0F-7C09-B655-C0EB-8544FCA7D1DE}"), ("Microsoft Teams", "MSTeams_8wekyb3d8bbwe!MSTeams"), ("Forza Horizon 6", "steam://rungameid/2483190")]
            .map(|(name, id)| Program::new(name.into(), id.into()).unwrap()).into()
    }

    fn names(found: &[Found]) -> Vec<&str> {
        found.iter().map(|found| found.name.as_str()).collect()
    }

    #[test]
    fn programs_are_told_from_documents() {
        for (name, id) in [("ReadMe", r"E:\MSI Afterburner\Doc\ReadMe.pdf"), ("Samples", r"E:\MSI Afterburner\SDK\Samples"), ("Node.js website", "https://nodejs.org/")] {
            assert!(Program::new(name.into(), id.into()).is_none(), "{name}");
        }
        let programs = programs();
        let find = |text| search(&programs, &[], text, Kind::All);
        assert_eq!(names(&find("cmd")), ["Командная строка", "Git CMD"], "the file is called so");
        assert_eq!(names(&find("calc")), ["Калькулятор"]);
        assert!(find("steam").is_empty() && names(&find("teams")) == ["Microsoft Teams"]);
        assert_eq!(names(&find("  hori  FOR ")), ["Forza Horizon 6"], "the words in any order");
        assert_eq!(find("калькулятор")[0].target, r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        assert_eq!(find("").len(), programs.len(), "the whole list before anything is typed");
        assert!(search(&programs, &[], "", Kind::Files).is_empty() && search(&programs, &[], "word", Kind::Folders).is_empty());
    }

    #[test]
    fn files_and_folders_are_found_the_best_first() {
        let folder = std::env::temp_dir().join(format!("PulseSearchTest-{}", std::process::id()));
        for file in [r"Отчёт\план.txt", r"Отчёт\мой отчёт за май.docx", r"node_modules\отчёт.js", r"Работа\отчёт.docx", r"Работа\отчёт 2026.docx", r"Работа\подотчётность.xlsx", r"$Recycle.Bin\отчёт.pdf"] {
            let file = folder.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        let drive = Arc::new(Drive::read(folder.to_str().unwrap()).unwrap());
        fs::remove_dir_all(&folder).unwrap();
        let find = |text, kind| search(&programs(), &[drive.clone()], text, kind);
        assert_eq!(names(&find("ОТЧЁТ", Kind::All)), ["Отчёт", "отчёт.docx", "отчёт 2026.docx", "мой отчёт за май.docx", "подотчётность.xlsx", "отчёт.js"]);
        assert_eq!(names(&find("отчёт", Kind::Folders)), ["Отчёт"]);
        assert_eq!(names(&find("отчёт docx", Kind::Files)), ["отчёт.docx", "отчёт 2026.docx", "мой отчёт за май.docx"]);
        assert!(find("отчёт", Kind::Programs).is_empty() && find("нет такого", Kind::All).is_empty());
        let plan = &find("план", Kind::All)[0];
        assert_eq!((&plan.target, &plan.folder, plan.kind), (&format!(r"{}\Отчёт\план.txt", folder.display()), &format!(r"{}\Отчёт", folder.display()), Kind::Files));
    }

    #[test]
    fn only_what_runs_is_started_as_administrator() {
        let can = |name: &str, kind| elevates(&Found { name: name.into(), folder: r"C:\a".into(), target: format!(r"C:\a\{name}"), kind });
        assert!(["a.exe", "A.EXE", "b.bat", "c.cmd", "d.msc"].iter().all(|name| can(name, Kind::Files)));
        assert!(!["a.txt", "exe", "a.exe.txt", "a.ps1"].iter().any(|name| can(name, Kind::Files)) && !can("folder.exe", Kind::Folders) && !can("no such", Kind::Programs));
    }

    #[test]
    fn a_game_of_steam_names_its_folder() {
        assert_eq!(installed_in("\"AppState\"\n{\n\t\"appid\"\t\t\"1222700\"\n\t\"installdir\"\t\t\"A Way Out\"\n}"), Some("A Way Out"));
        assert!(installed_in("").is_none() && installed_in("\"installdir\" \"\"").is_none());
    }

    #[test]
    fn a_path_is_understood() {
        let folder = std::env::temp_dir().join(format!("PulseSearchPath-{}", std::process::id()));
        for file in [r"Windows\System32\notepad.exe", r"Tools\Windows kits\x.txt", r"Work\Project\src\main.rs", r"Work\Project\notes.txt", r"Work\Project\.env", r"Old project\src\main.rs", r"Games\project.sav", r"Games\A Way Out\game.exe", r"node_modules\x\project\y.js"] {
            let file = folder.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        let root = folder.display().to_string();
        let drive = Arc::new(Drive::read(&root).unwrap());
        fs::remove_dir_all(&folder).unwrap();
        let find = |text: &str, kind| search(&programs(), &[drive.clone()], text, kind).iter().map(|found| found.target[root.len()..].to_string()).collect::<Vec<_>>();
        assert_eq!(find("/project", Kind::All), [r"\Work\Project", r"\Old project", r"\Games\project.sav", r"\node_modules\x\project"], "the folders first");
        assert_eq!(find(r"project\src", Kind::All), [r"\Work\Project\src", r"\Old project\src"]);
        assert_eq!(find("/work/main", Kind::All), [r"\Work\Project\src\main.rs"], "folders may be left out");
        assert_eq!(find("/work/project/", Kind::All), [r"\Work\Project\src", r"\Work\Project\notes.txt", r"\Work\Project\.env"], "what is in it, no deeper");
        assert_eq!(find("/", Kind::All), [r"\Games", r"\node_modules", r"\Old project", r"\Tools", r"\Windows", r"\Work"]);
        assert_eq!(find(&format!("\"PulseSearchPath-{}\\Games\\a way out\"", std::process::id()), Kind::All), [r"\Games\A Way Out"], "as Explorer copies it");
        assert_eq!(find("/windows/", Kind::All), [r"\Windows\System32", r"\Tools\Windows kits\x.txt"], "the very folder first, whatever lies in it");
        assert_eq!(find("/project", Kind::Files), [r"\Games\project.sav"]);
        assert!(find("/word", Kind::All).is_empty() && find("/project", Kind::Programs).is_empty() && find("/games/src", Kind::All).is_empty());
    }

    #[test]
    fn the_list_is_cut() {
        let folder = std::env::temp_dir().join(format!("PulseSearchMany-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        (0..MOST + 20).for_each(|i| fs::write(folder.join(format!("снимок {i:03}.png")), "").unwrap());
        fs::write(folder.join("снимок.png"), "").unwrap();
        let drive = Arc::new(Drive::read(folder.to_str().unwrap()).unwrap());
        fs::remove_dir_all(&folder).unwrap();
        let found = search(&[], &[drive], "снимок", Kind::All);
        assert_eq!((found.len(), found[0].name.as_str()), (MOST, "снимок.png"));
    }

    /// What is found here and how long it takes; as administrator the tables of the drives are read:
    /// `cargo test --release --lib the_real_search -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn the_real_search() {
        let started = Instant::now();
        read(|| println!("{:?}: {} programs, {} drives", started.elapsed(), lock(&KNOWN_PROGRAMS).len(), lock(&DRIVES).len()));
        for (root, drive) in lock(&DRIVES).iter() {
            println!("{root} {} files and folders", drive.index.nodes.len());
        }
        for program in find("", Kind::Programs) {
            let asked = Instant::now();
            println!("    {} — administrator: {} in {:?}, {:?}", program.name, elevates(&program), asked.elapsed(), place(&program));
        }
        for (text, kind) in [("/", Kind::All), ("/src/main", Kind::All), ("c:/windows/", Kind::All), ("e", Kind::All), ("pulse", Kind::All), ("steam", Kind::Folders), ("hosts", Kind::Files), ("calc", Kind::Programs)] {
            let started = Instant::now();
            let found = find(text, kind);
            println!("«{text}»: {} in {:?}", found.len(), started.elapsed());
            found.iter().take(8).for_each(|found| println!("    {} · {}", found.name, if found.folder.is_empty() { &found.target } else { &found.folder }));
        }
        assert!(!find("", Kind::Programs).is_empty() && forget() && find("", Kind::All).is_empty());
    }
}
