//! The logical processors of the PC: which core each belongs to.
use crate::disk::Res;
use windows::Win32::System::SystemInformation::{GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cpu {
    pub id: u32,
    pub core: u8,
    pub efficiency: u8,
}

/// Empty with several processor groups: they cannot share one mask.
pub(crate) fn topology() -> Res<Vec<Cpu>> {
    let mut size = 0;
    let _ = unsafe { GetSystemCpuSetInformation(None, 0, &mut size, None, 0) };
    // u64: the entries need its alignment.
    let mut data = vec![0u64; (size as usize).div_ceil(8)];
    let bytes = data.as_mut_ptr() as *mut u8;
    if !unsafe { GetSystemCpuSetInformation(Some(bytes as *mut SYSTEM_CPU_SET_INFORMATION), size, &mut size, None, 0) }.as_bool() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let data = unsafe { std::slice::from_raw_parts(bytes, (size as usize).min(data.len() * 8)) };
    let int = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    let (mut cpus, mut pos) = (vec![], 0);
    while pos + 20 <= data.len() {
        let length = int(pos) as usize;
        if length < 20 || length > data.len() - pos {
            return Err("Windows вернула неверное описание процессора.".into());
        }
        if int(pos + 4) == 0 {
            // SYSTEM_CPU_SET_INFORMATION: group, logical index, core index, efficiency class.
            if data[pos + 12] != 0 || data[pos + 13] != 0 {
                return Ok(vec![]);
            }
            cpus.push(Cpu { id: data[pos + 14] as u32, core: data[pos + 15], efficiency: data[pos + 18] });
        }
        pos += length;
    }
    cpus.sort_by_key(|c| c.id);
    Ok(cpus)
}

/// Efficiency classes on Ryzen do not designate Intel P/E cores.
pub(crate) fn hybrid(cpus: &[Cpu]) -> bool {
    cpus.iter().any(|c| c.efficiency != cpus[0].efficiency)
        && RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0")
            .and_then(|key| key.get_value::<String, _>("VendorIdentifier")).is_ok_and(|vendor| vendor == "GenuineIntel")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_has_processors() {
        let cpus = topology().unwrap();
        assert_eq!(cpus.len(), std::thread::available_parallelism().unwrap().get());
    }
}
