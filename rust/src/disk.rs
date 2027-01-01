//! Folder sizes and duplicate files. A whole NTFS drive is read from its Master File Table (mft.rs), anything else is walked folder by
//! folder. Folders are walked and files are compared on all processor threads.
use crate::mft::{self, Tree};
use rayon::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::Duration;

pub type Res<T> = Result<T, String>;

const DIRECTORY: u32 = 0x10;
const SYSTEM: u32 = 0x4;
const REPARSE_POINT: u32 = 0x400;
const OFFLINE: u32 = 0x1000;
const RECALL: u32 = 0x40_0000; // a cloud file: reading it would download it
pub(crate) const MAX_DEPTH: usize = 256;
pub const CANCELLED: &str = "cancelled";

// shortcut: reads in parallel, which suits SSDs; a spinning disk would be faster with one thread, ask it for its seek penalty if one appears.
pub(crate) static POOL: LazyLock<rayon::ThreadPool> = LazyLock::new(|| {
    // Stolen folders nest on top of each other, hence the large stack (only the touched part takes up memory).
    rayon::ThreadPoolBuilder::new().stack_size(64 << 20).thread_name(|i| format!("disk-{i}")).build().expect("потоки")
});

#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) files: AtomicU64,
    folders: AtomicU64,
    pub(crate) bytes: AtomicU64,
    pub(crate) skipped: AtomicU64,
    stop: AtomicBool,
    want_path: AtomicBool,
    path: Mutex<String>,
}

