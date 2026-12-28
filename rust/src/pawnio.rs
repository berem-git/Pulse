//! Registers of the processor, its memory controller and the graphics card, read through the PawnIO driver. Without the driver or
//! administrator rights there are simply none. Device, control codes and layout are those of LibreHardwareMonitorLib 0.9.6.
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Threading::{CreateMutexExW, MUTEX_MODIFY_STATE, ReleaseMutex, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject};
use windows::core::{PCWSTR, w};

// Signed modules 0.2.12 (LGPL-2.1, github.com/namazso/PawnIO.Modules). The library's own IntelMSR module is older and does not allow
// the ring, limit and mailbox registers.
const MSR: &[u8] = include_bytes!("../../pawnio/IntelMSR.bin");
const BAR: &[u8] = include_bytes!("../../pawnio/IntelMCHBAR.bin");
const NVIDIA: &[u8] = include_bytes!("../../pawnio/Nvidia.bin");
// Family 17h and newer. The same release 0.1.6 as LpcIO, SHA-256 099dc01d6db97ea997fec4a461e191cc64b9d7ce47c9d2153c451c56c2adcf50. It could
// also write three registers: nothing here asks it to.
const RYZEN: &[u8] = include_bytes!("../../pawnio/AMDFamily17.bin");
// LpcIO is the older 0.1.6 the library itself loads: the fans were driven through exactly this one. Taken out of the resources of
// LibreHardwareMonitorLib.dll 0.9.6, the same as in its repository; SHA-256 3dcf8b2bc80ff642d97c4608511a818642b5bf315ff53df3df393d043e71d101.
const LPC: &[u8] = include_bytes!("../../pawnio/LpcIO.bin");
// Release 0.1.6, from the resources of LibreHardwareMonitorLib 0.9.6 (LibreHardwareMonitor.Resources.PawnIo.SmbusI801.bin).
// SHA-256 76b082a144027244fe7bbf3ca0e987e7dfa279aa87e0ccc2a6a918e10e2038e1
const SMBUS: &[u8] = include_bytes!("../../pawnio/SmbusI801.bin");

/// A module loaded into the driver, None when it did not load.
pub(crate) type Module = Option<File>;

fn control(device: &File, code: u32, input: &[u8], output: &mut [u8]) -> bool {
    let (mut length, room) = (0, output.len() as u32);
    let output = (room > 0).then_some(output.as_mut_ptr().cast());
    unsafe { DeviceIoControl(HANDLE(device.as_raw_handle()), code, Some(input.as_ptr().cast()), input.len() as u32, output, room, Some(&mut length), None) }.is_ok()
}

const DEVICE: &str = r"\\?\GLOBALROOT\Device\PawnIO";

/// The driver is not running. Without administrator rights it only refuses to open.
pub(crate) fn missing() -> bool {
    OpenOptions::new().read(true).open(DEVICE).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn load(module: &[u8]) -> Module {
    const LOAD_BINARY: u32 = 0xA1B2_2084;
    const READ_WRITE: u32 = 3; // for the access and for the sharing
    let device = OpenOptions::new().access_mode(READ_WRITE).share_mode(READ_WRITE).open(DEVICE).ok()?;
    control(&device, LOAD_BINARY, module, &mut []).then_some(device)
}

/// The ports of the board's Super I/O chip.
pub(crate) fn load_lpc() -> Module {
    load(LPC)
}

/// The SMBus controller of an Intel chipset. Only cards.rs uses it, through its list of allowed transfers.
pub(crate) fn smbus() -> Module {
    load(SMBUS)
}

pub(crate) trait Driver {
    /// Runs a function of the loaded module.
    fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool;
}

impl Driver for Module {
    fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
        const EXECUTE: u32 = 0xA1B2_2104;
        const NAME: usize = 32;
        let Some(device) = self else { return false };
        let mut command = function.as_bytes().to_vec();
        command.resize(NAME, 0);
        command.extend(input.iter().flat_map(|v| v.to_le_bytes()));
        let mut answer = vec![0; output.len() * 8];
        let done = control(device, EXECUTE, &command, &mut answer);
        for (value, bytes) in output.iter_mut().zip(answer.chunks_exact(8)) {
            *value = i64::from_le_bytes(bytes.try_into().unwrap());
        }
        done
    }
}

