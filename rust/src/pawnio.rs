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
// The mailboxes of the controller inside a Ryzen (SMU). Release 0.2.12, SHA-256 301d9ca397108e09f31bfbd5ac4c9bb4f352a5de68532c32db3ba7ddcde93450.
// It sends any command it is given: here only Smu::send asks it to.
const SMU: &[u8] = include_bytes!("../../pawnio/RyzenSMU.bin");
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
/// processor: never add one. Those the owner may use are Write::Offset, also for the system agent, and Write::Current.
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

/// `data` is what the mailbox tells about a domain: the offset of the voltage in the bits 31:21, the highest ratio in 7:0, 0: that of the
/// factory. Only the offset may differ from the BIOS and, since the owner allowed it on 30.12.2026, the ratio of the cores.
/// Cores, ring and the L2 of the E-cores, no other domain is touched.
fn fits_offset(domain: u8, data: u32, bios: u32) -> bool {
    let (offset, ratio) = (data as i32 >> 21, data as u8);
    let volts = offset == bios as i32 >> 21 || (DEEPEST..=HIGHEST).contains(&offset);
    let ceiling = ratio == bios as u8 || domain == 0 && (16..=HIGHEST_RATIO).contains(&ratio);
    [0, 2, 5].contains(&domain) && (data == bios || bios & OVERRIDE == 0 && (data ^ bios) & 0x1F_FF00 == 0 && volts && ceiling)
}

/// The system agent, it feeds the memory controller.
const AGENT: u8 = 4;
/// 1.00 and 1.35 V in 1/1024 V. The owner chose them on 29.12.2026, do not make them wider.
const LEAST_AGENT: i32 = 1024;
const MOST_AGENT: i32 = 1382;
pub(crate) const OVERRIDE: u32 = 1 << 20;

/// The fixed voltage in the answer to VoltageOffset, 1/1024 V.
pub(crate) fn target(data: u32) -> i32 {
    (data >> 8 & 0xFFF) as i32
}

/// What the fixed voltage may be. A BIOS outside of these bounds widens them to its own value and not further.
pub(crate) fn agent_range(bios: u32) -> [i32; 2] {
    [target(bios).min(LEAST_AGENT), target(bios).max(MOST_AGENT)]
}

/// Only the fixed voltage may differ, and only when the BIOS has set one.
pub(crate) fn fits_agent(data: u32, bios: u32) -> bool {
    let [least, most] = agent_range(bios);
    data == bios || bios & OVERRIDE != 0 && (data ^ bios) & !(0xFFF << 8) == 0 && (least..=most).contains(&target(data))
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

    /// `bios`: what the register held before Pulse. This, `set_offset`, `set_agent` and `set_current` are the only ways to change a setting of the processor.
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

    /// Hold MailboxLock. What the system agent can and what it is set to.
    pub fn agent(&self) -> Option<[u32; 2]> {
        Some([self.oc_mailbox(Get::Capabilities, AGENT)?, self.oc_mailbox(Get::VoltageOffset, AGENT)?])
    }

    /// Hold MailboxLock. `bios`: what `agent` answered before Pulse. The caller reads it back.
    pub fn set_agent(&self, data: u32, bios: u32) -> bool {
        fits_agent(data, bios) && self.exchange(Write::Offset(AGENT, data)).is_some()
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

/// What the owner may change on a Ryzen, in the order of `Family::limits`: three power limits (a desktop Ryzen 3000 or 5000 has only the
/// second, its PPT), the long and the peak current of the cores, the temperature limit, the Curve Optimizer of all cores.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Ryzen {
    Stapm,
    Fast,
    Slow,
    Tdc,
    Edc,
    Heat,
    Curve,
}

/// The mailbox of the module itself (RSMU), or the MP1 mailbox, written register by register as RyzenAdj does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Via {
    Module,
    Mailbox,
}