impl Progress {
    pub(crate) fn check(&self) -> Res<()> {
        if self.stop.load(Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
    }
    pub(crate) fn skip(&self) {
        self.skipped.fetch_add(1, Relaxed);
    }
    /// Counts one more folder of a scan.
    fn enter(&self, path: impl FnOnce() -> String) -> Res<()> {
        self.check()?;
        self.folders.fetch_add(1, Relaxed);
        if self.want_path.swap(false, Relaxed) {
            *self.path.lock().unwrap() = path().trim_start_matches(r"\\?\").into();
        }
        Ok(())
    }
    fn add(&self, folder: &Folder) {
        self.files.fetch_add(folder.files.len() as u64, Relaxed);
        self.bytes.fetch_add(folder.files.iter().map(|f| f.1).sum(), Relaxed);
    }
}

/// Runs `work` on the pool. `report` is called from the calling thread and stops the work by returning false.
pub(crate) fn run<T: Send>(report: &mut dyn FnMut(&Value) -> bool, work: impl FnOnce(&Progress) -> Res<T> + Send) -> Res<T> {
    let progress = Progress::default();
    if !report(&json!({ "files": 0, "folders": 0, "bytes": 0, "path": "" })) {
        return Err(CANCELLED.into());
    }
    let (send, receive) = mpsc::channel();
    POOL.in_place_scope(|scope| {
        scope.spawn(|_| drop(send.send(work(&progress))));
        loop {
            match receive.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("внутренняя ошибка".into()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let path = progress.path.lock().unwrap().clone();
                    progress.want_path.store(true, Relaxed);
                    if !report(&json!({ "files": progress.files.load(Relaxed), "folders": progress.folders.load(Relaxed),
                        "bytes": progress.bytes.load(Relaxed), "path": path })) {
                        progress.stop.store(true, Relaxed);
                    }
                }
            }
        }
    })
}

pub(crate) struct Node {
    pub(crate) bytes: u64,
    pub(crate) name: u32, // where it starts in DiskIndex::names
    pub(crate) length: u32,
    pub(crate) parent: i32,
    pub(crate) files: i32, // -1: a file
    pub(crate) end: u32,   // the first node after this subtree
    pub(crate) changed: u32, // seconds since 1970; of a folder: its newest file
}

/// Windows counts 100 ns since 1601.
pub(crate) fn unix(time: u64) -> u32 {
    (time / 10_000_000).saturating_sub(11_644_473_600).try_into().unwrap_or(0)
}

/// One string holds the names of all its files, one after another: an allocation for each would take longer than everything else done here.
struct Folder {
    name: Box<str>,
    names: String,
    files: Vec<(u32, u64, u32)>, // length of the name, size, time of the last change
    folders: Vec<Folder>,
}

impl Folder {
    fn new(name: Box<str>) -> Folder {
        Folder { name, names: String::new(), files: vec![], folders: vec![] }
    }
    fn push(&mut self, name: &str, size: u64, changed: u32) {
        self.names.push_str(name);
        self.files.push((name.len() as u32, size, changed));
    }
}

/// The files of one folder, and its subfolders still to be read.
fn list(path: &Path, name: Box<str>, depth: usize, progress: &Progress) -> io::Result<(Folder, Vec<(PathBuf, Box<str>)>)> {
    let (mut folder, mut subfolders) = (Folder::new(name), vec![]);
    for item in fs::read_dir(path)? {
        // Attributes and size come with the listing itself: nothing is opened here.
        let Ok((item, meta)) = item.and_then(|i| i.metadata().map(|m| (i, m))) else {
            progress.skip();
            break;
        };
        let name = item.file_name();
        if meta.file_attributes() & REPARSE_POINT != 0 {
            progress.skip();
        } else if meta.file_attributes() & DIRECTORY == 0 {
            folder.push(&name.to_string_lossy(), meta.file_size(), unix(meta.last_write_time()));
        } else if depth >= MAX_DEPTH {
            progress.skip();
        } else {
            subfolders.push((item.path(), name.to_string_lossy().into()));
        }
    }
    Ok((folder, subfolders))
}

fn walk(path: &Path, name: Box<str>, depth: usize, progress: &Progress) -> Res<Folder> {
    progress.enter(|| path.to_string_lossy().into_owned())?;
    let (mut folder, subfolders) = match list(path, name.clone(), depth, progress) {
        Ok(listing) => listing,
        Err(e) if depth == 0 => return Err(e.to_string()),
        Err(_) => {
            progress.skip();
            return Ok(Folder::new(name));
        }
    };
    progress.add(&folder);
    folder.folders = subfolders.into_par_iter().map(|(path, name)| walk(&path, name, depth + 1, progress)).collect::<Res<_>>()?;
    Ok(folder)
}

/// Depth-first layout: every subtree is contiguous. A name is stored once, paths are rebuilt on demand.
pub struct DiskIndex {
    pub(crate) nodes: Vec<Node>,
    names: String,
    removed: HashSet<usize>,
    copies: Vec<Vec<usize>>,
    skipped: u64,
    folders: u64,
}

fn flatten(folder: Folder, parent: i32, nodes: &mut Vec<Node>, names: &mut String) {
    let id = nodes.len();
    nodes.push(Node { bytes: 0, name: names.len() as u32, length: folder.name.len() as u32, parent, files: 0, end: 0, changed: 0 });
    names.push_str(&folder.name);
    let (mut bytes, mut files, mut changed) = (0, folder.files.len() as i32, 0);
    let mut name = names.len() as u32;
    names.push_str(&folder.names);
    for (length, size, time) in folder.files {
        let end = nodes.len() as u32 + 1;
        nodes.push(Node { bytes: size, name, length, parent: id as i32, files: -1, end, changed: time });
        name += length;
        bytes += size;
        changed = changed.max(time);
    }
    for sub in folder.folders {
        let at = nodes.len();
        flatten(sub, id as i32, nodes, names);
        bytes += nodes[at].bytes;
        files += nodes[at].files;
        changed = changed.max(nodes[at].changed);
    }
    let end = nodes.len() as u32;
    nodes[id] = Node { bytes, files, end, changed, ..nodes[id] };
}

/// The extension with its dot, empty when there is none.
fn extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot + 1 < name.len() => &name[dot..],
        _ => "",
    }
}

fn type_name(extension: &str) -> &str {
    if extension.is_empty() { "Без расширения" } else { extension }
}

pub(crate) fn contains(name: &str, lowered: &str) -> bool {
    if lowered.is_empty() || !name.is_ascii() {
        return name.to_lowercase().contains(lowered);
    }
    let lowered = lowered.as_bytes();
    name.as_bytes().windows(lowered.len()).any(|part| part[0].to_ascii_lowercase() == lowered[0] && part.eq_ignore_ascii_case(lowered))
}

fn has_extension(name: &str, lowered: &str) -> bool {
    let own = extension(name);
    if own.is_ascii() { own.eq_ignore_ascii_case(lowered) } else { own.to_lowercase() == lowered }
}

/// The first `n` ids in the order of their keys, on all threads. What lies beyond stays unsorted. The id breaks ties, so pages never overlap.
fn first<K: Send>(ids: &[usize], n: usize, key: impl Fn(usize) -> K + Sync, compare: impl Fn(&K, &K) -> Ordering + Sync) -> Vec<usize> {
    let compare = |a: &(K, usize), b: &(K, usize)| compare(&a.0, &b.0).then(a.1.cmp(&b.1));
    let best = |mut items: Vec<(K, usize)>| {
        if n < items.len() {
            items.select_nth_unstable_by(n, compare);
            items.truncate(n);
        }
        items
    };
    POOL.install(|| {
        let parts = ids.par_chunks(1 << 14).map(|part| best(part.iter().map(|&id| (key(id), id)).collect()));
        let mut found = best(parts.collect::<Vec<_>>().into_iter().flatten().collect());
        found.par_sort_unstable_by(compare);
        found.into_iter().map(|item| item.1).collect()
    })
}