/// The GET commands of the overclocking mailbox. From 0x10 on the next number up is always the matching SET, which changes the voltage of the
/// processor: never add one. Those the owner may use are Write::Offset and Write::Current.
#[derive(Clone, Copy)]
pub(crate) enum Get {
    Capabilities = 0x01,
    Topology = 0x04,
    VoltageOffset = 0x10,
    IccMax = 0x16,
}

const MAILBOX: u32 = 0x150;
const LOAD_LINE: u32 = 0x607;
const LOAD_LINE_DATA: u32 = 0x608;
const POWER_INFO: u32 = 0x614; // the power the processor is built for in the bits 14:0
/// Eighths of a watt, 35 W: no power limit has to be lower on a desktop.
const LEAST_POWER: u64 = 35 * 8;

/// Far above what any of these processors reaches: against a slip of the finger.
pub(crate) const HIGHEST_RATIO: u8 = 65;

/// What the owner may change. The register of each.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Limit {
    Power = 0x610,
    Performance = 0x1AD, // ratios of the P-cores, a byte for every number of busy ones
    Efficient = 0x650,
    Ring = 0x620, // the highest ratio in the bits 6:0, the lowest in 14:8
}

impl Limit {
    /// Not so low that the PC stands still, nothing else in the register touched. Above the BIOS is the choice of the owner.
    /// `least_power`: eighths of a watt, see Registers::least_power.
    fn allows(self, value: u64, bios: u64, least_power: u64) -> bool {
        if value == bios {
            return true;
        }
        match self {
            Limit::Power => {
                const WATTS: u64 = 0x7FFF; // in eighths
                const ON: u64 = 1 << 15;
                (value | bios) >> 63 == 0 && (value ^ bios) & !((WATTS | ON) << 32 | WATTS | ON) == 0 && [0, 32].into_iter().all(|at| {
                    let (new, old) = (value >> at & (WATTS | ON), bios >> at & (WATTS | ON));
                    new == old || new & ON != 0 && new & WATTS >= least_power
                })
            }
            Limit::Ring => (value ^ bios) & !0x7F == 0 && ((bios >> 8 & 0x7F).max(16)..=HIGHEST_RATIO as u64).contains(&(value & 0x7F)),
            Limit::Performance | Limit::Efficient => value.to_le_bytes().iter().zip(bios.to_le_bytes()).all(|(&new, old)| new == old || old != 0 && (16..=HIGHEST_RATIO).contains(&new)),
        }
    }
}

/// In 1/1024 V, -500 mV: less than any processor of these generations runs with. Too little voltage only crashes.
pub(crate) const DEEPEST: i32 = -512;
/// +100 mV. More wears these processors out: keep it.
pub(crate) const HIGHEST: i32 = 102;

/// `data` is what the mailbox tells about a domain: the offset of the voltage in the bits 31:21. Only the offset may differ from the BIOS.
/// Cores, ring and the L2 of the E-cores, no other domain is touched.
fn fits_offset(domain: u8, data: u32, bios: u32) -> bool {
    const OVERRIDE: u32 = 1 << 20;
    let fits = data == bios || (DEEPEST..=HIGHEST).contains(&(data as i32 >> 21)) && bios & OVERRIDE == 0;
    [0, 2, 5].contains(&domain) && (data ^ bios) << 11 == 0 && fits
}

/// Quarters of an ampere: with less the PC is hardly usable.
pub(crate) const LEAST_CURRENT: u32 = 100 * 4;
pub(crate) const UNLIMITED: u32 = 1 << 31;