/// Message, response and first argument register of the MP1 mailbox.
type Mailbox = [u32; 3];
const OLD_LAPTOP: Mailbox = [0x3B1_0528, 0x3B1_0564, 0x3B1_0998];
const LAPTOP: Mailbox = [0x3B1_0528, 0x3B1_0578, 0x3B1_0998];
const NEW_LAPTOP: Mailbox = [0x3B1_0928, 0x3B1_0978, 0x3B1_0998];
const DESKTOP: Mailbox = [0x3B1_0530, 0x3B1_057C, 0x3B1_09C4];

/// Set for all cores, ask one core, the deepest the processor takes. `map`: the registers that tell which dies there are and which cores of
/// the first die are switched off, those of the second are 1 << 25 further.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Curve {
    set: (Via, u8),
    get: (Via, u8),
    deepest: i32,
    map: [u32; 2],
}

/// The commands of one kind of Ryzen. Every number is in two of RyzenAdj, ZenStates-Core, the notes of ryzen_smu and the script
/// Ryzen-5800x3d-linux-undervolting, except the question for the curve of a Ryzen 5000 (the script only) and of a 7000 or 9000
/// (ZenStates-Core only). None was tried on a real processor. A wrong number is another command: add none without a source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Family {
    mailbox: Mailbox,
    via: Via,
    limits: [u8; 6], // in the order of Ryzen, 0: there is none
    curve: Option<Curve>,
    /// A desktop has wider bounds for its power than a laptop.
    pub desktop: bool,
}

impl Family {
    /// `id` is EAX of CPUID 1, `package` the bits 31:28 of EBX of CPUID 0x80000001, `battery`: the PC has one. None: no commands are known.
    pub fn of(id: u32, package: u32, battery: bool) -> Option<Self> {
        let family = (id >> 8 & 15) + (id >> 20 & 0xFF);
        let laptop = |mailbox, limits| Self { mailbox, via: Via::Mailbox, limits, curve: None, desktop: false };
        const APU: [u8; 6] = [0x14, 0x15, 0x16, 0x1A, 0x1C, 0x19];
        Some(match family << 8 | id >> 4 & 15 | id >> 12 & 0xF0 {
            // Mobile Ryzen 2000 and 3000: Raven Ridge, Picasso, Dali.
            0x1711 | 0x1718 | 0x1720 => laptop(OLD_LAPTOP, [0x1A, 0x1B, 0x1C, 0x20, 0x22, 0x1F]),
            // Renoir, Lucienne, Cezanne.
            0x1760 | 0x1768 | 0x1950 => laptop(OLD_LAPTOP, APU),
            // Rembrandt, Phoenix, Hawk Point. The last one is not in RyzenAdj.
            0x1944 | 0x1974 | 0x1975 | 0x1978 | 0x197C => laptop(LAPTOP, APU),
            // Strix Point, Krackan Point, Strix Halo, and the small Krackan Point, that is not in RyzenAdj.
            0x1A20 | 0x1A24 | 0x1A60 | 0x1A70 | 0x1A68 => laptop(NEW_LAPTOP, APU),
            // Desktop Ryzen 3000 (Matisse) and 5000 (Vermeer): one power limit, the PPT. Only the 5000 has a curve.
            number @ (0x1771 | 0x1920 | 0x1921) => Self {
                mailbox: DESKTOP,
                via: Via::Module,
                limits: [0, 0x53, 0, 0x54, 0x55, 0x56],
                curve: (number != 0x1771).then_some(Curve { set: (Via::Mailbox, 0x36), get: (Via::Mailbox, 0x48), deepest: -30, map: [0x5_D218, 0x3008_1D98] }),
                desktop: true,
            },
            // Ryzen 7000 and 9000: Raphael and Granite Ridge on the desktop, Dragon Range and Fire Range (package 1) in laptops.
            number @ (0x1961 | 0x1A44) => Self {
                mailbox: DESKTOP,
                via: Via::Mailbox,
                limits: [0x4F, 0x3E, 0x5F, 0x3C, 0x3D, 0x3F],
                curve: Some(Curve { set: (Via::Module, 0x07), get: (Via::Module, 0xD5), deepest: -50, map: [0x5_D3BC, if number == 0x1961 { 0x3008_1CD0 } else { 0x304A_03DC }] }),
                desktop: package != 1 && !battery,
            },
            _ => return None,
        })
    }

