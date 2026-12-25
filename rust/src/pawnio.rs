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

/// The GET commands of the overclocking mailbox. The next number up is always the matching SET, which changes the voltage of the
/// processor: never add one.
#[derive(Clone, Copy)]
pub(crate) enum Get {
    Topology = 0x04,
    VoltageOffset = 0x10,
    IccMax = 0x16,
}

const MAILBOX: u32 = 0x150;
const LOAD_LINE: u32 = 0x607;
const LOAD_LINE_DATA: u32 = 0x608;

/// Everything that can be written to the processor. The arguments are bytes, so they cannot reach into the command.
enum Write {
    Ask(Get, u8),
    ClearLoadLineData,
    AskLoadLine(u8),
}

impl Write {
    /// The register and its value.
    fn raw(self) -> (u32, u64) {
        match self {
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
        // Someone else's command is still running.
        if self.msr(MAILBOX)? >> 63 != 0 || !self.write(Write::Ask(command, domain)) {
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
    }

    impl Driver for &Fake {
        fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
            let index = input[0] as u32;
            let mut written = self.written.borrow_mut();
            match function {
                "ioctl_write_msr" => written.push((index, input[1] as u64)),
                "ioctl_read_msr" | "ioctl_read_smn" => {
                    let last = written.iter().rev().find(|w| w.0 == index).map_or(0, |w| w.1);
                    output[0] = self.fixed.iter().find(|f| f.0 == index).map_or_else(|| match (index, last >> 32 & 0xFF) {
                        (0x150, 0x04) => 0x300,
                        (0x150, 0x10) => 0xF340_0000,
                        (0x150, 0x16) => 0x4D0,
                        (0x608, _) => 0x0400_0200,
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
            for command in [Get::Topology, Get::VoltageOffset, Get::IccMax] {
                let (register, value) = Write::Ask(command, argument).raw();
                assert!(register == 0x150 && value as u32 == 0 && [0x04, 0x10, 0x16].contains(&(value >> 32 & 0xFF)));
                assert_eq!(value >> 40, 0x80_0000 | argument as u64);
            }
            assert_eq!(Write::AskLoadLine(argument).raw(), (0x607, 0x8000_0118 | (argument as u64) << 16));
        }
        assert_eq!(Write::ClearLoadLineData.raw(), (0x608, 0));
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
