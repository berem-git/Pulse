//! What a drive tells about itself. Read-only, works without administrator rights.
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::HSTRING;

struct Disk(HANDLE);
impl Drop for Disk {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open(number: u32) -> Option<Disk> {
    let path = HSTRING::from(format!(r"\\.\PhysicalDrive{number}"));
    unsafe { CreateFileW(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok().map(Disk)
}

/// The number of bytes the drive answered.
fn control(disk: &Disk, code: u32, input: &[u8], output: &mut [u8]) -> Option<usize> {
    let mut length = 0;
    let input = (!input.is_empty()).then_some((input.as_ptr().cast(), input.len() as u32));
    unsafe { DeviceIoControl(disk.0, code, input.map(|i| i.0), input.map_or(0, |i| i.1), Some(output.as_mut_ptr().cast()), output.len() as u32, Some(&mut length), None) }.ok()?;
    Some(length as usize)
}

/// IOCTL_DISK_PERFORMANCE: bytes read, bytes written, idle time and the time of the sample (both in 100 ns).
pub(crate) fn counters(number: u32) -> Option<[i64; 4]> {
    let mut data = [0u8; 88];
    let length = control(&open(number)?, 0x70020, &[], &mut data)?;
    (length >= 64).then(|| [0, 8, 32, 56].map(|at| i64::from_le_bytes(data[at..at + 8].try_into().unwrap())))
}

/// STORAGE_PROPERTY_QUERY + STORAGE_PROTOCOL_SPECIFIC_DATA: the 512 bytes of the SMART log page 02 of an NVMe drive.
pub(crate) fn smart(number: u32) -> Option<[u8; 512]> {
    let disk = open(number)?;
    [50u32, 49].into_iter().find_map(|property| {
        let (mut query, mut response) = ([0u8; 560], [0u8; 560]);
        for (at, value) in [property, 0, 3, 2, 2, 0, 40, 512].into_iter().enumerate() {
            query[at * 4..at * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        let length = control(&disk, 0x2d1400, &query, &mut response)?;
        let int = |at: usize| u32::from_le_bytes(response[at..at + 4].try_into().unwrap()) as usize;
        let offset = int(24).checked_add(8)?;
        if offset < 48 || offset + 512 > length.min(response.len()) || int(28) < 512 {
            return None;
        }
        let log: [u8; 512] = response[offset..offset + 512].try_into().ok()?;
        log.iter().any(|&b| b != 0).then_some(log)
    })
}