    /// What may be chosen beside the value of the BIOS itself, which can always come back: milliwatts, milliamperes, °C, counts of the curve.
    /// The owner set these bounds on 28.12.2026: more power than the BIOS gave, never more current, heat or voltage. Do not widen them.
    pub fn range(&self, what: Ryzen, bios: i32) -> std::ops::RangeInclusive<i32> {
        match what {
            Ryzen::Stapm | Ryzen::Fast | Ryzen::Slow if self.desktop => 35_000..=1_000_000,
            Ryzen::Stapm | Ryzen::Fast | Ryzen::Slow => 5_000..=bios.saturating_mul(2),
            Ryzen::Tdc | Ryzen::Edc => 20_000..=bios,
            Ryzen::Heat => 60..=bios,
            Ryzen::Curve => self.curve.map_or(0, |curve| curve.deepest)..=0,
        }
    }

    /// Where the working cores are, eight places to a die, as `Smu::margin` counts them. `cores`: how many Windows sees. None: the map does
    /// not say the same, so some are switched off in the BIOS or this is no map. Hold the lock of the PCI bus.
    pub fn places(&self, cores: u32, smn: impl Fn(u32) -> Option<u32>) -> Option<Vec<u32>> {
        let [dies, first] = self.curve?.map;
        let dies = smn(dies)?;
        // Two bits from 22: the die is there, from 30: it is switched off.
        let working = dies >> 22 & !(dies >> 30);
        let mut places = vec![];
        for die in (0..2).filter(|die| working >> die & 1 == 1) {
            let off = smn(first + (die << 25))?;
            places.extend((0..8).filter(|core| off >> core & 1 == 0).map(|core| die * 8 + core));
        }
        (places.len() == cores as usize).then_some(places)
    }

    pub fn has(&self, what: Ryzen) -> bool {
        self.command(what).is_some()
    }

    fn command(&self, what: Ryzen) -> Option<(Via, u8)> {
        match what {
            Ryzen::Curve => self.curve.map(|curve| curve.set),
            limit => Some((self.via, self.limits[limit as usize])).filter(|command| command.1 != 0),
        }
    }
}

/// The controller inside a Ryzen. Hold the lock of the PCI bus for everything here.
pub(crate) struct Smu<D = Module>(D);

impl Smu {
    pub fn load() -> Self {
        Self(load(SMU))
    }
}

impl<D: Driver> Smu<D> {
    /// Of the table in which the SMU keeps its limits. None: no driver, or a processor the module does not know.
    pub fn table_version(&self) -> Option<u32> {
        let mut found = [0; 2];
        self.0.execute("ioctl_resolve_pm_table", &[], &mut found).then_some(found[0] as u32)
    }

    /// The first 128 numbers of the table, filled anew. Call table_version first.
    pub fn table(&self) -> Option<Vec<f32>> {
        // Asked again too soon the SMU refuses: RyzenAdj waits like this. The first table after a start of a Ryzen 2000 is empty.
        for wait in [0, 10, 100] {
            std::thread::sleep(Duration::from_millis(wait));
            let mut raw = [0; 64];
            if self.0.execute("ioctl_update_pm_table", &[], &mut []) && self.0.execute("ioctl_read_pm_table", &[], &mut raw) && raw.iter().any(|&pair| pair != 0) {
                return Some(raw.iter().flat_map(|pair| [*pair as u32, (*pair >> 32) as u32]).map(f32::from_bits).collect());
            }
        }
        None
    }

