//! cargo run --release --example resources -- Pulse.exe app.ico app.manifest 2.0.0
//! Puts the icon, the manifest and the version into the exe: there is no resource compiler in this toolchain.
use windows::Win32::System::LibraryLoader::{BeginUpdateResourceW, EndUpdateResourceW, UpdateResourceW};
use windows::core::{HSTRING, PCWSTR};

const ICON: u16 = 3;
const GROUP_ICON: u16 = 14;
const VERSION: u16 = 16;
const MANIFEST: u16 = 24;

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// A block of VS_VERSIONINFO: length, length of the value, 1 for text, the key, the value, the blocks inside; each part starts at a multiple of 4.
fn block(key: &str, text: bool, value: &[u8], inside: &[Vec<u8>]) -> Vec<u8> {
    let pad = |data: &mut Vec<u8>| data.resize(data.len().next_multiple_of(4), 0);
    let length = if text { value.len() / 2 } else { value.len() } as u16;
    let mut data = [[0, 0], length.to_le_bytes(), [text as u8, 0]].concat();
    data.extend(wide(key));
    pad(&mut data);
    data.extend(value);
    for block in inside {
        pad(&mut data);
        data.extend(block);
    }
    let length = data.len() as u16;
    data[..2].copy_from_slice(&length.to_le_bytes());
    data
}

fn version(text: &str) -> Vec<u8> {
    let mut parts = text.split('.').map(|part| part.parse::<u32>().unwrap()).chain([0; 4]);
    let mut pair = || parts.next().unwrap() << 16 | parts.next().unwrap();
    let (high, low) = (pair(), pair());
    // VS_FIXEDFILEINFO: signature, structure 1.0, file and product version, flags, Windows NT, application.
    let fixed: Vec<u8> = [0xFEEF_04BD, 0x1_0000, high, low, high, low, 0x3F, 0, 0x4_0004, 1, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    let strings = [("CompanyName", "Pulse"), ("FileDescription", "Pulse"), ("FileVersion", text), ("InternalName", "Pulse"), ("OriginalFilename", "Pulse.exe"),
        ("ProductName", "Pulse"), ("ProductVersion", text)].map(|(key, value)| block(key, true, &wide(value), &[]));
    let table = block("040904B0", true, &[], &strings); // English, Unicode
    let translation = block("Translation", false, &[9, 4, 0xB0, 4], &[]);
    block("VS_VERSION_INFO", false, &fixed, &[block("StringFileInfo", true, &[], &[table]), block("VarFileInfo", true, &[], &[translation])])
}

fn main() -> windows::core::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, exe, icon, manifest, number] = &args[..] else { panic!("Pulse.exe app.ico app.manifest 2.0.0") };
    let (icon, manifest) = (std::fs::read(icon).unwrap(), std::fs::read(manifest).unwrap());
    unsafe {
        let update = BeginUpdateResourceW(&HSTRING::from(exe), false)?;
        let put = |kind: u16, id: u16, data: &[u8]| UpdateResourceW(update, PCWSTR(kind as _), PCWSTR(id as _), 0, Some(data.as_ptr().cast()), data.len() as u32);
        // An .ico file is a list of pictures: 16 bytes for each, the last 8 are its size and place. In an exe the number of the picture stands instead of the place.
        let count = u16::from_le_bytes([icon[4], icon[5]]);
        let mut group = icon[..6].to_vec();
        for id in 1..=count {
            let entry = &icon[id as usize * 16 - 10..][..16];
            let int = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
            put(ICON, id, &icon[int(12)..][..int(8)])?;
            group.extend(&entry[..12]);
            group.extend(id.to_le_bytes());
        }
        put(GROUP_ICON, 1, &group)?;
        put(MANIFEST, 1, &manifest)?;
        put(VERSION, 1, &version(number))?;
        EndUpdateResourceW(update, false)
    }
}
