//! «Для разработчиков»: which languages are on this PC, which version a terminal starts, other versions from winget, the environment variables.
//! What is found is only looked at, never started: it may lie in a folder of the user, and this process is an administrator.
use crate::processes::file_text;
use crate::removal::{backups, expand, same, system_directory, value_names};
use crate::shared::Res;
use crate::startup::keep_value;
use crate::tweaks;
use crate::winget::{Run, installed, table, told, upgrade, winget};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE};
use windows::core::w;
use winreg::enums::*;
use winreg::HKEY;
use winreg::types::{FromRegValue, ToRegValue};
use winreg::{RegKey, RegValue};

struct Tool {
    id: &'static str,
    name: &'static str,
    exe: &'static str,                // from its home folder
    mark: &'static str,               // is in every real home, but not in a folder of shortcuts like that of Chocolatey
    folders: &'static [&'static str], // of the home, for PATH; the one of `exe` first
    package: &'static str,            // of winget, `*` stands for the line: 22, 3.13
    alone: bool,                      // its installer puts a version in the place of the one before
}

const TOOLS: [Tool; 7] = [
    Tool { id: "node", name: "Node.js", exe: "node.exe", mark: r"node_modules\npm", folders: &[""], package: "OpenJS.NodeJS.*", alone: true },
    Tool { id: "python", name: "Python", exe: "python.exe", mark: "Lib", folders: &["", "Scripts"], package: "Python.Python.*", alone: false },
    Tool { id: "java", name: "Java", exe: r"bin\java.exe", mark: "release", folders: &["bin"], package: "EclipseAdoptium.Temurin.*.JDK", alone: false },
    Tool { id: "dotnet", name: ".NET SDK", exe: "dotnet.exe", mark: "sdk", folders: &[""], package: "Microsoft.DotNet.SDK.*", alone: false },
    Tool { id: "go", name: "Go", exe: r"bin\go.exe", mark: "VERSION", folders: &["bin"], package: "GoLang.Go", alone: false },
    Tool { id: "rust", name: "Rust", exe: r"bin\rustc.exe", mark: r"bin\rustup.exe", folders: &["bin"], package: "", alone: false },
    Tool { id: "git", name: "Git", exe: r"cmd\git.exe", mark: "git-bash.exe", folders: &["cmd"], package: "Git.Git", alone: false },
];

impl Tool {
    fn file(&self) -> &str {
        self.exe.rsplit('\\').next().unwrap_or(self.exe)
    }

    fn paths(&self, home: &str) -> Vec<String> {
        self.folders.iter().map(|folder| format!(r"{home}\{folder}").trim_end_matches('\\').to_string()).collect()
    }

    /// Versions of one line come one after another, lines live side by side.
    fn line(&self, version: &str) -> String {
        let mut parts = version.split(['.', '_', '-', '+']);
        let (first, second) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        match self.id {
            _ if !self.package.contains('*') => String::new(),
            "python" => format!("{first}.{second}"),
            "java" if first == "1" => second.into(), // 1.8.0_452
            _ => first.into(),
        }
    }

    /// The line of a package of the catalogue. None: something else, like the JRE of Java or a preview of .NET.
    fn line_of<'a>(&self, package: &'a str) -> Option<&'a str> {
        let Some((before, after)) = self.package.split_once('*') else { return (package == self.package).then_some("") };
        package.strip_prefix(before)?.strip_suffix(after).filter(|line| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
    }

    /// Also OpenJS.NodeJS and OpenJS.NodeJS.LTS, which go on to the next line by themselves.
    fn owns(&self, package: &str) -> bool {
        let base = self.package.split('*').next().unwrap_or_default().trim_end_matches('.');
        !base.is_empty() && package.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    }

    /// Newest first. Only .NET keeps several in one home.
    fn versions(&self, home: &str) -> Vec<String> {
        let text = |file: &str| fs::read_to_string(format!(r"{home}\{file}")).unwrap_or_default();
        let mut versions: Vec<String> = match self.id {
            "java" => text("release").lines().filter_map(|line| line.strip_prefix("JAVA_VERSION=")).map(|v| v.trim_matches('"').into()).collect(),
            "go" => text("VERSION").lines().next().and_then(|line| line.strip_prefix("go")).map(|v| v.trim().into()).into_iter().collect(),
            "dotnet" => folders_in(&format!(r"{home}\sdk")).iter().filter_map(|path| path.rsplit('\\').next()).filter(|name| name.starts_with(|c: char| c.is_ascii_digit())).map(String::from).collect(),
            "rust" => rust(home).into_iter().collect(),
            _ => file_text(&format!(r"{home}\{}", self.exe), "ProductVersion").map(|v| v.split(".windows").next().unwrap_or_default().into()).into_iter().collect(),
        };
        versions.sort_by_key(|version| std::cmp::Reverse(numbers(version)));
        versions
    }
}