    /// The only place that sends a command to a Ryzen. Its answer, None: refused, unknown to this processor, or no answer.
    fn send(&self, via: Via, mailbox: &Mailbox, command: u8, argument: u32) -> Option<u32> {
        if via == Via::Module {
            let mut answer = [0; 6];
            return self.0.execute("ioctl_send_smu_command", &[command as i64, argument as i64, 0, 0, 0, 0, 0], &mut answer).then_some(answer[0] as u32);
        }
        const DONE: u32 = 1;
        let [message, response, arguments] = *mailbox;
        let write = |address: u32, value: u32| self.0.execute("ioctl_write_smu_register", &[address as i64, value as i64], &mut []);
        // Zero: a command is still running, ours or that of another tool.
        let answered = || {
            for _ in 0..50 {
                match read(&self.0, "ioctl_read_smu_register", response)? as u32 {
                    0 => std::thread::sleep(Duration::from_millis(1)),
                    state => return Some(state),
                }
            }
            None
        };
        answered()?;
        if !write(response, 0) || !(0..6).all(|i| write(arguments + 4 * i, if i == 0 { argument } else { 0 })) || !write(message, command as u32) {
            return None;
        }
        if answered()? == DONE { read(&self.0, "ioctl_read_smu_register", arguments).map(|answer| answer as u32) } else { None }
    }

    /// `value` and `bios` as in `Family::range`, `bios`: what the processor held before Pulse. The only way to change a setting of a Ryzen.
    /// The caller reads it back: the SMU may say yes and keep its own number.
    pub fn set(&self, family: &Family, what: Ryzen, value: i32, bios: i32) -> bool {
        let Some((via, command)) = family.command(what) else { return false };
        // The curve is sixteen bits with a sign, the rest is never negative.
        let argument = if what == Ryzen::Curve { i16::try_from(value).map(|counts| counts as u16 as u32).ok() } else { u32::try_from(value).ok() };
        let Some(argument) = argument.filter(|_| value == bios || family.range(what, bios).contains(&value)) else { return false };
        self.send(via, &family.mailbox, command, argument).is_some()
    }