/// `data` is the answer to IccMax: quarters of an ampere in the bits 10:0. Never without a limit.
fn fits_current(data: u32, bios: u32) -> bool {
    data == bios || (data ^ bios) & !(UNLIMITED | 0x7FF) == 0 && data & UNLIMITED == 0 && data & 0x7FF >= LEAST_CURRENT
}

/// Everything that can be written to the processor. The arguments of the questions are bytes, so they cannot reach into the command.
enum Write {
    Limit(Limit, u64),
    Offset(u8, u32),
    Current(u8, u32),
    Ask(Get, u8),
    ClearLoadLineData,
    AskLoadLine(u8),
}

impl Write {
    /// The register and its value.
    fn raw(self) -> (u32, u64) {
        match self {
            Write::Limit(limit, value) => (limit as u32, value),
            Write::Offset(domain, data) => (MAILBOX, (0x8000_0011 | (domain as u64) << 8) << 32 | data as u64),
            Write::Current(regulator, data) => (MAILBOX, (0x8000_0017 | (regulator as u64) << 8) << 32 | data as u64),
            Write::Ask(command, domain) => (MAILBOX, (0x8000_0000 | (domain as u64) << 8 | command as u64) << 32),
            Write::ClearLoadLineData => (LOAD_LINE_DATA, 0),
            // READ_ACDC_LOADLINE_CMD of Intel's Slim Bootloader. 0x80000218 would be the write command.
            Write::AskLoadLine(regulator) => (LOAD_LINE, 0x8000_0118 | (regulator as u64) << 16),
        }
    }
}

pub(crate) struct Registers<D = Module> {
    msr: D,
    bar: D,
    nvidia: D,
}

impl Registers {
    pub const NONE: Registers = Registers { msr: None, bar: None, nvidia: None };

    pub fn load() -> Self {
        Self { bar: load(BAR), nvidia: load(NVIDIA), ..Self::load_msr() }
    }

    pub fn load_msr() -> Self {
        // Each module refuses to load on a processor of the other maker.
        Self { msr: load(MSR).or_else(|| load(RYZEN)), ..Self::NONE }
    }
}

fn read(module: &impl Driver, function: &str, argument: u32) -> Option<u64> {
    let mut output = [0];
    module.execute(function, &[argument as i64], &mut output).then_some(output[0] as u64)
}

impl<D: Driver> Registers<D> {
    pub fn msr(&self, index: u32) -> Option<u64> {
        read(&self.msr, "ioctl_read_msr", index)
    }

    /// Registers of the Ryzen's own controllers. Hold the lock of the PCI bus.
    pub fn smn(&self, address: u32) -> Option<u32> {
        read(&self.msr, "ioctl_read_smn", address).map(|v| v as u32)
    }

    /// The only place that writes to the processor.
    fn write(&self, what: Write) -> bool {
        let (index, value) = what.raw();
        self.msr.execute("ioctl_write_msr", &[index as i64, value as i64], &mut [])
    }

    /// `bios`: what the register held before Pulse. This, `set_offset` and `set_current` are the only ways to change a setting of the processor.
    pub fn set_limit(&self, limit: Limit, value: u64, bios: u64) -> bool {
        limit.allows(value, bios, self.least_power()) && self.write(Write::Limit(limit, value))
    }

    /// Eighths of a watt, the lowest power limit: half of what the processor is built for, and 35 W for those built for 70 W and
    /// more or that do not tell. The owner allowed this on 28.12.2026 for laptops; with less the PC is hardly usable.
    pub fn least_power(&self) -> u64 {
        // Nothing is built for less than 4 W: such a number tells nothing.
        self.msr(POWER_INFO).map(|info| (info & 0x7FFF) / 2).filter(|&half| half >= 2 * 8).map_or(LEAST_POWER, |half| half.min(LEAST_POWER))
    }

