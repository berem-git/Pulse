//! The files of a whole NTFS drive straight from its Master File Table: one table read in large blocks and parsed on all
//! threads instead of a listing of every folder. Needs administrator rights; only ever reads.
use crate::disk::{MAX_DEPTH, Node, POOL, Progress, Res, unix};
use rayon::prelude::*;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::IO::DeviceIoControl;

const ROOT: u32 = 5;
const FIRST_FILE: u32 = 12; // before it are the root and the tables of the file system itself
const BLOCK: u64 = 2 << 20;
const PIECE: usize = 512; // records
const READERS: usize = 8; // more only wait for each other

/// Reads past the cache have to start and end at a sector, in memory too.
#[repr(C, align(4096))]
#[derive(Clone)]
struct Sector([u8; 4096]);

fn bytes(buffer: &mut [Sector]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast(), size_of_val(buffer)) }
}

fn number<const N: usize>(data: &[u8], at: usize) -> Option<u64> {
    let mut value = [0; 8];
    value[..N].copy_from_slice(data.get(at..at.checked_add(N)?)?);
    Some(u64::from_le_bytes(value))
}

/// One name of a file: a file with hard links has several.
struct Link {
    parent: u32,
    record: u32,
    name: u32, // where it starts in the names of its part
    length: u32,
}

const FILE: u8 = 1;
const FOLDER: u8 = 2;
const POINTER: u8 = 4; // a junction or a symbolic link: leads to what is counted elsewhere

/// What one block of the table tells. The facts about a file may be spread over several records.
#[derive(Default)]
struct Part {
    names: String,
    links: Vec<Link>,
    sizes: Vec<(u32, u64)>,
    kinds: Vec<(u32, u8)>,
    changed: Vec<(u32, u32)>,
    broken: u64,
}

/// Puts back the last two bytes of every sector: NTFS keeps a counter there to notice a record written by half.
fn repair(record: &mut [u8]) -> Option<()> {
    let (at, count) = (number::<2>(record, 4)? as usize, number::<2>(record, 6)? as usize);
    if count != record.len() / 512 + 1 {
        return None;
    }
    let counter = number::<2>(record, at)?;
    for i in 1..count {
        let end = i * 512 - 2;
        if number::<2>(record, end)? != counter {
            return None;
        }
        let saved = [*record.get(at + i * 2)?, *record.get(at + i * 2 + 1)?];
        record[end..end + 2].copy_from_slice(&saved);
    }
    Some(())
}

/// Calls `found` with the type and the bytes of every attribute.
fn attributes(record: &[u8], mut found: impl FnMut(u32, &[u8]) -> Option<()>) -> Option<()> {
    let mut at = number::<2>(record, 0x14)? as usize;
    loop {
        let kind = number::<4>(record, at)? as u32;
        if kind == u32::MAX {
            return Some(());
        }
        let length = number::<4>(record, at + 4)? as usize;
        if length < 16 {
            return None;
        }
        found(kind, record.get(at..at.checked_add(length)?)?)?;
        at += length;
    }
}

/// The value of an attribute that lies in the record itself.
fn resident(attribute: &[u8]) -> Option<&[u8]> {
    attribute.get(number::<2>(attribute, 0x14)? as usize..)
}