    /// The Curve Optimizer of one core: the die in the bits 31:28, the core on it in 23:20. None: this processor is not asked, or no answer.
    pub fn margin(&self, family: &Family, core: u32) -> Option<i32> {
        let (via, command) = family.curve?.get;
        self.send(via, &family.mailbox, command, core / 8 << 28 | core % 8 << 20).map(|margin| margin as i32)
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
        /// The BIOS has locked the voltages: the write is no error, the offset stays.
        pub locked_volts: bool,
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
                        (0x150, 0x10) if self.locked_volts => 0xF340_0000,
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

    /// What a command does to the fake Ryzen: sets the number at this place of the table, in these parts of a unit; sets the curve of all
    /// cores; tells the curve of one.
    #[derive(Clone, Copy)]
    pub(crate) enum Does {
        Limit(usize, f32),
        SetCurve,
        AskCurve,
    }

    /// A Ryzen that keeps its limits in the table and remembers every command. A command or a register the test did not name is a panic.
    #[derive(Default)]
    pub(crate) struct Soc {
        pub version: u32,
        pub mailbox: [u32; 3],
        /// True: through the MP1 mailbox, false: through that of the module.
        pub commands: Vec<(bool, u8, Does)>,
        pub table: RefCell<Vec<f32>>,
        /// The curve of every core there is.
        pub margins: RefCell<Vec<i32>>,
        pub sent: RefCell<Vec<(u8, u32)>>,
        pub registers: RefCell<Vec<(u32, u32)>>,
        /// Commands that are answered with yes and change nothing, and those that are refused.
        pub deaf: Vec<u8>,
        pub refused: Vec<u8>,
    }

    impl Soc {
        fn run(&self, mailbox: bool, command: u8, argument: u32) -> Option<u32> {
            let does = self.commands.iter().find(|known| known.0 == mailbox && known.1 == command).unwrap_or_else(|| panic!("nobody allowed the command {command:#X}")).2;
            self.sent.borrow_mut().push((command, argument));
            if self.refused.contains(&command) {
                return None;
            }
            match does {
                Does::AskCurve => {
                    assert_eq!(argument & 0x0F0F_FFFF, 0, "only a die and a core");
                    self.margins.borrow().get((argument >> 28) as usize * 8 + (argument >> 20 & 15) as usize).map(|&margin| margin as u32)
                }
                _ if self.deaf.contains(&command) => Some(0),
                Does::Limit(place, parts) => Some(0).inspect(|_| self.table.borrow_mut()[place] = argument as f32 / parts),
                Does::SetCurve => Some(0).inspect(|_| self.margins.borrow_mut().fill(argument as u16 as i16 as i32)),
            }
        }

        fn register(&self, address: u32) -> u32 {
            // After the start of the PC the last answer of the mailbox is a yes.
            self.registers.borrow().iter().rev().find(|r| r.0 == address).map_or((address == self.mailbox[1]) as u32, |r| r.1)
        }
    }

    impl Driver for &Soc {
        fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
            let [message, response, arguments] = self.mailbox;
            match function {
                "ioctl_resolve_pm_table" if self.version != 0 => output[0] = self.version as i64,
                "ioctl_update_pm_table" => {}
                "ioctl_read_pm_table" => {
                    for (pair, numbers) in output.iter_mut().zip(self.table.borrow().chunks(2)) {
                        *pair = (numbers[0].to_bits() as u64 | (numbers.get(1).map_or(0, |n| n.to_bits()) as u64) << 32) as i64;
                    }
                }
                "ioctl_send_smu_command" => match self.run(false, input[0] as u8, input[1] as u32) {
                    Some(answer) => output[0] = answer as i64,
                    None => return false,
                },
                "ioctl_read_smu_register" => output[0] = self.register(input[0] as u32) as i64,
                "ioctl_write_smu_register" => {
                    let (address, value) = (input[0] as u32, input[1] as u32);
                    assert!(address == message || address == response || (arguments..arguments + 24).contains(&address), "{address:X} is no register of the mailbox");
                    if address == message {
                        // As the SMU wants it: the old answer wiped, nothing left in the other arguments.
                        assert!(self.register(response) == 0 && (1..6).all(|i| self.register(arguments + 4 * i) == 0));
                        let answer = self.run(true, value as u8, self.register(arguments));
                        self.registers.borrow_mut().extend([(arguments, answer.unwrap_or(0)), (response, if answer.is_some() { 1 } else { 0xFF })]);
                    } else {
                        self.registers.borrow_mut().push((address, value));
                    }
                }
                _ => return false,
            }
            true
        }
    }

    pub(crate) fn smu(soc: &Soc) -> Smu<&Soc> {
        Smu(soc)
    }