    /// Hold MailboxLock. `bios`: what VoltageOffset answered before Pulse. The caller reads it back: a BIOS may refuse without an error.
    pub fn set_offset(&self, domain: u8, data: u32, bios: u32) -> bool {
        fits_offset(domain, data, bios) && self.exchange(Write::Offset(domain, data)).is_some()
    }

    /// Hold MailboxLock. `bios`: what IccMax answered before Pulse. The caller reads it back.
    pub fn set_current(&self, regulator: u8, data: u32, bios: u32) -> bool {
        fits_current(data, bios) && self.exchange(Write::Current(regulator, data)).is_some()
    }

    /// Hold MailboxLock. The voltage regulator that feeds the cores.
    pub fn core_regulator(&self) -> Option<u8> {
        self.oc_mailbox(Get::Topology, 0).map(|topology| (topology >> 8 & 15) as u8)
    }

    pub fn bar(&self, offset: u32) -> Option<u64> {
        read(&self.bar, "ioctl_read_dword", offset)
    }

    pub fn bar_wide(&self, offset: u32) -> Option<u64> {
        read(&self.bar, "ioctl_read_qword", offset)
    }

    /// Temperature channels of the NVIDIA card on this PCI bus.
    pub fn thermal(&self, bus: u8) -> Option<[i64; 6]> {
        let mut raw = [0; 6];
        self.nvidia.execute("ioctl_read_thermal_registers", &[bus as i64, 0, 0], &mut raw).then_some(raw)
    }

    /// Hold MailboxLock.
    pub fn oc_mailbox(&self, command: Get, domain: u8) -> Option<u32> {
        self.exchange(Write::Ask(command, domain))
    }

    fn exchange(&self, command: Write) -> Option<u32> {
        // Someone else's command is still running.
        if self.msr(MAILBOX)? >> 63 != 0 || !self.write(command) {
            return None;
        }
        for _ in 0..50 {
            let answer = self.msr(MAILBOX)?;
            if answer >> 63 == 0 {
                // The low byte of the interface is the error code.
                return (answer >> 32 & 0xFF == 0).then_some(answer as u32);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }

    /// Hold MailboxLock.
    pub fn load_line(&self, regulator: u8) -> Option<u32> {
        const BUSY: u64 = 0x8000_0000;
        if self.msr(LOAD_LINE)? & BUSY != 0 || !self.write(Write::ClearLoadLineData) || !self.write(Write::AskLoadLine(regulator)) {
            return None;
        }
        for _ in 0..50 {
            let state = self.msr(LOAD_LINE)?;
            if state & BUSY == 0 {
                return if state & 0xFF == 0 { self.msr(LOAD_LINE_DATA).map(|data| data as u32) } else { None };
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }
}

/// A mutex by which the tools agree who uses the hardware. Lock and unlock on the same thread.
pub(crate) struct SharedMutex(OwnedHandle);

impl SharedMutex {
    /// `access`: who may use it when it is new, as SDDL. Null: the default of Windows.
    pub fn open(name: PCWSTR, access: PCWSTR) -> Option<Self> {
        const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
        let rights = MAXIMUM_ALLOWED | SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0;
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            if !access.is_null() {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(access, SDDL_REVISION_1, &mut descriptor, None).ok()?;
            }
            let security = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, ..Default::default() };
            let mutex = CreateMutexExW(Some(&security), name, 0, rights);
            let _ = LocalFree(HLOCAL(descriptor.0));
            Some(Self(OwnedHandle::from_raw_handle(mutex.ok()?.0)))
        }
    }

    pub fn lock(&self, timeout: u32) -> bool {
        let owned = unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), timeout) };
        owned == WAIT_OBJECT_0 || owned == WAIT_ABANDONED
    }

    pub fn unlock(&self) {
        let _ = unsafe { ReleaseMutex(HANDLE(self.0.as_raw_handle())) };
    }
}

/// Taken by every tool before it talks to the mailbox, or to the bus of another name.
pub(crate) struct MailboxLock(SharedMutex);

