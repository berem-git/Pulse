//! The logical processors of the PC: which core each belongs to and which of them were chosen.
use crate::disk::Res;
use serde::{Deserialize, Serialize};
use windows::Win32::System::SystemInformation::{GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")] // as programs.json stores them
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

/// 0 when every thread is chosen: the affinity is left untouched then.
pub(crate) fn mask(cpus: &[Cpu], threads: &[u32]) -> Res<usize> {
    let mut mask = 0usize;
    for &id in threads {
        let bit = 1usize.checked_shl(id).ok_or("Проверьте выбор потоков.")?;
        if mask & bit != 0 || !cpus.iter().any(|c| c.id == id) {
            return Err("Проверьте выбор потоков.".into());
        }
        mask |= bit;
    }
    match threads.len() {
        0 => Err("Проверьте выбор потоков.".into()),
        n if n == cpus.len() => Ok(0),
        _ => Ok(mask),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_become_a_mask() {
        let cpus = [(0, 0, 1), (1, 0, 1), (2, 2, 0)].map(|(id, core, efficiency)| Cpu { id, core, efficiency });
        assert_eq!(mask(&cpus, &[0, 1, 2]), Ok(0));
        assert_eq!(mask(&cpus, &[0, 2]), Ok(5));
        for bad in [&[][..], &[0, 0], &[4], &[64]] {
            assert!(mask(&cpus, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn this_computer_has_processors() {
        let cpus = topology().unwrap();
        assert_eq!(cpus.len(), std::thread::available_parallelism().unwrap().get());
    }
}