    #[test]
    fn every_ryzen_has_the_commands_of_its_sources() {
        // EAX of CPUID 1, then the numbers as RyzenAdj (lib/api.c, lib/nb_smu_ops.c) and ZenStates-Core (Hardware/Smu/Settings) have them.
        let known = |id, package| Family::of(id, package, false).unwrap();
        let laptop = |mailbox, limits| Family { mailbox, via: Via::Mailbox, limits, curve: None, desktop: false };
        const APU: [u8; 6] = [0x14, 0x15, 0x16, 0x1A, 0x1C, 0x19];
        assert_eq!(known(0x81_0F10, 0), laptop([0x3B1_0528, 0x3B1_0564, 0x3B1_0998], [0x1A, 0x1B, 0x1C, 0x20, 0x22, 0x1F])); // Ryzen 5 2500U
        for id in [0x86_0F01, 0xA5_0F00] {
            assert_eq!(known(id, 0), laptop([0x3B1_0528, 0x3B1_0564, 0x3B1_0998], APU)); // Ryzen 7 4800H, 5800H
        }
        for id in [0xA4_0F41, 0xA7_0F41] {
            assert_eq!(known(id, 0), laptop([0x3B1_0528, 0x3B1_0578, 0x3B1_0998], APU)); // Ryzen 7 6800H, 7840HS
        }
        assert_eq!(known(0xB2_0F40, 0), laptop([0x3B1_0928, 0x3B1_0978, 0x3B1_0998], APU)); // Ryzen AI 9 HX 370
        // The small Hawk Point and the small Krackan Point: ZenStates-Core gives them the commands of their larger brothers.
        assert!(known(0xA7_0FC0, 0) == known(0xA7_0F41, 0) && known(0xB6_0F80, 0) == known(0xB2_0F40, 0));
        let old = Family { mailbox: [0x3B1_0530, 0x3B1_057C, 0x3B1_09C4], via: Via::Module, limits: [0, 0x53, 0, 0x54, 0x55, 0x56], curve: None, desktop: true };
        assert_eq!(known(0x87_0F10, 2), old); // Ryzen 5 3600
        assert_eq!(known(0xA2_0F12, 2), Family { curve: Some(Curve { set: (Via::Mailbox, 0x36), get: (Via::Mailbox, 0x48), deepest: -30, map: [0x5_D218, 0x3008_1D98] }), ..old }); // Ryzen 7 5800X3D
        let new = |cores| Family { via: Via::Mailbox, limits: [0x4F, 0x3E, 0x5F, 0x3C, 0x3D, 0x3F], curve: Some(Curve { set: (Via::Module, 0x07), get: (Via::Module, 0xD5), deepest: -50, map: [0x5_D3BC, cores] }), ..old };
        assert!(known(0xA6_0F12, 0) == new(0x3008_1CD0) && known(0xB4_0F40, 0) == new(0x304A_03DC)); // Ryzen 7 7800X3D, 9800X3D
        // The same processor in a laptop is known by its package or by the battery. Socket AM4 was never in one.
        assert!(!known(0xA6_0F12, 1).desktop && !Family::of(0xB4_0F40, 0, true).unwrap().desktop && Family::of(0x87_0F10, 2, true).unwrap().desktop);
        // Ryzen 7 1700 and 2700X, a Threadripper, an FX, a Core i7-13700KF.
        assert!([0x80_0F11, 0x80_0F82, 0x83_0F10, 0x60_0F20, 0xB_0671].iter().all(|&id| Family::of(id, 0, false).is_none()));
    }

    #[test]
    fn a_ryzen_tells_where_its_working_cores_are() {
        // The registers as ZenStates-Core and linux-corecycler read them. The words with the dies are of real processors, from the notes of the first.
        let places = |id, cores, registers: &[(u32, u32)]| Family::of(id, 0, false).unwrap().places(cores, |address| registers.iter().find(|r| r.0 == address).map(|r| r.1));
        // Ryzen 5 5600X: one die, two cores of it switched off, anywhere on it.
        let six = [(0x5_D218, 0x8040_0000), (0x3008_1D98, 0b0100_0010)];
        assert_eq!(places(0xA2_0F12, 6, &six), Some(vec![0, 2, 3, 4, 5, 7]));
        // Ryzen 5 9600X: only the first die is there.
        assert_eq!(places(0xB4_0F40, 6, &[(0x5_D3BC, 0x024B_EBA3), (0x304A_03DC, 0b11)]), Some(vec![2, 3, 4, 5, 6, 7]));
        // Ryzen 9 7950X, and a 7900X: the other die has its own cores off. What is above the eighth bit is about something else.
        let sixteen = [(0x5_D3BC, 0x00E9_7051), (0x3008_1CD0, 0xFF00), (0x3208_1CD0, 0)];
        assert_eq!(places(0xA6_0F12, 16, &sixteen), Some((0..16).collect()));
        assert_eq!(places(0xA6_0F12, 12, &[(0x5_D3BC, 0x00E9_7051), (0x3008_1CD0, 0b11), (0x3208_1CD0, 0b1000_0001)]), Some(vec![2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14]));
        // The first die is switched off, only the second works.
        assert_eq!(places(0xA6_0F12, 8, &[(0x5_D3BC, 0x40C0_0000), (0x3208_1CD0, 0)]), Some((8..16).collect()));
        // Cores switched off in the BIOS, a register that does not answer or reads as all ones: no map. A processor without a curve needs none.
        assert!(places(0xA6_0F12, 8, &sixteen).is_none() && places(0xA2_0F12, 6, &six[..1]).is_none() && places(0xA2_0F12, 6, &[]).is_none());
        assert!(places(0xA2_0F12, 8, &[six[0], (0x3008_1D98, u32::MAX)]).is_none() && places(0x87_0F10, 6, &six).is_none());
    }