impl MailboxLock {
    pub fn take() -> Option<Self> {
        Self::named(w!(r"Global\Access_Intel_OC_Mailbox"), PCWSTR::null())
    }

    pub fn named(name: PCWSTR, access: PCWSTR) -> Option<Self> {
        let mutex = SharedMutex::open(name, access)?;
        mutex.lock(500).then_some(Self(mutex))
    }
}

impl Drop for MailboxLock {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A processor that answers the mailboxes like the real one and remembers what was written to it.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub written: RefCell<Vec<(u32, u64)>>,
        /// What the registers read as whatever is written.
        pub fixed: Vec<(u32, u64)>,
        /// What the limits hold until they are written.
        pub first: Vec<(u32, u64)>,
        /// Another answer to Get::Capabilities.
        pub capabilities: Option<u64>,
    }

    impl Driver for &Fake {
        fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
            let index = input[0] as u32;
            let mut written = self.written.borrow_mut();
            match function {
                "ioctl_write_msr" => written.push((index, input[1] as u64)),
                "ioctl_read_msr" | "ioctl_read_smn" | "ioctl_read_dword" => {
                    let last = written.iter().rev().find(|w| w.0 == index).map_or(0, |w| w.1);
                    output[0] = self.fixed.iter().find(|f| f.0 == index).map_or_else(|| match (index, last >> 32 & 0xFF) {
                        (0x150, 0x01) => self.capabilities.unwrap_or(0x755),
                        (0x150, 0x04) => 0x300,
                        (0x150, 0x10) => written.iter().rev().find(|w| w.0 == 0x150 && w.1 >> 32 == last >> 32 | 1).map_or(0xF340_0000, |w| w.1 & 0xFFFF_FFFF),
                        (0x150, 0x16) => written.iter().rev().find(|w| w.0 == 0x150 && w.1 >> 32 == last >> 32 | 1).map_or(0x4D0, |w| w.1 & 0xFFFF_FFFF),
                        (0x608, _) => 0x0400_0200,
                        (0x610 | 0x1AD | 0x650 | 0x620, _) => written.iter().rev().chain(&self.first).find(|w| w.0 == index).map_or(0, |w| w.1),
                        _ => 0,
                    }, |f| f.1) as i64;
                }
                _ => return false,
            }
            true
        }
    }

    pub(crate) fn processor(fake: &Fake) -> Registers<&Fake> {
        Registers { msr: fake, bar: fake, nvidia: fake }
    }

    #[test]
    fn only_read_commands_are_ever_written() {
        for argument in 0..=255 {
            for command in [Get::Capabilities, Get::Topology, Get::VoltageOffset, Get::IccMax] {
                let (register, value) = Write::Ask(command, argument).raw();
                assert!(register == 0x150 && value as u32 == 0 && [0x01, 0x04, 0x10, 0x16].contains(&(value >> 32 & 0xFF)));
                assert_eq!(value >> 40, 0x80_0000 | argument as u64);
            }
            assert_eq!(Write::AskLoadLine(argument).raw(), (0x607, 0x8000_0118 | (argument as u64) << 16));
        }
        assert_eq!(Write::ClearLoadLineData.raw(), (0x608, 0));
    }

    /// As administrator, on an Intel processor. Only asks.
    #[test]
    #[ignore]
    fn what_the_bios_allows() {
        let registers = Registers::load_msr();
        let _lock = MailboxLock::take().expect("the mailbox is busy");
        for (domain, name) in [(0, "cores"), (2, "ring"), (4, "system agent"), (5, "E-core L2")] {
            let (can, now) = (registers.oc_mailbox(Get::Capabilities, domain), registers.oc_mailbox(Get::VoltageOffset, domain));
            println!("{name}: {}", can.map_or("no answer".into(), |c| format!("up to x{}, ratio {}, override {}, offset {}", c & 0xFF, c >> 8 & 1, c >> 9 & 1, c >> 10 & 1)));
            println!("  now {}", now.map_or("no answer".into(), |v| format!("ratio {}, target {} mV, override {}, offset {:.1} mV", v & 0xFF, (v >> 8 & 0xFFF) * 1000 / 1024, v >> 20 & 1, (v as i32 >> 21) as f64 / 1.024)));
        }
        println!("raw mailbox {:X?}", registers.msr(MAILBOX));
        for (index, name) in [(0xCE, "platform: bit 28 ratios, 29 power, 30 temperature can be set"), (0x610, "power limits, bit 63 locked"), (0x606, "units"), (0x614, "power info"),
            (0x601, "current limit"), (0x1A2, "temperature target"), (0x1AD, "P-core ratios"), (0x650, "E-core ratios"), (0x620, "ring")] {
            println!("{index:X} {name}: {}", registers.msr(index).map_or("no answer".into(), |v| format!("{v:016X}")));
        }
        println!("load line {:X?}", registers.oc_mailbox(Get::Topology, 0).and_then(|t| registers.load_line((t >> 8 & 15) as u8)));
        println!("current limit {:X?}", registers.oc_mailbox(Get::Topology, 0).and_then(|t| registers.oc_mailbox(Get::IccMax, (t >> 8 & 15) as u8)));
    }

    #[test]
    fn only_sane_limits_are_written() {
        const POWER: u64 = 0x0042_87D0_00DF_87D0;
        let fake = Fake::default();
        let cpu = processor(&fake);
        let power = |value| cpu.set_limit(Limit::Power, value, POWER);
        assert!(power(POWER) && power(0x0042_87D0_00DF_83E8) && power(0x0042_8320_00DF_8320) && power(0x0042_8C80_00DF_8C80));
        fake.written.borrow_mut().clear();
        // Lower than 35 W, switched off, another time window, locked until the next start.
        for value in [0x0042_87D0_00DF_8117, POWER & !(1 << 15), POWER ^ 1 << 17, POWER | 1 << 63, 0] {
            assert!(!power(value), "{value:X}");
        }
        assert!(!cpu.set_limit(Limit::Power, (POWER | 1 << 63) - 8, POWER | 1 << 63));
        // A laptop built for 45 W goes down to half of that and not a step further.
        let laptop = Fake { fixed: vec![(0x614, 45 * 8)], ..Default::default() };
        let set = |eighths: u64| processor(&laptop).set_limit(Limit::Power, 0x0042_8230_00DD_8000 | eighths, 0x0042_8230_00DD_8168);
        assert!(set(180) && !set(179) && laptop.written.borrow().len() == 1);
        let ratios = |value| cpu.set_limit(Limit::Performance, value, 0x3535_3535_3535_3636);
        for value in [0x3535_3535_3535_3642, 0xFF35_3535_3535_3636, 0x3535_3535_3535_350F, 0] {
            assert!(!ratios(value), "{value:X}");
        }
        assert!(fake.written.borrow().is_empty());
        assert!(ratios(0x3232_3232_3232_3232) && ratios(0x3636_3636_3636_3737) && cpu.set_limit(Limit::Efficient, 0x10, 0x2B) && fake.written.borrow().len() == 3);
    }

    #[test]
    fn the_voltage_stays_in_its_bounds() {
        let fake = Fake::default();
        let cpu = processor(&fake);
        let data = |offset: i32| (offset << 21) as u32 | 48; // the ratio beside it stays
        let bios = data(-112);
        for offset in [-512, -113, 102, 0] {
            assert!(cpu.set_offset(2, data(offset), bios), "{offset}");
        }
        assert_eq!(fake.written.borrow()[3], (0x150, 0x8000_0211_0000_0030));
        fake.written.borrow_mut().clear();
        for offset in [-513, -1024, 103, 1023] {
            assert!(!cpu.set_offset(0, data(offset), bios), "{offset}");
        }
        // Another ratio, a fixed voltage, a domain that is not the cores.
        assert!(!cpu.set_offset(0, data(-50) + 1, bios) && !cpu.set_offset(0, data(-50) | 1 << 20, bios) && !cpu.set_offset(0, data(-50) | 1 << 20, bios | 1 << 20));
        assert!(cpu.set_offset(5, data(-50), bios) && fake.written.borrow_mut().pop().is_some());
        assert!([1, 3, 4, 6].iter().all(|&domain| !cpu.set_offset(domain, data(-50), bios)) && fake.written.borrow().is_empty());
        // What the BIOS itself set can always come back.
        assert!(cpu.set_offset(0, data(200), data(200)));
    }

    #[test]
    fn ring_and_current_stay_sane() {
        let fake = Fake::default();
        let cpu = processor(&fake);
        let ring = |value| cpu.set_limit(Limit::Ring, value, 0x0830);
        assert!(ring(0x0830) && ring(0x082D) && ring(0x0810) && ring(0x0832));
        let current = |data| cpu.set_current(3, data, 0x4CC);
        assert!(current(0x4CC) && current(1000) && current(400) && current(0x7FF) && cpu.set_current(3, 1000, UNLIMITED | 0x4CC));
        assert_eq!(fake.written.borrow()[5], (0x150, 0x8000_0317_0000_03E8));
        fake.written.borrow_mut().clear();
        // Out of reach, too low, the lowest ratio changed, nothing at all.
        for value in [0x0842, 0x080F, 0x072D, 0x0A2D, 0] {
            assert!(!ring(value), "{value:X}");
        }
        assert!(!cpu.set_limit(Limit::Ring, 0x1E1D, 0x1E30)); // below the lowest ratio of the BIOS
        for data in [399, 0, UNLIMITED | 1000, 1000 | 1 << 11] {
            assert!(!current(data), "{data:X}");
        }
        assert!(fake.written.borrow().is_empty());
    }

    #[test]
    fn the_mutex_is_shared() {
        let name: Vec<u16> = format!(r"Local\PulseTest-mutex-{}", std::process::id()).encode_utf16().chain([0]).collect();
        let open = move |access| SharedMutex::open(PCWSTR(name.as_ptr()), access).unwrap();
        let first = open(w!("D:(A;;GA;;;WD)"));
        assert!(first.lock(0));
        let open = std::thread::spawn(move || {
            let second = open(w!("D:(A;;GA;;;WD)"));
            assert!(!second.lock(10));
            open
        }).join().unwrap();
        first.unlock();
        assert!(std::thread::spawn(move || open(PCWSTR::null()).lock(0)).join().unwrap());
        assert!(first.lock(0)); // left behind by a thread that ended
        first.unlock();
    }

    #[test]
    fn mailboxes_answer() {
        let fake = Fake::default();
        assert_eq!(processor(&fake).oc_mailbox(Get::VoltageOffset, 2), Some(0xF340_0000));
        assert_eq!(processor(&fake).load_line(3), Some(0x0400_0200));
        assert_eq!(*fake.written.borrow(), [(0x150, 0x8000_0210 << 32), (0x608, 0), (0x607, 0x8003_0118)]);
    }

    #[test]
    fn a_busy_mailbox_is_left_alone() {
        let fake = Fake { fixed: vec![(0x150, 1 << 63), (0x607, 0x8000_0000)], ..Default::default() };
        assert_eq!(processor(&fake).oc_mailbox(Get::Topology, 0), None);
        assert_eq!(processor(&fake).load_line(0), None);
        assert!(fake.written.borrow().is_empty());
    }

    #[test]
    fn an_error_code_is_no_answer() {
        let fake = Fake { fixed: vec![(0x150, 5 << 32), (0x607, 5)], ..Default::default() };
        assert_eq!(processor(&fake).oc_mailbox(Get::IccMax, 0), None);
        assert_eq!(processor(&fake).load_line(0), None);
    }
}