/// 3.13 comes after 3.9.
fn numbers(version: &str) -> Vec<u64> {
    version.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse().ok()).collect()
}

/// rustc.exe in the home of Cargo only passes on to the chosen toolchain. shortcut: RUSTUP_HOME of another place is not looked for.
fn rust(home: &str) -> Option<String> {
    let rustup = format!(r"{}\.rustup", home.rsplit_once('\\')?.0);
    let settings = fs::read_to_string(format!(r"{rustup}\settings.toml")).ok()?;
    let chain = settings.lines().find_map(|line| line.strip_prefix("default_toolchain = "))?.trim_matches('"');
    let manifest = fs::read_to_string(format!(r"{rustup}\toolchains\{chain}\lib\rustlib\multirust-channel-manifest.toml")).ok()?;
    let version = manifest.split_once("\n[pkg.rustc]")?.1.lines().find_map(|line| line.strip_prefix("version = \""))?;
    version.split([' ', '"']).next().map(String::from)
}

fn folders_in(path: &str) -> Vec<String> {
    fs::read_dir(path).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).map(|path| path.to_string_lossy().into_owned()).collect()
}

// The environment.

/// The hives, with what the editor of the registry calls them: of Windows, then of the user.
const PLACES: [(HKEY, &str, &str); 2] = [(HKEY_LOCAL_MACHINE, "HKEY_LOCAL_MACHINE", r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"), (HKEY_CURRENT_USER, "HKEY_CURRENT_USER", "Environment")];
const PATH: &str = "Path";
const JAVA_HOME: &str = "JAVA_HOME";

struct Variable {
    name: String,
    value: RegValue,
    text: String,
}

/// As a terminal opened now gets them; Pulse itself was started with older ones.
struct Environment([Vec<Variable>; 2]);

/// A folder of PATH: as it is written, and where it leads.
#[derive(Clone, Debug, PartialEq)]
struct Folder {
    raw: String,
    real: String,
}

impl Environment {
    /// Fails rather than leaves something out: PATH is written back from this.
    fn read() -> Res<Self> {
        let read = |place: usize| -> std::io::Result<Vec<Variable>> {
            let key = RegKey::predef(PLACES[place].0).open_subkey(PLACES[place].2)?;
            let mut list = value_names(&key)?.into_iter().map(|name| {
                let value = key.get_raw_value(&name)?;
                // Anything but a text is not a variable.
                Ok(String::from_reg_value(&value).ok().map(|text| Variable { name, value, text }))
            }).filter_map(Result::transpose).collect::<std::io::Result<Vec<_>>>()?;
            list.sort_by_key(|variable| variable.name.to_lowercase());
            Ok(list)
        };
        let read = |place| read(place).map_err(|e| format!("Переменные окружения не прочитались: {e}"));
        Ok(Self([read(0)?, read(1)?]))
    }

    fn find(&self, place: usize, name: &str) -> Option<&Variable> {
        self.0[place].iter().find(|variable| same(&variable.name, name))
    }

    /// %JAVA_HOME%\bin. Windows leaves the text alone when its type is not that for texts with variables.
    fn real(&self, variable: &Variable, text: &str) -> String {
        if variable.value.vtype != REG_EXPAND_SZ {
            return text.into();
        }
        let parts: Vec<&str> = text.split('%').collect();
        let mut out = String::new();
        for (i, part) in parts.iter().enumerate() {
            let named = i % 2 == 1 && i + 1 < parts.len();
            match (1..=2).filter(|_| named).find_map(|place| self.find(2 - place, part)) {
                Some(variable) => out += &variable.text,
                None if named => out += &format!("%{part}%"),
                None if i % 2 == 1 => out += &format!("%{part}"),
                None => out += part,
            }
        }
        expand(&out)
    }

    fn path(&self, place: usize) -> Vec<Folder> {
        let Some(variable) = self.find(place, PATH) else { return vec![] };
        variable.text.split(';').map(|raw| Folder { raw: raw.into(), real: self.real(variable, raw).trim().trim_matches('"').trim_end_matches('\\').into() }).collect()
    }

    /// Of all versions of `tool`: its homes, each once.
    fn homes(&self, tool: &Tool) -> Vec<String> {
        let programs = expand("%ProgramFiles%");
        let mut homes: Vec<String> = (0..2).flat_map(|place| self.path(place)).filter_map(|folder| match tool.folders[0] {
            "" => Some(folder.real),
            own => folder.real.rsplit_once('\\').filter(|(_, last)| same(last, own)).map(|(home, _)| home.into()),
        }).collect();
        match tool.id {
            "node" => homes.push(format!(r"{programs}\nodejs")),
            "python" => homes.extend(pythons()),
            // C:\Program Files\Eclipse Adoptium\jdk-21…, Java\jdk-21, Zulu\zulu-21, Microsoft\jdk-21…
            "java" => homes.extend(folders_in(&programs).iter().flat_map(|maker| folders_in(maker)).chain((0..2).filter_map(|place| self.find(place, JAVA_HOME).map(|own| self.real(own, &own.text))))),
            "rust" => homes.push(expand(r"%USERPROFILE%\.cargo")),
            "go" => homes.push(format!(r"{programs}\Go")),
            other => homes.push(format!(r"{programs}\{other}")), // dotnet, git
        }
        let mut found: Vec<String> = vec![];
        for home in homes {
            let home = home.trim_end_matches('\\');
            let real = Path::new(home).is_absolute() && Path::new(&format!(r"{home}\{}", tool.exe)).is_file() && Path::new(&format!(r"{home}\{}", tool.mark)).exists();
            if real && !found.iter().any(|other| same(other, home)) {
                found.push(home.into());
            }
        }
        found
    }

    /// The folder a terminal takes the command from.
    fn first(&self, tool: &Tool) -> Option<String> {
        (0..2).flat_map(|place| self.path(place)).map(|folder| folder.real).find(|folder| holds(folder, tool.file()))
    }

    fn write(&self, place: usize, name: &str, text: Option<&str>, backups: &str) -> Res<()> {
        let (hive, title, path) = PLACES[place];
        let before = self.find(place, name);
        if let Some(before) = before {
            keep_value(backups, title, path, &before.name, &before.value)?;
        }
        let key = RegKey::predef(hive).open_subkey_with_flags(path, KEY_READ | KEY_WRITE).map_err(|e| format!("Windows не разрешила менять переменные окружения: {e}"))?;
        let written = match text {
            // The type stays: another one would change what the old folders mean.
            Some(text) => key.set_raw_value(before.map_or(name, |v| &v.name), &RegValue { vtype: before.map_or(REG_EXPAND_SZ, |v| v.value.vtype.clone()), ..text.to_reg_value() }),
            None => before.map_or(Ok(()), |before| key.delete_value(&before.name)),
        };
        written.map_err(|e| format!("Переменная {name} не записалась: {e}"))
    }
}

/// An alias of the Store is a link only Windows itself can follow, so the file is not opened.
fn holds(folder: &str, file: &str) -> bool {
    !folder.is_empty() && fs::symlink_metadata(format!(r"{folder}\{file}")).is_ok()
}

/// Every maker writes its Python there (PEP 514), uv too. What has been deleted since is sorted out by the caller.
/// shortcut: a Python of the Store is not in this list, it is found when someone asks for it.
fn pythons() -> Vec<String> {
    let mut homes = vec![];
    for root in [RegKey::predef(HKEY_LOCAL_MACHINE), RegKey::predef(HKEY_CURRENT_USER)] {
        let Ok(makers) = root.open_subkey(r"Software\Python") else { continue };
        for maker in makers.enum_keys().flatten() {
            let Ok(versions) = makers.open_subkey(maker) else { continue };
            homes.extend(versions.enum_keys().flatten().filter_map(|version| versions.open_subkey(format!(r"{version}\InstallPath")).ok()?.get_value::<String, _>("").ok()));
        }
    }
    homes
}

/// The two PATHs with `chosen` before every other version. `own`: the folders of the versions Pulse knows, only they are taken out.
/// `mine`: into the PATH of the user. That of Windows is for folders only an administrator can write to: its services look for programs there.
fn arrange(mut paths: [Vec<Folder>; 2], own: &[String], chosen: &[String], mine: bool, holds: &dyn Fn(&str) -> bool) -> Res<[Vec<Folder>; 2]> {
    let known = |folder: &Folder| own.iter().chain(chosen).any(|own| same(own, &folder.real));
    let to = usize::from(mine);
    let place = paths[to].iter().position(|folder| known(folder) || holds(&folder.real)).unwrap_or(if mine { 0 } else { paths[to].len() });
    for path in &mut paths {
        path.retain(|folder| !known(folder));
    }
    paths[to].splice(place..place, chosen.iter().map(|folder| Folder { raw: folder.clone(), real: folder.clone() }));
    match paths.iter().flatten().find(|folder| holds(&folder.real)) {
        Some(first) if !same(&first.real, &chosen[0]) => Err(format!("Раньше неё в PATH стоит папка {}, Pulse её не трогает. Уберите её через «Изменить в Windows» и повторите.", first.real)),
        _ => Ok(paths),
    }
}

/// Makes the newest version of a line the one terminals start. `gone`: folders of versions that were there before an update.
fn choose(tool: &Tool, line: &str, gone: &[String], backups: &str) -> Res<()> {
    let now = Environment::read()?;
    let homes = now.homes(tool);
    let newest = homes.iter().filter_map(|home| tool.versions(home).into_iter().find(|version| tool.line(version) == line).map(|version| (numbers(&version), home))).max();
    let home = newest.ok_or_else(|| format!("{}: этой версии нет на диске.", tool.name))?.1;
    let safe = ["%ProgramFiles%", "%ProgramFiles(x86)%"].iter().any(|root| home.to_lowercase().starts_with(&format!(r"{}\", expand(root)).to_lowercase()));
    let (chosen, to) = (tool.paths(home), usize::from(!safe));
    let mut changed = false;
    if now.first(tool).is_none_or(|first| !same(&first, &chosen[0])) {
        let own: Vec<String> = homes.iter().flat_map(|home| tool.paths(home)).chain(gone.iter().cloned()).collect();
        let before = [now.path(0), now.path(1)];
        let after = arrange(before.clone(), &own, &chosen, !safe, &|folder| holds(folder, tool.file()))?;
        for place in 0..2 {
            if after[place] != before[place] {
                let text = after[place].iter().map(|folder| folder.raw.as_str()).collect::<Vec<_>>().join(";");
                now.write(place, PATH, Some(&text), backups)?;
                changed = true;
            }
        }
    }
    if tool.id == "java" {
        // That of the user wins over that of Windows.
        if to == 0 && now.find(1, JAVA_HOME).is_some() {
            now.write(1, JAVA_HOME, None, backups)?;
            changed = true;
        }
        if now.find(to, JAVA_HOME).is_none_or(|own| !same(own.text.trim_end_matches('\\'), home)) {
            now.write(to, JAVA_HOME, Some(home), backups)?;
            changed = true;
        }
    }
    if changed {
        // The Explorer hands the new variables to what it starts from now on.
        unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(w!("Environment").0 as isize), SMTO_ABORTIFHUNG, 1000, None) };
    }
    Ok(())
}

// Winget.

const AGREED: [&str; 2] = ["--accept-package-agreements", "--accept-source-agreements"];

/// The lines of the catalogue with their latest versions, newest first.
fn lines(run: Run, tool: &Tool) -> Res<Vec<(String, String)>> {
    if tool.package.is_empty() {
        return Ok(vec![]);
    }
    let base = tool.package.split('*').next().unwrap_or_default();
    let (code, text) = run(&["search", "--id", base, "--accept-source-agreements"])?;
    let mut lines: Vec<(String, String)> = table(&text).into_iter().filter_map(|[_, id, version, _]| Some((tool.line_of(&id)?.to_string(), version))).collect();
    if lines.is_empty() {
        return Err(told(code).err().unwrap_or_else(|| "Каталог winget не прочитался.".into()));
    }
    lines.sort_by_key(|(line, _)| std::cmp::Reverse(numbers(line)));
    Ok(lines)
}

/// For all users, so that the folder is safe from other programs. True: Windows has to restart to finish.
fn install(run: Run, tool: &Tool, line: &str) -> Res<bool> {
    let version = lines(run, tool)?.into_iter().find(|(own, _)| own == line).ok_or("Этой версии нет в каталоге winget.")?.1;
    let package = tool.package.replace('*', line);
    let put = |more: &[&str]| {
        let arguments = [&["install", "--exact", "--silent", "--scope", "machine"], &AGREED[..], more].concat();
        told(run(&arguments)?.0)
    };
    // Its installer refuses to put an older version over a newer one.
    let newer = if tool.alone { installed(run)?.into_iter().find(|row| tool.owns(&row[1]) && numbers(&row[2]) > numbers(&version)) } else { None };
    let Some([_, old, old_version, _]) = newer else { return put(&["--id", &package]) };
    // First everything that can fail without the internet.
    let folder = std::env::temp_dir().join(format!("Pulse-winget-{}", std::process::id()));
    let loaded = run(&[&["download", "--id", &package, "--exact", "--download-directory", &folder.to_string_lossy()], &AGREED[..]].concat()).and_then(|(code, _)| told(code));
    let _ = fs::remove_dir_all(&folder);
    loaded?;
    let restart = told(run(&["uninstall", "--id", &old, "--exact", "--silent", "--accept-source-agreements"])?.0)?;
    match put(&["--id", &package]) {
        Ok(more) => Ok(restart || more),
        Err(e) => Err(match put(&["--id", &old, "--version", &old_version]) {
            Ok(_) => format!("{e}. Прежняя версия {old_version} возвращена"),
            Err(_) => format!("{e}. Прежняя версия {old_version} уже удалена, поставьте {} ещё раз", tool.name),
        }),
    }
}

/// What the page asks for by hand: a line is installed if it is not here yet and becomes the one terminals start.
fn take(run: Run, tool: &Tool, line: &str, backups: &str) -> Res<bool> {
    let now = Environment::read()?;
    let here = now.homes(tool).iter().flat_map(|home| tool.versions(home)).any(|version| tool.line(&version) == line);
    let restart = if here { false } else { install(run, tool, line)? };
    choose(tool, line, &[], backups)?;
    Ok(restart)
}

/// All lines of a tool. The one that was first stays first: an installer may put its own before it or move to a new folder, as that of Java does.
fn renew(run: Run, tool: &Tool, backups: &str) -> Res<bool> {
    let now = Environment::read()?;
    let (homes, first) = (now.homes(tool), now.first(tool));
    let line = homes.iter().find(|home| first.as_ref().is_some_and(|first| same(first, &tool.paths(home)[0]))).and_then(|home| tool.versions(home).first().map(|version| tool.line(version)));
    let rows: Vec<String> = installed(run)?.into_iter().filter(|row| tool.owns(&row[1]) && !row[3].is_empty()).map(|row| row[1].clone()).collect();
    if rows.is_empty() {
        return Err("обновления больше нет".into());
    }
    let done = rows.iter().try_fold(false, |restart, id| upgrade(run, id).map(|more| restart | more));
    let after = Environment::read()?;
    let still = line.filter(|line| after.homes(tool).iter().flat_map(|home| tool.versions(home)).any(|version| tool.line(&version) == *line));
    if let Some(line) = still {
        choose(tool, &line, &homes.iter().flat_map(|home| tool.paths(home)).collect::<Vec<_>>(), backups)?;
    }
    done
}

// The page.

/// `run` None: at once, without winget.
fn state(run: Option<Run>) -> Res<Value> {
    let now = Environment::read()?;
    let mut problem = String::new();
    let rows = run.map_or(vec![], |run| installed(run).unwrap_or_else(|e| { problem = e; vec![] }));
    let tools: Vec<Value> = TOOLS.iter().map(|tool| {
        let first = now.first(tool);
        let mut versions: Vec<(String, String, bool)> = vec![];
        for home in now.homes(tool) {
            let on = first.as_ref().is_some_and(|first| same(first, &tool.paths(&home)[0]));
            versions.extend(tool.versions(&home).into_iter().enumerate().map(|(i, version)| (version, home.clone(), on && i == 0)));
        }
        versions.sort_by_key(|(version, _, on)| (!on, std::cmp::Reverse(numbers(version))));
        let lines = match run {
            Some(run) if problem.is_empty() => lines(run, tool).unwrap_or_else(|e| { problem = e; vec![] }),
            _ => vec![],
        };
        // An unknown folder: a program that keeps versions itself. The alias of the Store only opens the Store.
        let other = first.filter(|first| !versions.iter().any(|(_, _, on)| *on) && !first.to_lowercase().ends_with(r"\microsoft\windowsapps"));
        json!({
            "id": tool.id, "name": tool.name, "alone": tool.alone, "other": other,
            "versions": versions.iter().map(|(version, home, on)| json!({ "version": version, "home": home, "on": on, "line": tool.line(version) })).collect::<Vec<_>>(),
            "lines": lines.iter().map(|(line, version)| json!({ "line": line, "version": version })).collect::<Vec<_>>(),
            "updates": rows.iter().filter(|row| tool.owns(&row[1]) && !row[3].is_empty()).map(|row| json!({ "version": row[2], "available": row[3] })).collect::<Vec<_>>(),
        })
    }).collect();
    let variables: Vec<Value> = (0..2).map(|place| now.0[place].iter().map(|variable| {
        let folders = same(&variable.name, PATH).then(|| now.path(place).into_iter().filter(|folder| !folder.raw.trim().is_empty())
            .map(|folder| json!({ "path": folder.raw, "missing": !PathBuf::from(&folder.real).is_dir() })).collect::<Vec<_>>());
        json!({ "name": variable.name, "value": variable.text, "folders": folders })
    }).collect()).collect();
    Ok(json!({ "tools": tools, "variables": { "windows": variables[0], "mine": variables[1] }, "error": problem, "ready": run.is_some() }))
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let word = |name: &str| m[name].as_str().unwrap_or_default();
    let tool = || TOOLS.iter().find(|tool| tool.id == word("tool")).ok_or_else(|| "Неизвестная программа.".to_string());
    Some(match op {
        "devState" => state(if m["quick"] == true { None } else { Some(&winget) }),
        "devTake" => tool().and_then(|tool| take(&winget, tool, word("line"), &backups(word("local"))?)).map(Value::from),
        "devUpgrade" => tool().and_then(|tool| renew(&winget, tool, &backups(word("local"))?)).map(Value::from),
        // The editor of Windows itself.
        "devEdit" => tweaks::open((format!(r"{}\rundll32.exe", system_directory()), "sysdm.cpl,EditEnvironmentVariables".into())).map(Value::from),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn tool(id: &str) -> &'static Tool {
        TOOLS.iter().find(|tool| tool.id == id).unwrap()
    }

    fn path(text: &str) -> Vec<Folder> {
        text.split(';').filter(|raw| !raw.is_empty()).map(|raw| Folder { raw: raw.into(), real: raw.replace("%JAVA_HOME%", r"C:\PF\Java\17").trim_end_matches('\\').into() }).collect()
    }

    fn text(path: &[Folder]) -> String {
        path.iter().map(|folder| folder.raw.as_str()).collect::<Vec<_>>().join(";")
    }

    fn arranged(paths: [&str; 2], own: &[&str], chosen: &[&str], mine: bool, holding: &[&str]) -> Res<[String; 2]> {
        let list = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        arrange(paths.map(path), &list(own), &list(chosen), mine, &|folder| holding.iter().chain(chosen.first()).any(|own| same(own, folder))).map(|paths| paths.map(|path| text(&path)))
    }

    #[test]
    fn a_version_takes_the_place_of_the_one_before() {
        let (old, new) = ([r"C:\PF\Python312", r"C:\PF\Python312\Scripts"], [r"C:\PF\Python313", r"C:\PF\Python313\Scripts"]);
        let own = [old, new].concat();
        // Everything else stays as it was written, in its order.
        assert_eq!(arranged([r"%SystemRoot%\system32;C:\PF\python312\;C:\PF\Python312\Scripts\;C:\Git", r"C:\Apps"], &own, &new, false, &old),
            Ok([r"%SystemRoot%\system32;C:\PF\Python313;C:\PF\Python313\Scripts;C:\Git".into(), r"C:\Apps".into()]));
        // Not in PATH yet: after what is of Windows, before the alias of the Store in the PATH of the user.
        assert_eq!(arranged([r"C:\Windows", r"C:\Apps;C:\WindowsApps"], &own, &new, false, &[r"C:\WindowsApps"]), Ok([r"C:\Windows;C:\PF\Python313;C:\PF\Python313\Scripts".into(), r"C:\Apps;C:\WindowsApps".into()]));
        assert_eq!(arranged([r"C:\Windows", r"C:\Apps;C:\WindowsApps"], &[], &[r"D:\Py"], true, &[r"C:\WindowsApps"]), Ok([r"C:\Windows".into(), r"C:\Apps;D:\Py;C:\WindowsApps".into()]));
        assert_eq!(arranged(["", ""], &[], &[r"D:\Py"], true, &[]), Ok(["".into(), r"D:\Py".into()]));
    }

    #[test]
    fn a_version_of_the_user_wins_over_one_of_windows() {
        assert_eq!(arranged([r"C:\Windows;%JAVA_HOME%\bin", r"C:\Apps"], &[r"C:\PF\Java\17\bin", r"D:\jdk\bin"], &[r"D:\jdk\bin"], true, &[r"C:\PF\Java\17\bin"]), Ok([r"C:\Windows".into(), r"D:\jdk\bin;C:\Apps".into()]));
        // A folder of another program is not taken out: nothing is written, the user is told.
        let error = arranged([r"C:\Windows;C:\Chocolatey\bin", ""], &[r"D:\Py"], &[r"D:\Py"], true, &[r"C:\Chocolatey\bin"]).unwrap_err();
        assert!(error.contains(r"C:\Chocolatey\bin"), "{error}");
        // In the PATH of Windows there is room before it.
        assert_eq!(arranged([r"C:\Windows;C:\Chocolatey\bin", ""], &[], &[r"C:\PF\Py"], false, &[r"C:\Chocolatey\bin"]), Ok([r"C:\Windows;C:\PF\Py;C:\Chocolatey\bin".into(), "".into()]));
    }

    #[test]
    fn versions_belong_to_lines() {
        for (id, version, line) in [("node", "24.18.0", "24"), ("python", "3.13.1", "3.13"), ("java", "21.0.5", "21"), ("java", "1.8.0_452", "8"), ("java", "25", "25"), ("dotnet", "10.0.301", "10"), ("go", "1.27.5", ""), ("git", "2.55.0", "")] {
            assert_eq!(tool(id).line(version), line, "{id} {version}");
        }
        for (id, package, line) in [("node", "OpenJS.NodeJS.22", Some("22")), ("node", "OpenJS.NodeJS.LTS", None), ("node", "OpenJS.NodeJS", None), ("python", "Python.Python.3.13", Some("3.13")),
            ("java", "EclipseAdoptium.Temurin.21.JDK", Some("21")), ("java", "EclipseAdoptium.Temurin.21.JRE", None), ("dotnet", "Microsoft.DotNet.SDK.3_1", None), ("dotnet", "Microsoft.DotNet.SDK.Preview", None),
            ("go", "GoLang.Go", Some("")), ("git", "Git.Git.Old", None)] {
            assert_eq!(tool(id).line_of(package), line, "{package}");
        }
        assert!(tool("node").owns("OpenJS.NodeJS") && tool("node").owns("OpenJS.NodeJS.LTS") && !tool("node").owns("OpenJS.NodeJSX") && !tool("rust").owns(""));
        assert!(numbers("3.13.1") > numbers("3.9.13") && numbers("24.18.0") > numbers("22.24.0"));
    }

    const FOUND: &str = "Name        Id                Version\r\n--------------------------------------\r\nNode.js     OpenJS.NodeJS     26.12.1\r\nNode.js 22  OpenJS.NodeJS.22  22.24.0\r\n\
        Node.js 9   OpenJS.NodeJS.9   9.1.0\r\nNode.js 26  OpenJS.NodeJS.26  26.12.1\r\n";
    const HERE: &str = "Name     Id                Version  Available\r\n---------------------------------------------\r\nNode.js  OpenJS.NodeJS.24  24.18.0  24.22.3\r\n";

    /// `refused`: the command winget fails at.
    fn fake<'a>(refused: &'a str, log: &'a RefCell<Vec<String>>) -> impl Fn(&[&str]) -> Res<(u32, String)> + 'a {
        move |arguments| match arguments[0] {
            "search" => Ok((0, FOUND.into())),
            "list" => Ok((0, HERE.into())),
            command => {
                let after = |name: &str| arguments.iter().position(|a| *a == name).map(|i| arguments[i + 1]).unwrap_or_default();
                let line = format!("{command} {} {}", after("--id"), after("--version")).trim().to_string();
                let code = if !refused.is_empty() && line.starts_with(refused) { 0x8A15_0107 } else { 0 };
                log.borrow_mut().push(line);
                Ok((code, String::new()))
            }
        }
    }

    #[test]
    fn an_older_node_replaces_a_newer_one() {
        let log = RefCell::default();
        let node = tool("node");
        assert_eq!(lines(&fake("", &log), node).unwrap().iter().map(|(line, _)| line.as_str()).collect::<Vec<_>>(), ["26", "22", "9"]);
        assert_eq!(install(&fake("", &log), node, "26"), Ok(false));
        assert_eq!(log.take(), ["install OpenJS.NodeJS.26"]);
        assert_eq!(install(&fake("", &log), node, "22"), Ok(false));
        assert_eq!(log.take(), ["download OpenJS.NodeJS.22", "uninstall OpenJS.NodeJS.24", "install OpenJS.NodeJS.22"]);
        // Without the internet the old version stays.
        assert!(install(&fake("download", &log), node, "22").is_err());
        assert_eq!(log.take(), ["download OpenJS.NodeJS.22"]);
        assert!(install(&fake("uninstall", &log), node, "22").is_err());
        assert_eq!(log.take().len(), 2);
        // The new one fails: the old one comes back, in its own version.
        assert!(install(&fake("install OpenJS.NodeJS.22", &log), node, "22").unwrap_err().contains("24.18.0 возвращена"));
        assert_eq!(log.take().last().unwrap(), "install OpenJS.NodeJS.24 24.18.0");
        assert!(install(&fake("install", &log), node, "22").unwrap_err().contains("ещё раз"));
        log.take();
        // What the page sends is looked for in the catalogue first.
        for line in ["", "99", "22 --force", "*"] {
            assert!(install(&fake("", &log), node, line).is_err());
        }
        assert!(log.take().is_empty());
    }

    /// Only reads. --nocapture shows what this PC has.
    #[test]
    #[ignore = "needs winget and the network"]
    fn the_real_tools() {
        let state = state(Some(&winget)).unwrap();
        for tool in state["tools"].as_array().unwrap() {
            println!("{} {} other={} updates={} lines={}", tool["id"], tool["versions"], tool["other"], tool["updates"], tool["lines"].as_array().unwrap().len());
        }
        println!("error={} {:#}", state["error"], state["variables"]["windows"]);
    }
}