    #[test]
    fn a_ryzen_takes_only_what_the_owner_allowed() {
        let soc = Soc { mailbox: DESKTOP, commands: vec![(true, 0x3E, Does::Limit(2, 1000.0)), (true, 0x3C, Does::Limit(8, 1000.0)), (true, 0x3F, Does::Limit(10, 1.0)), (false, 0x07, Does::SetCurve)],
            table: vec![0.0; 16].into(), ..Default::default() };
        let (cpu, desktop) = (smu(&soc), Family::of(0xA6_0F12, 0, false).unwrap());
        let set = |what, value, bios| cpu.set(&desktop, what, value, bios);
        // Watts between 35 and 1000, amperes from 20 to those of the BIOS, the heat from 60 °C to that of the BIOS, the curve only down.
        assert!(set(Ryzen::Fast, 35_000, 162_000) && set(Ryzen::Fast, 1_000_000, 162_000) && set(Ryzen::Tdc, 20_000, 120_000) && set(Ryzen::Heat, 60, 95) && set(Ryzen::Curve, -50, 0));
        assert_eq!(*soc.sent.borrow(), [(0x3E, 35_000), (0x3E, 1_000_000), (0x3C, 20_000), (0x3F, 60), (0x07, 0xFFCE)]);
        assert_eq!((soc.table.borrow()[2], soc.table.borrow()[8], soc.table.borrow()[10]), (1000.0, 20.0, 60.0));
        // What the BIOS itself set can always come back.
        assert!(set(Ryzen::Fast, 1_500_000, 1_500_000) && set(Ryzen::Tdc, 120_000, 120_000) && set(Ryzen::Heat, 95, 95) && set(Ryzen::Curve, 5, 5));
        soc.sent.borrow_mut().clear();
        for (what, value, bios) in [(Ryzen::Fast, 34_999, 162_000), (Ryzen::Fast, 1_000_001, 162_000), (Ryzen::Fast, -1, 162_000), (Ryzen::Tdc, 120_001, 120_000), (Ryzen::Tdc, 19_999, 120_000),
            (Ryzen::Edc, 180_001, 180_000), (Ryzen::Heat, 96, 95), (Ryzen::Heat, 59, 95), (Ryzen::Curve, -51, 0), (Ryzen::Curve, 1, 0), (Ryzen::Curve, 70_000, 70_000)] {
            assert!(!set(what, value, bios), "{what:?} {value}");
        }
        // A laptop: from 5 W to twice what its BIOS gave. It has no curve here, a desktop Ryzen 5000 only one power limit.
        let laptop = Family::of(0xA7_0F41, 0, false).unwrap();
        for watts in [4_999, 50_001] {
            assert!(!cpu.set(&laptop, Ryzen::Slow, watts, 25_000), "{watts}");
        }
        assert_eq!((laptop.range(Ryzen::Fast, 25_000), laptop.range(Ryzen::Edc, 105_000), desktop.range(Ryzen::Curve, 0)), (5_000..=50_000, 20_000..=105_000, -50..=0));
        assert!(!cpu.set(&laptop, Ryzen::Curve, -10, 0) && !cpu.set(&Family::of(0xA2_0F12, 2, false).unwrap(), Ryzen::Stapm, 88_000, 88_000) && !laptop.has(Ryzen::Curve) && desktop.has(Ryzen::Edc));
        assert!(soc.sent.borrow().is_empty());
    }