fn check_name(name: &str) -> Res<()> {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ').to_uppercase();
    let numbered = |prefix: &str| stem.strip_prefix(prefix).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n));
    let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT");
    if name.trim().is_empty() || name.encode_utf16().count() > 255 || name.ends_with([' ', '.']) || reserved
        || name.contains(|c: char| c < ' ' || "\"<>|:*?\\/".contains(c)) {
        return Err("Недопустимое имя файла или папки.".into());
    }
    Ok(())
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn CompareStringEx(locale: *const u16, flags: u32, a: *const u16, a_len: i32, b: *const u16, b_len: i32,
        version: *const u8, reserved: *const u8, param: isize) -> i32;
}

/// The prefix lifts the 260 character limit.
pub(crate) fn long_path(path: &str) -> String {
    match path.strip_prefix(r"\\") {
        Some(share) => format!(r"\\?\UNC\{share}"),
        None => format!(r"\\?\{path}"),
    }
}

/// Unlike fs::rename, never replaces an existing file.
fn move_item(from: &str, to: &str) -> io::Result<()> {
    let wide = |path: &str| -> Vec<u16> { long_path(path).encode_utf16().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// The user's own alphabetical order, case ignored.
pub(crate) fn compare_names(a: &[u16], b: &[u16]) -> Ordering {
    const LINGUISTIC_IGNORECASE: u32 = 0x10;
    let order = unsafe {
        CompareStringEx(std::ptr::null(), LINGUISTIC_IGNORECASE, a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32,
            std::ptr::null(), std::ptr::null(), 0)
    };
    if order == 0 { a.cmp(b) } else { order.cmp(&2) }
}

fn open(path: &str) -> io::Result<File> {
    const SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    fs::OpenOptions::new().read(true).custom_flags(SEQUENTIAL_SCAN).open(long_path(path))
}

type Hash = [u8; 32];

/// SHA-256 of the whole file.
fn hash(mut file: File, progress: &Progress) -> Res<Hash> {
    let size = file.metadata().map_err(|e| e.to_string())?.file_size();
    let mut buffer = vec![0; size.clamp(1, 1 << 20) as usize];
    let mut hash = Sha256::new();
    loop {
        progress.check()?;
        match file.read(&mut buffer).map_err(|e| e.to_string())? {
            0 => return Ok(hash.finalize().into()),
            n => hash.update(&buffer[..n]),
        }
    }
}

const SAMPLE: u64 = 4096;
const SMALL: u64 = 128 << 10; // read whole at once: opening a file a second time costs more than reading this much

/// SHA-256 of the start, the middle and the end: enough to tell most files of one size apart without reading them.
fn sample(mut file: File, size: u64) -> io::Result<Hash> {
    let mut buffer = [0; SAMPLE as usize];
    let mut hash = Sha256::new();
    for at in [0, size / 2, size - SAMPLE] {
        file.seek(SeekFrom::Start(at.min(size - SAMPLE)))?;
        file.read_exact(&mut buffer)?;
        hash.update(buffer);
    }
    Ok(hash.finalize().into())
}

impl DiskIndex {
    pub fn scan(root: &str, report: &mut dyn FnMut(&Value) -> bool) -> Res<DiskIndex> {
        run(report, |progress| {
            // The prefix also keeps names with a dot or a space at the end apart from those without.
            let path = std::path::absolute(root).map_err(|e| e.to_string())?;
            if let [drive, b':', b'\\'] = path.as_os_str().as_encoded_bytes() {
                match mft::read(*drive as char, root, progress) {
                    Ok(Tree { nodes, names, folders, skipped }) => return Ok(DiskIndex { nodes, names, removed: HashSet::new(), copies: vec![], skipped, folders }),
                    Err(e) if e == CANCELLED => return Err(e),
                    // No administrator rights or not NTFS.
                    Err(_) => [&progress.files, &progress.bytes].into_iter().for_each(|count| count.store(0, Relaxed)),
                }
            }
            let tree = walk(Path::new(&long_path(&path.to_string_lossy())), root.into(), 0, progress)?;
            let folders = progress.folders.load(Relaxed);
            let count = progress.files.load(Relaxed) + folders;
            let mut nodes = Vec::with_capacity(count as usize);
            let mut names = String::with_capacity(count as usize * 24);
            flatten(tree, -1, &mut nodes, &mut names);
            if nodes.len() > i32::MAX as usize || names.len() > u32::MAX as usize {
                return Err("Слишком много файлов.".into());
            }
            names.shrink_to_fit();
            Ok(DiskIndex { nodes, names, removed: HashSet::new(), copies: vec![], skipped: progress.skipped.load(Relaxed), folders })
        })
    }

    pub fn info(&self) -> Value {
        json!({ "files": self.nodes[0].files, "folders": self.folders, "bytes": self.nodes[0].bytes, "skipped": self.skipped })
    }

    fn node(&self, id: i64) -> Res<usize> {
        usize::try_from(id).ok().filter(|&i| i < self.nodes.len()).ok_or("Обновите результаты сканирования.".into())
    }

    pub(crate) fn name(&self, id: usize) -> &str {
        let n = &self.nodes[id];
        &self.names[n.name as usize..][..n.length as usize]
    }

    /// The nodes of a range without the removed subtrees.
    fn kept(&self, range: Range<usize>) -> Vec<Range<usize>> {
        let mut removed: Vec<usize> = self.removed.iter().copied().filter(|id| range.contains(id)).collect();
        removed.sort_unstable();
        let (mut kept, mut at) = (vec![], range.start);
        for id in removed {
            if id >= at {
                kept.push(at..id);
                at = self.nodes[id].end as usize;
            }
        }
        kept.push(at..range.end);
        kept
    }

    pub fn full_path(&self, id: usize) -> Res<String> {
        let mut parts = vec![];
        let mut at = id as i32;
        while at >= 0 {
            if self.removed.contains(&(at as usize)) {
                return Err("Объект уже удалён.".into());
            }
            parts.push(self.name(at as usize));
            at = self.nodes[at as usize].parent;
        }
        let mut path = parts.pop().unwrap_or_default().to_string();
        for part in parts.into_iter().rev() {
            if !path.ends_with('\\') {
                path.push('\\');
            }
            path.push_str(part);
        }
        Ok(path)
    }

    /// The path, if it is still the object the page showed and may be changed.
    pub fn checked_path(&self, id: usize, expected: &str) -> Res<String> {
        let path = Path::new(expected);
        if id == 0 || self.full_path(id)? != expected || std::path::absolute(path).ok().as_deref().and_then(Path::to_str) != Some(expected) {
            return Err("Обновите результаты сканирования.".into());
        }
        for p in path.ancestors() {
            let attributes = fs::symlink_metadata(p).map_err(|e| e.to_string())?.file_attributes();
            let name = match p.components().next_back() {
                Some(Component::Normal(name)) => name.to_string_lossy(),
                _ => "".into(),
            };
            // U+FFFD stands for what is not valid Unicode, so the shown name may belong to another file.
            if name.ends_with([' ', '.']) || name.contains('\u{FFFD}') || attributes & REPARSE_POINT != 0 || name.eq_ignore_ascii_case("$Recycle.Bin")
                || p == path && (attributes & SYSTEM != 0 || (attributes & DIRECTORY != 0) != (self.nodes[id].files >= 0)) {
                return Err("Нельзя изменить системный объект, ссылку или изменившийся путь.".into());
            }
        }
        Ok(expected.into())
    }

    pub fn rename(&mut self, id: usize, expected: &str, name: &str) -> Res<()> {
        let source = self.checked_path(id, expected)?;
        check_name(name)?;
        let folder = &source[..source.rfind('\\').ok_or("Недопустимый объект.")? + 1];
        move_item(&source, &format!("{folder}{name}")).map_err(|e| e.to_string())?;
        (self.nodes[id].name, self.nodes[id].length) = (self.names.len() as u32, name.len() as u32);
        self.names.push_str(name);
        Ok(())
    }

    /// Ids stay valid for what the page shows; whole removed subtrees are skipped.
    pub fn remove(&mut self, id: usize) -> Res<()> {
        if id == 0 {
            return Err("Недопустимый объект.".into());
        }
        self.full_path(id)?; // neither it nor a folder above is removed yet
        self.removed.insert(id);
        let mut i = id;
        while i < self.nodes[id].end as usize {
            if i != id && self.removed.contains(&i) {
                i = self.nodes[i].end as usize;
                continue;
            }
            if self.nodes[i].files >= 0 {
                self.folders -= 1;
            }
            i += 1;
        }
        let (bytes, files) = (self.nodes[id].bytes, if self.nodes[id].files < 0 { 1 } else { self.nodes[id].files });
        let mut at = self.nodes[id].parent;
        while at >= 0 {
            let parent = &mut self.nodes[at as usize];
            parent.bytes -= bytes;
            parent.files -= files;
            at = parent.parent;
        }
        let gone = id..self.nodes[id].end as usize;
        self.copies.retain_mut(|group| {
            group.retain(|copy| !gone.contains(copy));
            group.len() > 1
        });
        Ok(())
    }

    fn row(&self, id: usize) -> Res<Value> {
        let n = &self.nodes[id];
        Ok(json!({ "id": id, "name": self.name(id), "bytes": n.bytes, "files": n.files, "changed": n.changed, "path": self.full_path(id)?, "extension": null }))
    }

    /// What lies directly in a folder.
    fn children(&self, folder: usize) -> Vec<usize> {
        let (mut ids, mut i) = (vec![], folder + 1);
        while i < self.nodes[folder].end as usize {
            if !self.removed.contains(&i) {
                ids.push(i);
            }
            i = self.nodes[i].end as usize;
        }
        ids
    }

    /// The map of a folder: everything of at least `least` bytes, the largest first, the content of a folder inside it.
    fn map(&self, folder: usize, least: u64, levels: usize) -> Vec<Value> {
        let mut ids = self.children(folder);
        ids.retain(|&id| self.nodes[id].bytes >= least);
        ids.sort_by_key(|&id| Reverse(self.nodes[id].bytes));
        ids.into_iter().map(|id| {
            let n = &self.nodes[id];
            let inside = if levels > 0 && n.files >= 0 { self.map(id, least, levels - 1) } else { vec![] };
            json!({ "id": id, "name": self.name(id), "bytes": n.bytes, "files": n.files, "inside": inside })
        }).collect()
    }

    /// Extension in lower case, bytes, number of files.
    fn types(&self, files: &[usize]) -> Vec<(String, u64, i64)> {
        let count = |part: &[usize]| {
            let mut groups: HashMap<&str, (u64, i64)> = HashMap::new();
            for &id in part {
                let group = groups.entry(extension(self.name(id))).or_default();
                *group = (group.0 + self.nodes[id].bytes, group.1 + 1);
            }
            groups
        };
        let parts: Vec<_> = POOL.install(|| files.par_chunks(1 << 14).map(count).collect());
        let mut groups: HashMap<String, (u64, i64)> = HashMap::new();
        for (ext, (bytes, count)) in parts.into_iter().flatten() {
            let group = groups.entry(ext.to_lowercase()).or_default();
            *group = (group.0 + bytes, group.1 + count);
        }
        groups.into_iter().map(|(ext, (bytes, count))| (ext, bytes, count)).collect()
    }

    pub fn query(&self, folder: usize, mode: &str, text: &str, wanted: Option<&str>, sort: &str, page: usize) -> Res<Value> {
        const PAGE: usize = 80;
        const TILES: usize = 36;
        const TYPES: usize = 12;
        const LEVELS: usize = 12;
        const SMALLEST: u64 = 1500; // of the map: about 15 x 15 pixels
        let root = &self.nodes[folder];
        if root.files < 0 {
            return Err("Выберите папку.".into());
        }
        let mut trail = vec![];
        let mut at = folder as i32;
        while at >= 0 {
            trail.push(self.row(at as usize)?);
            at = self.nodes[at as usize].parent;
        }
        trail.reverse();

        let (text, wanted) = (text.to_lowercase(), wanted.map(str::to_lowercase));
        let files = || -> Vec<usize> {
            let kept = self.kept(folder + 1..root.end as usize);
            POOL.install(|| kept.into_par_iter().flat_map(|range| range.into_par_iter().with_min_len(1 << 14)).filter(|&id| self.nodes[id].files < 0).collect())
        };
        let ids = if mode == "tree" { self.children(folder) } else { files() };
        let type_row = |t: &(String, u64, i64)| json!({ "id": -1, "name": type_name(&t.0), "bytes": t.1, "files": t.2, "path": null, "extension": t.0 });

        if mode == "types" {
            let mut types = self.types(&ids);
            types.retain(|t| contains(type_name(&t.0), &text));
            types.sort_by(|a, b| type_name(&a.0).cmp(type_name(&b.0)));
            let total: u64 = types.iter().map(|t| t.1).sum();
            let mut largest = types.clone();
            largest.sort_by_key(|t| Reverse(t.1));
            match sort {
                "name" => {}
                "small" => types.sort_by_key(|t| t.1),
                _ => types.clone_from(&largest),
            }
            let pages = types.len().div_ceil(PAGE).max(1);
            let page = page.min(pages - 1);
            return Ok(json!({ "rows": types.iter().skip(page * PAGE).take(PAGE).map(type_row).collect::<Vec<_>>(),
                "tiles": largest.iter().take(TILES).map(type_row).collect::<Vec<_>>(),
                "trail": trail, "total": total, "count": types.len(), "page": page, "pages": pages }));
        }

        let ids = if text.is_empty() && wanted.is_none() { ids } else {
            POOL.install(|| ids.into_par_iter().with_min_len(1 << 12).filter(|&id| {
                let name = self.name(id);
                wanted.as_ref().is_none_or(|w| has_extension(name, w)) && contains(name, &text)
            }).collect())
        };
        let bytes = |id: usize| self.nodes[id].bytes;
        let total: u64 = POOL.install(|| ids.par_iter().map(|&id| bytes(id)).sum());
        let count = ids.len();
        let pages = count.div_ceil(PAGE).max(1);
        let page = page.min(pages - 1);
        // The page shows the map and the types next to a folder; a search narrows only the table.
        let plain = mode == "tree" && text.is_empty();
        let tiles = if plain { self.map(folder, (root.bytes / SMALLEST).max(1), LEVELS) } else {
            first(&ids, TILES, bytes, |a, b| b.cmp(a)).into_iter().map(|id| self.row(id)).collect::<Res<Vec<_>>>()?
        };
        let mut types = if plain { self.types(&files()) } else { vec![] };
        types.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let types: Vec<_> = types.iter().take(TYPES).map(type_row).collect();
        let last = (page + 1) * PAGE;
        let shown = match sort {
            "name" => first(&ids, last, |id| self.name(id).encode_utf16().collect::<Vec<u16>>(), |a, b| compare_names(a, b)),
            "small" => first(&ids, last, bytes, u64::cmp),
            _ => first(&ids, last, bytes, |a, b| b.cmp(a)),
        };
        let rows = shown.into_iter().skip(page * PAGE).map(|id| self.row(id)).collect::<Res<Vec<_>>>()?;
        Ok(json!({ "rows": rows, "tiles": tiles, "types": types, "trail": trail, "total": total, "count": count, "page": page, "pages": pages }))
    }

    /// Returns how many files could not be compared.
    pub fn find_copies(&mut self, minimum: u64, report: &mut dyn FnMut(&Value) -> bool) -> Res<u64> {
        self.copies.clear();
        let index = &*self;
        let (copies, skipped) = run(report, |progress| {
            let mut sizes: HashMap<u64, Vec<usize>> = HashMap::new();
            let mut i = 1;
            while i < index.nodes.len() {
                let n = &index.nodes[i];
                if index.removed.contains(&i) || index.name(i).eq_ignore_ascii_case("$Recycle.Bin") {
                    i = n.end as usize;
                    continue;
                }
                if n.files < 0 && n.bytes >= minimum.max(1) {
                    sizes.entry(n.bytes).or_default().push(i);
                }
                i += 1;
            }
            sizes.retain(|_, group| group.len() > 1);

            // A file that cannot be read is only skipped; a cancelled search ends everything.
            let matching = |ids: Vec<usize>, whole: bool| -> Res<HashMap<(u64, Hash), Vec<usize>>> {
                let keys: Res<Vec<_>> = ids.into_par_iter().with_max_len(1).map(|id| {
                    progress.check()?;
                    let size = index.nodes[id].bytes;
                    let key = index.full_path(id).ok().and_then(|path| open(&path).ok()).and_then(|file| {
                        let meta = file.metadata().ok()?;
                        let usable = meta.file_attributes() & (OFFLINE | RECALL | REPARSE_POINT | SYSTEM) == 0 && meta.file_size() == size;
                        if !usable { None } else if whole { hash(file, progress).ok() } else { sample(file, size).ok() }
                    });
                    progress.check()?;
                    if key.is_some() { progress.files.fetch_add(1, Relaxed); } else { progress.skip(); }
                    Ok(key.map(|key| ((size, key), id)))
                }).collect();
                let mut groups: HashMap<_, Vec<usize>> = HashMap::new();
                for (key, id) in keys?.into_iter().flatten() {
                    groups.entry(key).or_default().push(id);
                }
                groups.retain(|_, group| group.len() > 1);
                Ok(groups)
            };
            let (small, large): (Vec<_>, Vec<_>) = sizes.into_iter().partition(|(size, _)| *size <= SMALL);
            let mut whole: Vec<usize> = small.into_iter().flat_map(|(_, ids)| ids).collect();
            whole.extend(matching(large.into_iter().flat_map(|(_, ids)| ids).collect(), false)?.into_values().flatten());
            // The largest files first, or one of them is left running alone at the end.
            whole.sort_unstable_by_key(|&id| (Reverse(index.nodes[id].bytes), id));
            let mut copies: Vec<Vec<usize>> = matching(whole, true)?.into_values().collect();
            copies.sort_unstable_by_key(|group| (Reverse(index.nodes[group[0]].bytes), group[0]));
            Ok((copies, progress.skipped.load(Relaxed)))
        })?;
        self.copies = copies;
        Ok(skipped)
    }

    pub fn copies(&self, page: usize) -> Res<Value> {
        const PAGE: usize = 12;
        let pages = self.copies.len().div_ceil(PAGE).max(1);
        let page = page.min(pages - 1);
        let groups = self.copies.iter().skip(page * PAGE).take(PAGE).map(|group| {
            let rows = group.iter().take(100).map(|&id| self.row(id)).collect::<Res<Vec<_>>>()?;
            Ok(json!({ "count": group.len(), "rows": rows }))
        }).collect::<Res<Vec<_>>>()?;
        let bytes: u64 = self.copies.iter().map(|g| self.nodes[g[0]].bytes * (g.len() as u64 - 1)).sum();
        Ok(json!({ "page": page, "pages": pages, "count": self.copies.len(), "bytes": bytes, "groups": groups }))
    }

    /// Fails unless another file with the same content still exists.
    pub fn verify_copy(&self, id: usize, path: &str) -> Res<()> {
        let group = self.copies.iter().find(|g| g.contains(&id)).ok_or("Повторите поиск дубликатов.")?;
        let idle = Progress::default();
        let key = |id: usize, path: &str| hash(open(&self.checked_path(id, path)?).map_err(|e| e.to_string())?, &idle);
        let own = key(id, path)?;
        for &other in group.iter().filter(|&&other| other != id) {
            if self.full_path(other).and_then(|path| key(other, &path)) == Ok(own) {
                return Ok(());
            }
        }
        Err("Другой доступной копии больше нет. Файл сохранён.".into())
    }

    /// One command of the page.
    pub fn call(&mut self, m: &Value, report: &mut dyn FnMut(&Value) -> bool) -> Res<Value> {
        let text = |name: &str| m[name].as_str().ok_or("Неизвестная команда.");
        let page = m["page"].as_i64().unwrap_or(0).max(0) as usize;
        let id = || self.node(m["id"].as_i64().unwrap_or(-1));
        Ok(match text("op")? {
            "info" => self.info(),
            "query" => self.query(id()?, text("mode")?, text("text")?, m["extension"].as_str(), text("sort")?, page)?,
            "path" => self.full_path(id()?)?.into(),
            "check" => self.checked_path(id()?, text("path")?)?.into(),
            "verifyCopy" => self.verify_copy(id()?, text("path")?)?.into(),
            "copies" => self.copies(page)?,
            "rename" => { let id = id()?; self.rename(id, text("path")?, text("name")?)?.into() }
            "remove" => { let id = id()?; self.remove(id)?.into() }
            "findCopies" => self.find_copies(m["minimum"].as_u64().unwrap_or(0), report)?.into(),
            _ => return Err("Неизвестная команда.".into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Temp {
            let path = std::env::temp_dir().join(format!("PulseDiskTest-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Temp(path)
        }
        /// Verbatim, so that names Windows would tidy up stay as they are.
        fn put(&self, path: &str, text: &str) {
            let path = PathBuf::from(long_path(&format!(r"{}\{path}", self.0.display())));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn scan(&self) -> DiskIndex {
            DiskIndex::scan(self.0.to_str().unwrap(), &mut |_| true).unwrap()
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(long_path(self.0.to_str().unwrap()));
        }
    }

    fn id(index: &DiskIndex, end: &str) -> usize {
        (1..index.nodes.len()).find(|&id| index.full_path(id).is_ok_and(|path| path.ends_with(end))).unwrap()
    }

    fn names(index: &DiskIndex, mode: &str, text: &str, sort: &str) -> Vec<String> {
        let result = index.query(0, mode, text, None, sort, 0).unwrap();
        result["rows"].as_array().unwrap().iter().map(|row| row["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn answers_queries_after_edits() {
        let temp = Temp::new("query");
        for (path, text) in [(r"a\b\Deep.TXT", "12345"), (r"a\b\other", "1"), (r"a\c.txt", "123"), ("Ёлка.txt", "12"), ("z.İ", "1234")] {
            temp.put(path, text);
        }
        let mut index = temp.scan();
        assert_eq!(names(&index, "files", "", "size"), ["Deep.TXT", "z.İ", "c.txt", "Ёлка.txt", "other"]);
        assert_eq!(names(&index, "files", "txt", "name"), ["c.txt", "Deep.TXT", "Ёлка.txt"]);
        assert_eq!(names(&index, "files", "ёл", "small"), ["Ёлка.txt"]);
        assert_eq!(names(&index, "types", "", "name"), [".i\u{307}", ".txt", "Без расширения"]);
        let deep = id(&index, "Deep.TXT");
        let map = |index: &DiskIndex| index.query(0, "tree", "", None, "size", 0).unwrap();
        assert_eq!(map(&index)["tiles"][0]["inside"][0]["inside"][0]["name"], "Deep.TXT", "the map shows what lies inside the folders");
        assert_eq!((map(&index)["types"][0]["name"].clone(), map(&index)["types"][0]["bytes"].clone()), (json!(".txt"), json!(10)));
        assert!(map(&index)["rows"][0]["changed"].as_u64().unwrap() > 1_700_000_000);
        index.remove(deep).unwrap();
        assert_eq!(map(&index)["tiles"][1]["inside"][1]["inside"][0]["name"], "other", "without what was removed");
        assert_eq!(names(&index, "tree", "", "size"), ["z.İ", "a", "Ёлка.txt"], "a file deeper down is gone, the folders stay whole");
        let (a, c) = (id(&index, r"\a"), id(&index, "c.txt"));
        index.rename(c, &index.full_path(c).unwrap(), "новое имя.txt").unwrap();
        assert_eq!(names(&index, "files", "НОВОЕ", "size"), ["новое имя.txt"]);
        index.remove(a).unwrap();
        assert!(index.remove(c).is_err(), "it went with its folder and must not be counted twice");
        assert_eq!(index.info(), json!({ "files": 2, "folders": 1, "bytes": 6, "skipped": 0 }));
    }

    #[test]
    fn keeps_names_with_a_dot_at_the_end_apart() {
        let temp = Temp::new("dot");
        temp.put(r"dir\one", "1");
        temp.put(r"dir.\two", "22");
        let index = temp.scan();
        let mut paths: Vec<_> = (0..index.nodes.len()).map(|id| index.full_path(id).unwrap()[temp.0.as_os_str().len()..].to_string()).collect();
        paths.sort();
        assert_eq!(paths, ["", r"\dir", r"\dir.", r"\dir.\two", r"\dir\one"]);
        let two = id(&index, "two");
        assert!(index.checked_path(two, &index.full_path(two).unwrap()).is_err(), "other programs would change the wrong folder");
    }

    #[test]
    fn finds_copies_and_forgets_removed_ones() {
        let temp = Temp::new("copies");
        let long = "x".repeat(300_000);
        let mut other = long.clone();
        other.replace_range(200_000..200_001, "y"); // between the samples
        for (path, text) in [(r"a\1", &long), (r"b\1", &long), ("c", &other), (r"a\2", &"short".into()), (r"b\2", &"short".into()), ("d", &"SHORT".into())] {
            temp.put(path, text);
        }
        let mut index = temp.scan();
        assert_eq!(index.find_copies(0, &mut |_| true), Ok(0));
        let counts = |index: &DiskIndex| index.copies(0).unwrap()["groups"].as_array().unwrap().iter().map(|g| g["count"].clone()).collect::<Vec<_>>();
        assert_eq!(counts(&index), [2, 2]);
        let one = id(&index, r"a\1");
        let path = index.full_path(one).unwrap();
        index.verify_copy(one, &path).unwrap();
        temp.put(r"b\1", "changed");
        assert!(index.verify_copy(one, &path).is_err(), "the last copy stays");
        index.remove(id(&index, r"\a")).unwrap();
        assert!(counts(&index).is_empty(), "the copies in a removed folder went with it");
    }

    #[test]
    fn stops_when_told() {
        assert_eq!(DiskIndex::scan(r"C:\Windows", &mut |_| false).err().unwrap(), CANCELLED);
    }
}