impl Part {
    /// None: the record makes no sense.
    fn read(&mut self, index: u32, record: &mut [u8]) -> Option<()> {
        if !record.starts_with(b"FILE") || number::<2>(record, 0x16)? & 1 == 0 {
            return Some(()); // free
        }
        repair(record)?;
        let base = number::<6>(record, 0x20)?;
        let owner = if base == 0 { index } else { u32::try_from(base).ok()? };
        if base == 0 {
            self.kinds.push((owner, if number::<2>(record, 0x16)? & 2 != 0 { FOLDER } else { FILE }));
        }
        attributes(record, |kind, attribute| {
            let outside = *attribute.get(8)? != 0;
            match kind {
                // $STANDARD_INFORMATION
                0x10 => self.changed.push((owner, unix(number::<8>(resident(attribute)?, 8)?))),
                // $FILE_NAME, without the short DOS names.
                0x30 => {
                    let value = resident(attribute)?;
                    if *value.get(0x41)? != 2 {
                        let units = value.get(0x42..0x42 + *value.get(0x40)? as usize * 2)?;
                        let start = self.names.len();
                        let units = units.chunks_exact(2).map(|unit| u16::from_le_bytes([unit[0], unit[1]]));
                        self.names.extend(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
                        let parent = u32::try_from(number::<6>(value, 0)?).ok()?;
                        self.links.push(Link { parent, record: owner, name: start as u32, length: (self.names.len() - start) as u32 });
                    }
                }
                // $DATA without a name, that is the content; a long one is described in several pieces, the first knows the size.
                0x80 if attribute[9] == 0 => {
                    if !outside {
                        self.sizes.push((owner, number::<4>(attribute, 0x10)?));
                    } else if number::<8>(attribute, 0x10)? == 0 {
                        self.sizes.push((owner, number::<8>(attribute, 0x30)?));
                    }
                }
                // $REPARSE_POINT: also marks files Windows has compressed and files of a cloud, which are ordinary ones here.
                0xC0 if !outside && number::<4>(resident(attribute)?, 0)? & 0x2000_0000 != 0 => self.kinds.push((owner, POINTER)),
                _ => {}
            }
            Some(())
        })
    }
}

/// Where the table lies: start and length in clusters.
fn runs(record: &[u8]) -> Option<Vec<(u64, u64)>> {
    let mut runs = vec![];
    attributes(record, |kind, attribute| {
        if kind != 0x80 || attribute[9] != 0 || attribute[8] == 0 {
            return Some(());
        }
        let (mut at, mut start) = (number::<2>(attribute, 0x20)? as usize, 0i64);
        loop {
            let head = *attribute.get(at)? as usize;
            if head == 0 {
                return Some(());
            }
            let (length, offset) = (head & 15, head >> 4);
            if !(1..=8).contains(&length) || !(1..=8).contains(&offset) {
                return None; // a hole: not in this table
            }
            let value = |at: usize, size: usize, signed: bool| {
                let data = attribute.get(at..at + size)?;
                let fill = if signed && data[size - 1] & 0x80 != 0 { 0xFF } else { 0 };
                let mut value = [fill; 8];
                value[..size].copy_from_slice(data);
                Some(i64::from_le_bytes(value))
            };
            let clusters = value(at + 1, length, false)?;
            start = start.checked_add(value(at + 1 + length, offset, true)?)?;
            runs.push((u64::try_from(start).ok()?, u64::try_from(clusters).ok()?));
            at += 1 + length + offset;
        }
    })?;
    Some(runs)
}

fn open(drive: char) -> std::io::Result<File> {
    const NO_BUFFERING: u32 = 0x2000_0000;
    OpenOptions::new().read(true).custom_flags(NO_BUFFERING).open(format!(r"\\.\{drive}:"))
}

pub struct Tree {
    pub nodes: Vec<Node>,
    pub names: String,
    pub folders: u64,
    pub skipped: u64,
}

/// An error means: walk the folders instead.
pub fn read(drive: char, root: &str, progress: &Progress) -> Res<Tree> {
    let text = |e: std::io::Error| e.to_string();
    let volume = open(drive).map_err(text)?;
    const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
    let (mut data, mut length) = ([0u8; 128], 0);
    unsafe {
        DeviceIoControl(HANDLE(volume.as_raw_handle()), FSCTL_GET_NTFS_VOLUME_DATA, None, 0, Some(data.as_mut_ptr().cast()), data.len() as u32, Some(&mut length), None)
    }.map_err(|e| e.message())?;
    let field = |at: usize| number::<4>(&data, at).unwrap_or(0);
    let (cluster, record) = (field(44), field(48));
    let (valid, start) = (number::<8>(&data, 56).unwrap_or(0), number::<8>(&data, 64).unwrap_or(0));
    if length < 72 || ![1024, 4096].contains(&record) || cluster < 4096 || cluster % record != 0 {
        return Err("Таблица файлов устроена необычно.".into());
    }

    let mut first = vec![Sector([0; 4096])];
    volume.seek_read(bytes(&mut first), start * cluster).map_err(text)?;
    let first = &mut bytes(&mut first)[..record as usize];
    // shortcut: a table in so many pieces that its own record cannot list them all is not followed further, the folders are walked then.
    let runs = repair(first).and_then(|_| runs(first)).filter(|runs| runs.iter().map(|run| run.1 * cluster).sum::<u64>() >= valid)
        .ok_or("Таблица файлов слишком раздроблена.")?;

    // Offset on the drive, number of the first record, length.
    let mut blocks = vec![];
    let mut done = 0;
    for (start, clusters) in runs {
        let end = (clusters * cluster).min(valid - done);
        blocks.extend((0..end).step_by(BLOCK as usize).map(|at| (start * cluster + at, ((done + at) / record) as u32, (end - at).min(BLOCK))));
        done += end;
    }
    if valid / record > u32::MAX as u64 {
        return Err("Слишком много файлов.".into());
    }
    // Every reader keeps its own handle: Windows flushes the drive at the first read of each new one, so a handle for every block took 50 s.
    let next = AtomicUsize::new(0);
    let reader = |_| -> Res<Vec<Part>> {
        let (volume, mut buffer, mut parts) = (open(drive).map_err(text)?, vec![Sector([0; 4096]); BLOCK as usize / 4096], vec![]);
        while let Some(&(offset, first, length)) = blocks.get(next.fetch_add(1, Relaxed)) {
            progress.check()?;
            let data = &mut bytes(&mut buffer)[..length.next_multiple_of(4096) as usize];
            if volume.seek_read(data, offset).map_err(text)? != data.len() {
                return Err("Таблица файлов прочитана не полностью.".into());
            }
            // The threads that do not read help with this.
            parts.par_extend(data[..length as usize].par_chunks_mut(PIECE * record as usize).enumerate().map(|(piece, data)| {
                let mut part = Part::default();
                for (i, record) in data.chunks_exact_mut(record as usize).enumerate() {
                    if part.read(first + (piece * PIECE + i) as u32, record).is_none() {
                        part.broken += 1;
                    }
                }
                progress.files.fetch_add(part.links.len() as u64, Relaxed);
                progress.bytes.fetch_add(part.sizes.iter().filter(|size| size.0 >= FIRST_FILE).map(|size| size.1).sum(), Relaxed);
                part
            }));
        }
        Ok(parts)
    };
    let parts = POOL.install(|| (0..READERS).into_par_iter().with_max_len(1).map(reader).collect::<Res<Vec<_>>>())?.into_iter().flatten().collect();
    progress.check()?;
    build(parts, (valid / record) as usize, root)
}

struct Builder {
    kinds: Vec<u8>,
    sizes: Vec<u64>,
    changed: Vec<u32>,
    links: Vec<Link>,
    first: Vec<u32>, // of the links of every folder
    tree: Tree,
}

fn build(parts: Vec<Part>, records: usize, root: &str) -> Res<Tree> {
    let count: usize = parts.iter().map(|part| part.links.len()).sum();
    let mut names = String::with_capacity(parts.iter().map(|part| part.names.len()).sum::<usize>() + root.len());
    if names.capacity() > u32::MAX as usize || count >= i32::MAX as usize {
        return Err("Слишком много файлов.".into());
    }
    let (mut kinds, mut sizes, mut changed, mut skipped) = (vec![0u8; records], vec![0u64; records], vec![0u32; records], 0);
    // Counting sort of the links by folder.
    let mut first = vec![0u32; records + 1];
    for part in &parts {
        skipped += part.broken;
        for &(record, kind) in &part.kinds {
            if let Some(slot) = kinds.get_mut(record as usize) { *slot |= kind }
        }
        for &(record, size) in &part.sizes {
            if let Some(slot) = sizes.get_mut(record as usize) { *slot = size }
        }
        for &(record, time) in &part.changed {
            if let Some(slot) = changed.get_mut(record as usize) { *slot = time }
        }
        for link in &part.links {
            if let Some(slot) = first.get_mut(link.parent as usize + 1) { *slot += 1 }
        }
    }
    for i in 1..first.len() {
        first[i] += first[i - 1];
    }
    let mut next = first.clone();
    let mut links: Vec<Link> = (0..first[records]).map(|_| Link { parent: 0, record: 0, name: 0, length: 0 }).collect();
    for part in parts {
        let base = names.len() as u32;
        names.push_str(&part.names);
        for link in part.links {
            if (link.parent as usize) < records {
                let at = &mut next[link.parent as usize];
                links[*at as usize] = Link { name: base + link.name, ..link };
                *at += 1;
            }
        }
    }
    let name = names.len() as u32;
    names.push_str(root);
    let tree = Tree { nodes: Vec::with_capacity(count + 1), names, folders: 0, skipped };
    let mut builder = Builder { kinds, sizes, changed, links, first, tree };
    if builder.kinds.get(ROOT as usize).is_none_or(|kind| kind & FOLDER == 0) {
        return Err("В таблице файлов нет корневой папки.".into());
    }
    builder.folder(ROOT, name, root.len() as u32, -1, 0);
    Ok(builder.tree)
}

impl Builder {
    /// The same order as after a walk: the files of a folder, then its subfolders one after another.
    fn folder(&mut self, record: u32, name: u32, length: u32, parent: i32, depth: usize) {
        self.kinds[record as usize] = 0; // a damaged table must not lead here twice
        self.tree.folders += 1;
        let id = self.tree.nodes.len();
        self.tree.nodes.push(Node { bytes: 0, name, length, parent, files: 0, end: 0, changed: 0 });
        let links = self.first[record as usize] as usize..self.first[record as usize + 1] as usize;
        let (mut bytes, mut files, mut changed, mut folders) = (0, 0, 0, vec![]);
        for at in links {
            let Link { record, name, length, .. } = self.links[at];
            match self.kinds.get(record as usize) {
                Some(_) if record < FIRST_FILE => {}
                Some(&FILE) => {
                    let (size, end) = (self.sizes[record as usize], self.tree.nodes.len() as u32 + 1);
                    self.tree.nodes.push(Node { bytes: size, name, length, parent: id as i32, files: -1, end, changed: self.changed[record as usize] });
                    (bytes, files, changed) = (bytes + size, files + 1, changed.max(self.changed[record as usize]));
                }
                Some(&FOLDER) if depth < MAX_DEPTH => folders.push(at),
                Some(0) | None => {}
                _ => self.tree.skipped += 1,
            }
        }
        for at in folders {
            let Link { record, name, length, .. } = self.links[at];
            if self.kinds[record as usize] != FOLDER {
                continue;
            }
            let child = self.tree.nodes.len();
            self.folder(record, name, length, id as i32, depth + 1);
            bytes += self.tree.nodes[child].bytes;
            files += self.tree.nodes[child].files;
            changed = changed.max(self.tree.nodes[child].changed);
        }
        let end = self.tree.nodes.len() as u32;
        let node = &mut self.tree.nodes[id];
        (node.bytes, node.files, node.end, node.changed) = (bytes, files, end, changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attribute(kind: u32, value: &[u8]) -> Vec<u8> {
        let mut data = vec![0; 0x18];
        data[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
        data[0x14] = 0x18;
        data.extend(value);
        data.resize(data.len().next_multiple_of(8), 0);
        let length = data.len() as u32;
        data[..4].copy_from_slice(&kind.to_le_bytes());
        data[4..8].copy_from_slice(&length.to_le_bytes());
        data
    }

    fn name(parent: u64, space: u8, name: &str) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let mut value = vec![0; 0x42];
        value[..8].copy_from_slice(&(parent | 7 << 48).to_le_bytes()); // the upper two bytes count how often the record was reused
        (value[0x40], value[0x41]) = (units.len() as u8, space);
        value.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
        attribute(0x30, &value)
    }

    fn large(size: u64, first: u64) -> Vec<u8> {
        let mut data = attribute(0x80, &[0; 0x30]);
        data[8] = 1;
        data[0x10..0x18].copy_from_slice(&first.to_le_bytes());
        data[0x30..0x38].copy_from_slice(&size.to_le_bytes());
        data
    }

    /// As it lies on the drive, with the counter at the end of its sectors.
    fn record(flags: u16, base: u64, attributes: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0; 1024];
        data[..4].copy_from_slice(b"FILE");
        (data[4], data[6], data[0x14]) = (0x30, 3, 0x38);
        data[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
        data[0x20..0x28].copy_from_slice(&base.to_le_bytes());
        let mut at = 0x38;
        for attribute in attributes {
            data[at..at + attribute.len()].copy_from_slice(attribute);
            at += attribute.len();
        }
        data[at..at + 4].fill(0xFF);
        data[0x30..0x32].copy_from_slice(&[0xAB, 0xCD]);
        for (i, end) in [510, 1022].into_iter().enumerate() {
            let saved = [data[end], data[end + 1]];
            data[0x32 + i * 2..0x34 + i * 2].copy_from_slice(&saved);
            data[end..end + 2].copy_from_slice(&[0xAB, 0xCD]);
        }
        data
    }

    #[test]
    fn a_table_becomes_a_tree() {
        let link = |tag: u32| attribute(0xC0, &tag.to_le_bytes());
        let long = "д".repeat(200); // reaches over the end of a sector
        let mut torn = record(1, 0, &[name(5, 1, "torn")]);
        torn[1022] = 0;
        let table = [
            (5, record(3, 0, &[name(5, 3, ".")])),
            (11, record(3, 0, &[name(5, 3, "$Extend")])),
            (24, record(1, 0, &[name(11, 3, "$ObjId"), large(1000, 0)])),
            (30, record(3, 0, &[name(5, 1, "Folder one"), name(5, 2, "FOLDER~1")])),
            (31, record(1, 0, &[attribute(0x10, &[[0; 8], 133_485_408_000_000_000u64.to_le_bytes()].concat()), name(30, 1, &long), attribute(0x80, b"12345")])),
            (32, record(1, 0, &[name(5, 3, "big"), name(30, 1, "a hard link")])),
            (33, record(1, 32, &[large(5_000_000_000, 0), large(0, 99)])), // continues 32
            (34, record(3, 0, &[name(5, 3, "junction"), link(0xA000_0003)])),
            (35, record(1, 0, &[name(5, 3, "compressed"), link(0x8000_0017), large(70, 0)])),
            (36, record(0, 0, &[name(5, 3, "deleted")])),
            (37, torn),
        ];
        // Order must not matter: the records are read in parallel.
        for turn in [false, true] {
            let mut table = table.clone();
            if turn { table.reverse() }
            let parts = table.chunks_mut(2).map(|chunk| {
                let mut part = Part::default();
                for (index, record) in chunk {
                    part.broken += part.read(*index, record).is_none() as u64;
                }
                part
            }).collect();
            let tree = build(parts, 40, r"X:\").unwrap();
            let mut rows: Vec<_> = tree.nodes.iter().map(|n| (&tree.names[n.name as usize..][..n.length as usize], n.bytes, n.files, n.end as usize)).collect();
            assert_eq!(rows[0], (r"X:\", 10_000_000_075, 4, 6));
            assert_eq!((rows[3].0, rows[3].1, rows[3].2), ("Folder one", 5_000_000_005, 2));
            assert_eq!([0, 3, 1].map(|i| tree.nodes[i].changed), [1_704_067_200, 1_704_067_200, 0], "a folder is as new as its newest file");
            rows.sort();
            assert_eq!(rows.iter().map(|r| (r.0, r.1)).collect::<Vec<_>>(), [("Folder one", 5_000_000_005), (r"X:\", 10_000_000_075), ("a hard link", 5_000_000_000),
                ("big", 5_000_000_000), ("compressed", 70), (&long, 5)]);
            assert_eq!((tree.folders, tree.skipped), (2, 2), "the junction and the torn record");
        }
    }

    #[test]
    fn the_pieces_of_the_table_are_found() {
        let mut data = attribute(0x80, &[0; 0x40]);
        (data[8], data[0x20]) = (1, 0x40);
        data[0x40..0x4A].copy_from_slice(&[0x21, 0x10, 0x00, 0x01, 0x11, 0x05, 0xF0, 0x11, 0x01, 0x02]); // 256, 16 back, 2 on
        let mut table = record(1, 0, &[data]);
        repair(&mut table).unwrap();
        assert_eq!(runs(&table), Some(vec![(256, 16), (240, 5), (242, 1)]));
    }

    #[test]
    fn garbage_is_refused() {
        for seed in 0..2000u32 {
            let mut noise = record(1, 0, &[name(5, 1, "x"), large(1, 0)]);
            let mut state = seed.wrapping_mul(2_654_435_761) | 1;
            for _ in 0..8 {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                noise[(state >> 8) as usize % 0xC0 + 4] = (state >> 20) as u8;
            }
            runs(&noise);
            Part::default().read(30, &mut noise);
        }
    }
}