    #[test]
    fn the_mailbox_of_a_ryzen_is_asked_in_turn() {
        let soc = Soc { mailbox: DESKTOP, commands: vec![(true, 0x3E, Does::Limit(2, 1000.0)), (true, 0x48, Does::AskCurve)], table: vec![0.0; 4].into(), margins: vec![-7; 12].into(),
            refused: vec![0x3E], ..Default::default() };
        let (cpu, old) = (smu(&soc), Family::of(0xA2_0F12, 2, false).unwrap());
        // The second die, its fourth core; a core that is not there.
        assert_eq!((cpu.margin(&old, 11), cpu.margin(&old, 12)), (Some(-7), None));
        assert_eq!(*soc.sent.borrow(), [(0x48, 1 << 28 | 3 << 20), (0x48, 1 << 28 | 4 << 20)]);
        // The SMU says no.
        assert!(!cpu.set(&Family::of(0xA6_0F12, 0, false).unwrap(), Ryzen::Fast, 88_000, 88_000) && soc.table.borrow()[2] == 0.0);
        // A command of somebody else is still running: nothing is written over it.
        soc.registers.borrow_mut().clear();
        soc.registers.borrow_mut().push((DESKTOP[1], 0));
        assert!(cpu.margin(&old, 0).is_none() && soc.registers.borrow().len() == 1 && soc.sent.borrow().len() == 3);
        // No driver, or another processor.
        assert!(smu(&Soc::default()).table_version().is_none() && smu(&Soc::default()).table().is_none());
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
        // Another ratio of the ring, a fixed voltage, a domain that is not the cores.
        assert!(!cpu.set_offset(2, data(-50) + 1, bios) && !cpu.set_offset(0, data(-50) | 1 << 20, bios) && !cpu.set_offset(0, data(-50) | 1 << 20, bios | 1 << 20));
        assert!(cpu.set_offset(5, data(-50), bios) && fake.written.borrow_mut().pop().is_some());
        assert!([1, 3, 4, 6].iter().all(|&domain| !cpu.set_offset(domain, data(-50), bios)) && fake.written.borrow().is_empty());
        // What the BIOS itself set can always come back.
        assert!(cpu.set_offset(0, data(200), data(200)));
    }

    #[test]
    fn the_ceiling_of_the_cores_stays_in_its_bounds() {
        const BIOS: u32 = 0xF2A0_0000; // -107 mV, the ceiling of the factory
        let fake = Fake::default();
        let cpu = processor(&fake);
        for ratio in [16, 55, 65] {
            assert!(cpu.set_offset(0, BIOS | ratio, BIOS), "{ratio}");
        }
        assert_eq!(fake.written.borrow()[1], (0x150, 0x8000_0011_F2A0_0037));
        // An offset beyond the bounds that the BIOS has set itself may stay beside it.
        assert!(cpu.set_offset(0, 200 << 21 | 55, 200 << 21) && !cpu.set_offset(0, 201 << 21 | 55, 200 << 21));
        fake.written.borrow_mut().clear();
        for ratio in [1, 15, 66, 85, 255] {
            assert!(!cpu.set_offset(0, BIOS | ratio, BIOS), "{ratio}");
        }
        assert!(!cpu.set_offset(0, BIOS, BIOS | 60)); // that of the factory, when the BIOS has its own
        // Not of the ring or the L2 cache, not with a fixed voltage, not with a target voltage.
        assert!(!cpu.set_offset(2, BIOS | 55, BIOS) && !cpu.set_offset(5, BIOS | 55, BIOS));
        assert!(!cpu.set_offset(0, BIOS | 1 << 20 | 55, BIOS | 1 << 20) && !cpu.set_offset(0, BIOS | 1 << 8 | 55, BIOS));
        assert!(fake.written.borrow().is_empty());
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
