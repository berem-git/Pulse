//! «Сеть»: where packets are lost, which DNS server answers first here, and the network cards of this PC. The page supplies only ids.
use crate::disk::Res;
use crate::feeds;
use crate::removal::system_directory;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, IN_ADDR, IN_ADDR_0, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS};
use windows::core::{GUID, HSTRING, PWSTR};
use winreg::RegKey;
use winreg::enums::*;

const INTERFACES: [&str; 2] = [r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces", r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces"];
/// The drivers of the network cards.
const CARDS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
/// Energy Efficient Ethernet: one name for the drivers of every maker.
const SAVING: &str = "*EEE";

// ---------- connections ----------

#[derive(Default)]
struct Link {
    guid: String, // {…}, as in the registry
    name: String,
    card: String,
    index: u32,
    wifi: bool,
    hardware: bool,
    up: bool,
    speed: u64, // bit/s
    gateway: Option<Ipv4Addr>,
    v6: bool, // the internet over IPv6 too
}

impl Link {
    /// The switch of Hyper-V stands in for the card itself, any other interface without hardware is taken for a VPN.
    fn vpn(&self) -> bool {
        !self.hardware && !self.card.starts_with("Hyper-V Virtual Ethernet")
    }
}

unsafe fn address(from: &SOCKET_ADDRESS) -> Option<IpAddr> {
    unsafe {
        let family = from.lpSockaddr.as_ref()?.sa_family;
        if family == AF_INET {
            Some(Ipv4Addr::from((*from.lpSockaddr.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr.to_ne_bytes()).into())
        } else if family == AF_INET6 {
            Some(Ipv6Addr::from((*from.lpSockaddr.cast::<SOCKADDR_IN6>()).sin6_addr.u.Byte).into())
        } else {
            None
        }
    }
}

fn links() -> Res<Vec<Link>> {
    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    const OVERFLOW: u32 = 111;
    let mut size = 32_768u32;
    let mut memory: Vec<u64>;
    loop {
        memory = vec![0; size as usize / 8 + 1];
        size = memory.len() as u32 * 8;
        match unsafe { GetAdaptersAddresses(AF_UNSPEC.0.into(), GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST, None, Some(memory.as_mut_ptr().cast()), &mut size) } {
            0 => break,
            OVERFLOW if size < 1 << 22 => {}
            e => return Err(format!("Windows не назвала сетевые подключения: ошибка {e}.")),
        }
    }
    let (mut found, mut next) = (vec![], memory.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>());
    while let Some(one) = unsafe { next.as_ref() } {
        next = one.Next;
        let mut row = MIB_IF_ROW2 { InterfaceLuid: one.Luid, ..Default::default() };
        // HardwareInterface and ConnectorPresent: Bluetooth and the helpers of Wi-Fi have no socket or aerial of their own.
        let hardware = unsafe { GetIfEntry2(&mut row) }.is_ok() && row.InterfaceAndOperStatusFlags._bitfield & 0b101 == 0b101 && [ETHERNET, WIFI].contains(&one.IfType);
        let mut link = Link {
            guid: unsafe { one.AdapterName.to_string() }.unwrap_or_default(),
            name: unsafe { one.FriendlyName.to_string() }.unwrap_or_default(),
            card: unsafe { one.Description.to_string() }.unwrap_or_default(),
            index: unsafe { one.Anonymous1.Anonymous.IfIndex },
            wifi: one.IfType == WIFI,
            hardware,
            up: one.OperStatus == IfOperStatusUp,
            speed: one.ReceiveLinkSpeed,
            ..Default::default()
        };
        let mut gateway = one.FirstGatewayAddress;
        while let Some(way) = unsafe { gateway.as_ref() } {
            match unsafe { address(&way.Address) } {
                Some(IpAddr::V4(ip)) => link.gateway = link.gateway.or(Some(ip)),
                Some(IpAddr::V6(_)) => link.v6 = true,
                None => {}
            }
            gateway = way.Next;
        }
        found.push(link);
    }
    Ok(found)
}

/// The connection the internet goes through now.
fn main_link(links: &[Link]) -> Option<&Link> {
    let to = SOCKADDR_IN { sin_family: AF_INET, sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(FAR[0].octets()) } }, ..Default::default() };
    let mut index = 0;
    let known = unsafe { GetBestInterfaceEx((&raw const to).cast(), &mut index) } == 0;
    links.iter().find(|link| known && link.index == index && link.up)
}

// ---------- check of the line ----------

const FAR: [Ipv4Addr; 2] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8)];
const QUIET: Duration = Duration::from_secs(10);
const BUSY: Duration = Duration::from_secs(8);

/// Many pings to one address.
#[derive(Clone, Copy, Debug, Default, Serialize)]
struct Line {
    sent: usize,
    lost: usize,
    typical: u32, // ms, the median
    worst: u32,   // ms, 19 of 20 are not slower
}

impl Line {
    fn new(times: &[Option<u32>]) -> Self {
        let mut back: Vec<u32> = times.iter().flatten().copied().collect();
        back.sort_unstable();
        let at = |part: usize| back.get(back.len() * part / 100).copied().unwrap_or_default();
        Self { sent: times.len(), lost: times.len() - back.len(), typical: at(50), worst: at(95) }
    }

    fn silent(&self) -> bool {
        self.lost == self.sent
    }

    /// A single lost packet says nothing.
    fn loses(&self) -> bool {
        self.lost >= 2 && self.lost * 50 >= self.sent
    }

    fn jumps(&self, ms: u32) -> bool {
        self.worst - self.typical >= ms
    }

    fn percent(&self) -> usize {
        (self.lost * 100 + self.sent / 2) / self.sent.max(1)
    }
}

struct Icmp(HANDLE);

impl Drop for Icmp {
    fn drop(&mut self) {
        let _ = unsafe { IcmpCloseHandle(self.0) };
    }
}

impl Icmp {
    fn ping(&self, to: Ipv4Addr) -> Option<u32> {
        const PATIENCE: u32 = 1000; // ms
        let mut reply = [0u64; 32];
        let count = unsafe { IcmpSendEcho(self.0, u32::from_ne_bytes(to.octets()), b"Pulse".as_ptr().cast(), 5, None, reply.as_mut_ptr().cast(), size_of_val(&reply) as u32, PATIENCE) };
        let reply = unsafe { &*reply.as_ptr().cast::<ICMP_ECHO_REPLY>() };
        (count > 0 && reply.Status == 0).then_some(reply.RoundTripTime)
    }
}

/// Ten pings a second to each address, side by side.
fn watch(targets: &[Ipv4Addr], time: Duration, over: &AtomicBool) -> Res<Vec<Line>> {
    const PACE: Duration = Duration::from_millis(100);
    thread::scope(|scope| {
        let threads: Vec<_> = targets.iter().map(|&to| scope.spawn(move || {
            let icmp = Icmp(unsafe { IcmpCreateFile() }.map_err(|e| e.message())?);
            icmp.ping(to); // the first one also wakes Wi-Fi up
            let (start, mut times) = (Instant::now(), vec![]);
            while start.elapsed() < time && !over.load(SeqCst) {
                let sent = Instant::now();
                times.push(icmp.ping(to));
                thread::sleep(PACE.saturating_sub(sent.elapsed()));
            }
            Ok(Line::new(&times))
        })).collect();
        threads.into_iter().map(|thread| thread.join().unwrap_or_else(|_| Err("внутренняя ошибка".into()))).collect()
    })
}

/// The same while a download fills the line; the speed is in Mbit/s, 0 when nothing came.
fn watch_busy(targets: &[Ipv4Addr]) -> Res<(Vec<Line>, f64)> {
    const URL: &str = "https://speed.cloudflare.com/__down?bytes=25000000"; // more in one request is refused
    const LINES: u32 = 6;
    const MOST: u64 = 500_000_000; // the page names it
    const START: Duration = Duration::from_millis(1500);
    let (bytes, over, running) = (AtomicU64::new(0), AtomicBool::new(false), AtomicU32::new(LINES));
    thread::scope(|scope| {
        for _ in 0..LINES {
            scope.spawn(|| {
                let more = || !over.load(SeqCst) && bytes.load(SeqCst) < MOST;
                while more() && feeds::get(URL, "", Duration::from_secs(5), |part, _| {
                    bytes.fetch_add(part.len() as u64, SeqCst);
                    more()
                }).is_ok() {}
                if running.fetch_sub(1, SeqCst) == 1 {
                    over.store(true, SeqCst); // nothing fills the line any more
                }
            });
        }
        let begun = Instant::now();
        while begun.elapsed() < START && !over.load(SeqCst) {
            thread::sleep(Duration::from_millis(50));
        }
        let (start, before) = (Instant::now(), bytes.load(SeqCst));
        let lines = watch(targets, BUSY, &over);
        let speed = (bytes.load(SeqCst) - before) as f64 * 8e-6 / start.elapsed().as_secs_f64();
        over.store(true, SeqCst);
        Ok((lines?, speed))
    })
}

#[derive(Default)]
struct Report {
    wifi: bool,
    vpn: Option<String>,
    router: Option<Line>, // None: it does not answer
    internet: Line,
    busy: Option<(Option<Line>, Line)>, // the router and the internet while the line is full
    reached: bool,                      // the internet is there, whatever the pings say
}

#[derive(Serialize)]
struct Finding {
    kind: &'static str, // ok, warn, bad
    text: String,
    advice: String,
}

fn findings(r: &Report) -> Vec<Finding> {
    fn add(all: &mut Vec<Finding>, kind: &'static str, text: String, advice: &str) {
        all.push(Finding { kind, text, advice: advice.into() });
    }
    let mut all = vec![];
    if let Some(name) = &r.vpn {
        add(&mut all, "warn", format!("Интернет идёт через «{name}», похоже на VPN: пинг показан вместе с ним."), "Чтобы увидеть саму линию, отключите VPN и проверьте ещё раз.");
    }
    if r.internet.silent() {
        match r.router {
            _ if r.reached => add(&mut all, "warn", "Интернет есть, но на пинг никто не отвечает: он закрыт роутером, провайдером или VPN.".into(), "Измерить потери в такой сети нельзя."),
            Some(_) => add(&mut all, "bad", "До роутера связь есть, а дальше её нет.".into(), "Перезагрузите роутер. Если не поможет, звоните провайдеру."),
            None => add(&mut all, "bad", "Связи нет: не отвечают ни роутер, ни интернет.".into(), if r.wifi { "Проверьте, подключён ли Wi‑Fi." } else { "Проверьте кабель и роутер." }),
        }
        return all;
    }
    let home = if r.wifi { "Сядьте ближе к роутеру, выберите сеть 5 или 6 ГГц, а для игр лучше подключить кабель." } else { "Замените кабель или воткните его в другой порт роутера." };
    let guilty = if r.wifi { "виноват Wi‑Fi" } else { "виноват кабель или роутер" };
    // What already goes wrong on the way to the router is not looked for further on.
    let near = r.router.is_some_and(|line| line.loses() || line.jumps(20));
    match r.router {
        Some(line) if line.loses() => add(&mut all, "bad", format!("Пакеты теряются ещё до роутера, {} %: {guilty}.", line.percent()), home),
        Some(line) if near => add(&mut all, "warn", format!("Пинг скачет ещё до роутера, с {} до {} мс: {guilty}.", line.typical, line.worst), home),
        Some(_) if r.internet.loses() => add(&mut all, "bad", format!("До роутера чисто, а дальше теряется {} % пакетов: виноват провайдер.", r.internet.percent()), "Покажите провайдеру этот результат."),
        Some(_) if r.internet.jumps(30) => add(&mut all, "warn", format!("До роутера ровно, а дальше пинг скачет с {} до {} мс: дело в провайдере.", r.internet.typical, r.internet.worst), "Проверьте ещё раз вечером и днём: если скачет только вечером, у провайдера перегружена линия."),
        None if r.internet.loses() => add(&mut all, "bad", format!("Теряется {} % пакетов. Роутер на пинг не отвечает, поэтому не видно, где именно: дома или у провайдера.", r.internet.percent()), home),
        None if r.internet.jumps(30) => add(&mut all, "warn", format!("Пинг скачет с {} до {} мс. Роутер на пинг не отвечает, поэтому не видно, где именно: дома или у провайдера.", r.internet.typical, r.internet.worst), home),
        _ => {}
    }
    if let Some((router, line)) = r.busy && !line.silent() {
        let grown = |now: Line, before: Line| now.typical.saturating_sub(before.typical);
        let slower = grown(line, r.internet) >= 40;
        if slower || line.percent() >= 5 && !r.internet.loses() {
            let text = if slower { format!("Когда идёт загрузка, пинг растёт с {} до {} мс: канал забит.", r.internet.typical, line.typical) } else { format!("Когда идёт загрузка, теряется {} % пакетов: канал забит.", line.percent()) };
            let wifi = r.wifi && router.zip(r.router).is_some_and(|(now, before)| grown(now, before) >= 30);
            add(&mut all, "warn", text, if wifi { "Не справляется уже Wi‑Fi: поможет кабель. Во время игры ставьте загрузки на паузу." } else { "Во время игры ставьте загрузки на паузу или ограничьте им скорость. В роутере поможет функция SQM или QoS." });
        }
    }
    if all.is_empty() {
        add(&mut all, "ok", "Связь ровная: потерь и скачков нет.".into(), "");
    }
    if let Some(line) = r.router && !near {
        add(&mut all, "ok", format!("Из {} мс пинга до роутера уходит {}. Остальное — дорога у провайдера и дальше, настройками Windows её не сократить.", r.internet.typical, line.typical), "");
    }
    all
}

/// Up to 20 seconds; `step` tells the page what goes on.
pub fn check(load: bool, step: &dyn Fn(&'static str)) -> Res<Value> {
    let links = links()?;
    let link = main_link(&links).ok_or("Нет подключения к интернету: проверьте кабель или Wi‑Fi.")?;
    let home = links.iter().find(|link| link.hardware && link.up && link.gateway.is_some()).filter(|_| link.vpn()).unwrap_or(link);
    let targets: Vec<Ipv4Addr> = FAR.into_iter().chain(home.gateway).collect();
    step("Проверяю в покое…");
    let quiet = watch(&targets, QUIET, &AtomicBool::new(false))?;
    // One of the two may be slow or silent by itself: the better one speaks for the line.
    let best = (0..FAR.len()).min_by_key(|&i| (quiet[i].lost, quiet[i].typical)).unwrap_or_default();
    let router = quiet.get(FAR.len()).copied().filter(|line| !line.silent());
    let mut report = Report { wifi: home.wifi, vpn: link.vpn().then(|| link.name.clone()), router, internet: quiet[best], ..Default::default() };
    if report.internet.silent() {
        report.reached = TcpStream::connect_timeout(&SocketAddr::from((FAR[0], 443)), Duration::from_secs(2)).is_ok();
    }
    let (mut speed, mut note) = (0.0, "");
    if load && !report.internet.silent() {
        step("Проверяю под загрузкой…");
        let (lines, reached) = watch_busy(&targets)?;
        // Too little came to call the line full, or it was over too soon.
        if reached >= 1.0 && lines[best].sent >= 10 {
            speed = reached;
            report.busy = Some((router.and(lines.get(FAR.len()).copied()), lines[best]));
        } else {
            note = "Заполнить канал не удалось: сервер Cloudflare не отдал файл. Показан только пинг в покое.";
        }
    }
    Ok(json!({ "router": report.router, "internet": report.internet, "busyRouter": report.busy.and_then(|busy| busy.0), "busyInternet": report.busy.map(|busy| busy.1),
        "speed": speed, "findings": findings(&report), "note": note }))
}

// ---------- DNS ----------

struct Provider {
    id: &'static str,
    name: &'static str,
    note: &'static str,
    v4: &'static str,
    v6: &'static str,
}

const PROVIDERS: [Provider; 4] = [
    Provider { id: "cloudflare", name: "Cloudflare", note: "Не хранит, кто что открывал.", v4: "1.1.1.1,1.0.0.1", v6: "2606:4700:4700::1111,2606:4700:4700::1001" },
    Provider { id: "google", name: "Google", note: "", v4: "8.8.8.8,8.8.4.4", v6: "2001:4860:4860::8888,2001:4860:4860::8844" },
    Provider { id: "quad9", name: "Quad9", note: "Не открывает известные опасные сайты.", v4: "9.9.9.9,149.112.112.112", v6: "2620:fe::fe,2620:fe::9" },
    Provider { id: "yandex", name: "Яндекс", note: "", v4: "77.88.8.8,77.88.8.1", v6: "2a02:6b8::feed:0ff,2a02:6b8:0:1::feed:0ff" },
];

/// As the registry holds them, "" when the network itself names the servers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Servers {
    v4: String,
    v6: String,
}

/// What a connection had before Pulse.
pub type Kept = BTreeMap<String, Servers>;

fn addresses(text: &str) -> Vec<IpAddr> {
    text.split([',', ' ']).filter_map(|one| one.parse().ok()).collect()
}

fn same(a: &str, b: &str) -> bool {
    let sorted = |text| {
        let mut list = addresses(text);
        list.sort_unstable();
        list
    };
    sorted(a) == sorted(b)
}

fn read(version: usize, guid: &str, name: &str) -> String {
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(format!(r"{}\{guid}", INTERFACES[version])).and_then(|key| key.get_value(name)).unwrap_or_default()
}

fn servers(guid: &str) -> Servers {
    Servers { v4: read(0, guid, "NameServer"), v6: read(1, guid, "NameServer") }
}

/// DNS over HTTPS, switched on in «Параметры» for the servers of now.
fn encrypted(guid: &str) -> bool {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    ["DohInterfaceSettings", "DohProfileSettings"].iter().flat_map(|scope| ["Doh", "Doh6"].map(|kind| format!(r"SYSTEM\CurrentControlSet\Services\Dnscache\InterfaceSpecificParameters\{guid}\{scope}\{kind}")))
        .any(|path| root.open_subkey(path).is_ok_and(|key| key.enum_keys().next().is_some()))
}

/// Why Pulse leaves the DNS of this connection alone.
fn locked(link: &Link) -> Option<String> {
    if link.vpn() {
        Some(format!("Интернет сейчас идёт через «{}», похоже на VPN: DNS задаёт он. Отключите его, чтобы сменить DNS.", link.name))
    } else if (0..2).any(|version| !read(version, &link.guid, "ProfileNameServer").is_empty()) {
        Some("DNS задан для самой этой сети в «Параметрах» Windows («Сеть и Интернет», свойства сети). Верните там «Автоматически (DHCP)», и Pulse сможет его менять.".into())
    } else {
        None
    }
}

/// One question for the address of a site.
fn question(id: u16, name: &str) -> Vec<u8> {
    let mut packet = id.to_be_bytes().to_vec();
    packet.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for part in name.split('.') {
        packet.push(part.len() as u8);
        packet.extend(part.bytes());
    }
    packet.extend([0, 0, 1, 0, 1]);
    packet
}

/// An answer to this question, without an error and with an address.
fn answers(packet: &[u8], id: u16) -> bool {
    packet.len() > 12 && packet[..2] == id.to_be_bytes() && packet[2] & 0x80 != 0 && packet[3] & 0x0F == 0 && packet[6..8] != [0, 0]
}

/// ms, the median of 16 questions. None: this server does not work here.
fn speed(server: IpAddr) -> Option<f64> {
    const SITES: [&str; 8] = ["google.com", "youtube.com", "github.com", "wikipedia.org", "microsoft.com", "cloudflare.com", "steampowered.com", "discord.com"];
    let socket = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    socket.connect((server, 53)).ok()?;
    socket.set_read_timeout(Some(Duration::from_millis(800))).ok()?;
    let (mut times, mut failed) = (vec![], 0);
    for (id, site) in (1u16..).zip(SITES.iter().chain(&SITES)) {
        let (start, mut packet) = (Instant::now(), [0; 1500]);
        let sent = socket.send(&question(id, site)).is_ok();
        // A late answer to an earlier question may come first.
        let answered = sent && loop {
            match socket.recv(&mut packet) {
                Ok(size) if packet[..2] != id.to_be_bytes() && size > 2 && start.elapsed() < Duration::from_secs(1) => {}
                Ok(size) => break answers(&packet[..size], id),
                Err(_) => break false,
            }
        };
        if answered {
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        } else {
            failed += 1;
            if failed == 3 {
                return None;
            }
        }
    }
    times.sort_by(f64::total_cmp);
    times.get(times.len() / 2).copied()
}

/// The first server is the one Windows asks, the next ones only when it is silent.
fn fastest(servers: &[IpAddr]) -> Option<f64> {
    servers.iter().take(2).find_map(|&server| speed(server))
}

struct Choice {
    id: &'static str,
    name: &'static str,
    note: &'static str,
    servers: Vec<IpAddr>,
}

/// The servers to choose from and the one in use.
fn choices(now: &Servers, given: &str) -> (Vec<Choice>, &'static str) {
    let current = if now.v4.is_empty() && now.v6.is_empty() { "auto" } else { PROVIDERS.iter().find(|one| same(one.v4, &now.v4)).map_or("own", |one| one.id) };
    let mut all = vec![];
    if !given.is_empty() {
        all.push(Choice { id: "auto", name: "Автоматически", note: "От роутера или провайдера.", servers: addresses(given) });
    }
    if current == "own" {
        all.push(Choice { id: "own", name: "Свой", note: "Настроен не в Pulse.", servers: addresses(&format!("{},{}", now.v4, now.v6)) });
    }
    all.extend(PROVIDERS.iter().map(|one| Choice { id: one.id, name: one.name, note: one.note, servers: addresses(one.v4) }));
    (all, current)
}

fn dns(link: &Link, measure: bool, kept: &Kept) -> Value {
    let now = servers(&link.guid);
    let (all, current) = choices(&now, &read(0, &link.guid, "DhcpNameServer"));
    let times: Vec<Option<f64>> = if measure {
        thread::scope(|scope| all.iter().map(|one| scope.spawn(|| fastest(&one.servers))).collect::<Vec<_>>().into_iter().map(|thread| thread.join().ok().flatten()).collect())
    } else {
        vec![None; all.len()]
    };
    let rows: Vec<Value> = all.iter().zip(times).map(|(one, ms)| json!({ "id": one.id, "name": one.name, "note": one.note, "servers": one.servers, "ms": ms })).collect();
    let before = kept.get(&link.guid).filter(|before| **before != now)
        .map(|before| if before.v4.is_empty() && before.v6.is_empty() { "автоматически".into() } else { addresses(&format!("{},{}", before.v4, before.v6)).iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", ") });
    json!({ "link": link.name, "rows": rows, "current": current, "before": before, "locked": locked(link), "encrypted": encrypted(&link.guid) })
}

/// What was there before Pulse is on the disk before the first write. A half that took is taken back.
fn change(guid: &str, now: &Servers, next: &Servers, kept: &mut Kept, save: &dyn Fn(&Kept) -> Res<()>, write: &dyn Fn(&Servers) -> Res<()>) -> Res<()> {
    if !kept.contains_key(guid) {
        kept.insert(guid.into(), now.clone());
        save(kept)?;
    }
    let refused = match write(next) {
        Ok(()) => None,
        Err(e) if write(now).is_ok() => Some(format!("DNS остался прежним. {e}")),
        Err(e) => return Err(format!("{e} Вернуть прежний DNS тоже не вышло: проверьте его в «Параметрах» Windows.")),
    };
    // Back where it was before Pulse: nothing to keep.
    if kept.get(guid) == Some(if refused.is_some() { now } else { next }) {
        kept.remove(guid);
        save(kept)?;
    }
    refused.map_or(Ok(()), Err)
}

/// Writes only what differs and reads it back.
fn write(guid: &str, next: &Servers) -> Res<()> {
    let id = GUID::from(guid.trim_matches(['{', '}']));
    let now = servers(guid);
    for (version, (now, next)) in [(&now.v4, &next.v4), (&now.v6, &next.v6)].into_iter().enumerate() {
        if same(now, next) && now.is_empty() == next.is_empty() {
            continue;
        }
        let text = HSTRING::from(next);
        // Never written to: the function takes a pointer to a constant.
        let list = if text.is_empty() { windows::core::w!("").as_ptr() } else { text.as_ptr() };
        let settings = DNS_INTERFACE_SETTINGS {
            Version: DNS_INTERFACE_SETTINGS_VERSION1,
            Flags: (DNS_SETTING_NAMESERVER | if version == 1 { DNS_SETTING_IPV6 } else { 0 }).into(),
            NameServer: PWSTR(list.cast_mut()),
            ..Default::default()
        };
        unsafe { SetInterfaceDnsSettings(id, &settings) }.ok().map_err(|e| format!("Windows не приняла DNS: {}.", e.message().trim_end_matches('.')))?;
        if !same(&read(version, guid, "NameServer"), next) {
            return Err("Windows не сохранила DNS: его может задавать другая программа или политика.".into());
        }
    }
    Ok(())
}

/// `id`: of a choice, None for what was before Pulse.
pub fn choose(id: Option<&str>, kept: &mut Kept, save: &dyn Fn(&Kept) -> Res<()>) -> Res<()> {
    let links = links()?;
    let link = main_link(&links).ok_or("Нет подключения к интернету.")?;
    if let Some(reason) = locked(link) {
        return Err(reason);
    }
    let now = servers(&link.guid);
    let next = match id {
        None => kept.get(&link.guid).cloned().ok_or("Прежний DNS этого подключения Pulse не менял.")?,
        Some(id) => {
            let (all, _) = choices(&now, &read(0, &link.guid, "DhcpNameServer"));
            let chosen = all.iter().find(|one| one.id == id && id != "own").ok_or("Обновите список DNS.")?;
            // Never leave the PC without the internet.
            fastest(&chosen.servers).ok_or_else(|| format!("{} в этой сети не отвечает. DNS остался прежним.", chosen.name))?;
            PROVIDERS.iter().find(|one| one.id == id).map(|one| Servers { v4: one.v4.into(), v6: if link.v6 { one.v6.into() } else { now.v6.clone() } }).unwrap_or_default()
        }
    };
    change(&link.guid, &now, &next, kept, save, &|servers| write(&link.guid, servers))
}

// ---------- cards ----------

/// The key of the driver of a card, and what it calls on: only when the driver itself offers the switch.
fn driver(guid: &str, access: u32) -> Option<(RegKey, String)> {
    let class = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(CARDS).ok()?;
    let key = class.enum_keys().flatten()
        .find(|name| class.open_subkey(name).and_then(|key| key.get_value::<String, _>("NetCfgInstanceId")).is_ok_and(|own| own.eq_ignore_ascii_case(guid)))?;
    let key = class.open_subkey_with_flags(key, access).ok()?;
    let offer = key.open_subkey(format!(r"Ndi\Params\{SAVING}")).ok()?;
    let values = offer.open_subkey("Enum").ok()?;
    let offers = |value: &str| values.get_value::<String, _>(value).is_ok();
    let on = offer.get_value::<String, _>("default").ok().filter(|value| value != "0" && offers(value)).or_else(|| offers("1").then(|| "1".into()))?;
    offers("0").then_some((key, on))
}

/// None: the card has no such switch.
fn saving(guid: &str) -> Option<bool> {
    let (key, on) = driver(guid, KEY_READ)?;
    Some(key.get_value::<String, _>(SAVING).unwrap_or(on) != "0")
}

pub fn set_saving(guid: &str, on: bool) -> Res<()> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let links = links()?;
    let link = links.iter().find(|link| link.hardware && link.guid == guid).ok_or("Обновите список сетевых карт.")?;
    let (key, value) = driver(&link.guid, KEY_READ | KEY_SET_VALUE).ok_or("Драйвер этой карты не даёт менять энергосбережение.")?;
    key.set_value(SAVING, &if on { value } else { "0".to_string() }).map_err(|e| format!("Настройка не записалась: {e}"))?;
    // The driver reads it only when it starts.
    let started = key.get_value::<String, _>("DeviceInstanceID").is_ok_and(|device| std::process::Command::new(format!(r"{}\pnputil.exe", system_directory()))
        .args(["/restart-device", &device]).creation_flags(NO_WINDOW).output().is_ok_and(|output| output.status.success()));
    if started { Ok(()) } else { Err("Настройка записана, но карта не перезапустилась: перезагрузите компьютер.".into()) }
}

/// `measure`: ask the DNS servers too, it takes a few seconds.
pub fn state(measure: bool, kept: &Kept) -> Res<Value> {
    let links = links()?;
    let main = main_link(&links);
    let cards: Vec<Value> = links.iter().filter(|link| link.hardware).map(|link| json!({ "id": link.guid, "name": link.name, "card": link.card, "wifi": link.wifi, "up": link.up,
        "speed": if link.up { link.speed / 1_000_000 } else { 0 }, "main": main.is_some_and(|main| main.index == link.index), "saving": if link.wifi { None } else { saving(&link.guid) } })).collect();
    Ok(json!({ "cards": cards, "dns": main.map(|link| dns(link, measure, kept)), "ready": measure }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn line(lost: usize, typical: u32, worst: u32) -> Line {
        Line { sent: 100, lost, typical, worst }
    }

    #[test]
    fn a_line_is_told_by_its_median() {
        let mut times = vec![Some(10); 90];
        times.extend([Some(200); 8]);
        times.extend([None; 2]);
        let line = Line::new(&times);
        assert_eq!((line.sent, line.lost, line.typical, line.worst, line.percent()), (100, 2, 10, 200, 2));
        assert!(line.loses() && line.jumps(20) && !line.silent());
        assert!(!Line::new(&[Some(1), None]).loses(), "one lost packet says nothing");
        assert!(Line::new(&[None, None]).silent());
        assert!(!Line { sent: 200, lost: 3, ..Default::default() }.loses());
    }

    #[test]
    fn the_guilty_one_is_named() {
        let told = |report: Report| findings(&report).iter().map(|one| format!("{}: {} {}", one.kind, one.text, one.advice)).collect::<Vec<_>>().join("\n");
        let good = || Report { wifi: true, router: Some(line(0, 2, 5)), internet: line(1, 60, 70), ..Default::default() };
        for (report, has, not) in [
            (good(), "ok: Связь ровная", "warn"),
            (good(), "до роутера уходит 2.", "bad"),
            (Report { router: Some(line(5, 2, 5)), internet: line(6, 60, 70), ..good() }, "5 %: виноват Wi‑Fi", "провайдер."),
            (Report { wifi: false, router: Some(line(5, 2, 5)), ..good() }, "виноват кабель или роутер", "Wi‑Fi"),
            (Report { router: Some(line(0, 2, 40)), internet: line(0, 60, 100), ..good() }, "с 2 до 40 мс: виноват Wi‑Fi", "дело в провайдере"),
            (Report { internet: line(7, 60, 70), ..good() }, "7 % пакетов: виноват провайдер", "виноват Wi‑Fi"),
            (Report { internet: line(0, 60, 95), ..good() }, "с 60 до 95 мс: дело в провайдере", "ровная"),
            (Report { router: None, internet: line(7, 60, 70), ..good() }, "не видно, где именно", "виноват"),
            (Report { busy: Some((Some(line(0, 3, 9)), line(0, 180, 300))), ..good() }, "с 60 до 180 мс: канал забит. Во время игры", "кабель"),
            (Report { busy: Some((Some(line(0, 90, 200)), line(0, 180, 300))), ..good() }, "Не справляется уже Wi‑Fi", "SQM"),
            (Report { busy: Some((None, line(9, 62, 70))), ..good() }, "теряется 9 % пакетов: канал забит", "ровная"),
            (Report { busy: Some((None, line(0, 70, 90))), ..good() }, "ok: Связь ровная", "забит"),
            (Report { internet: line(100, 0, 0), ..good() }, "bad: До роутера связь есть", "ok"),
            (Report { internet: line(100, 0, 0), reached: true, ..good() }, "на пинг никто не отвечает", "bad"),
            (Report { router: None, internet: line(100, 0, 0), ..good() }, "bad: Связи нет", "роутера связь"),
            (Report { vpn: Some("Work".into()), ..good() }, "через «Work»", "bad"),
        ] {
            let text = told(report);
            assert!(text.contains(has) && !text.contains(not), "{has} / {not}\n{text}");
        }
    }

    #[test]
    fn servers_are_recognized() {
        let on = |v4: &str, v6: &str, given: &str| {
            let (all, current) = choices(&Servers { v4: v4.into(), v6: v6.into() }, given);
            (all.iter().map(|one| one.id).collect::<Vec<_>>().join(" "), current)
        };
        let all = "cloudflare google quad9 yandex";
        assert_eq!(on("", "", "192.168.1.1 192.168.1.2"), (format!("auto {all}"), "auto"));
        assert_eq!(on("1.0.0.1 1.1.1.1", "", "192.168.1.1"), (format!("auto {all}"), "cloudflare"));
        assert_eq!(on("9.9.9.9,192.168.1.1", "", "192.168.1.1"), (format!("auto own {all}"), "own"));
        // A static address: nobody gives a server, so there is nothing to go back to.
        assert_eq!(on("192.168.1.1", "", ""), (format!("own {all}"), "own"));
        for one in &PROVIDERS {
            assert!(addresses(one.v4).len() == 2 && addresses(one.v4).iter().all(IpAddr::is_ipv4) && addresses(one.v6).len() == 2 && addresses(one.v6).iter().all(IpAddr::is_ipv6), "{}", one.id);
        }
    }

    #[test]
    fn a_question_and_its_answer() {
        let mut packet = question(0x1234, "a.bc");
        assert_eq!(packet, [0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, b'a', 2, b'b', b'c', 0, 0, 1, 0, 1]);
        assert!(!answers(&packet, 0x1234), "a question is no answer");
        (packet[2], packet[3], packet[7]) = (0x81, 0x80, 1);
        assert!(answers(&packet, 0x1234) && !answers(&packet, 0x1235) && !answers(&packet[..12], 0x1234));
        packet[3] = 0x83; // no such name
        assert!(!answers(&packet, 0x1234));
    }

    #[test]
    fn the_dns_of_before_comes_back() {
        let set = |v4: &str| Servers { v4: v4.into(), v6: String::new() };
        let (disk, windows) = (RefCell::new(Kept::new()), RefCell::new(set("10.0.0.1")));
        let save = |kept: &Kept| {
            *disk.borrow_mut() = kept.clone();
            Ok(())
        };
        let write = |next: &Servers| {
            assert_eq!(disk.borrow()["{a}"], set("10.0.0.1"), "on the disk before the write");
            *windows.borrow_mut() = next.clone();
            Ok(())
        };
        let mut kept = Kept::new();
        change("{a}", &set("10.0.0.1"), &set("1.1.1.1"), &mut kept, &save, &write).unwrap();
        // The second change keeps the first value.
        change("{a}", &set("1.1.1.1"), &set("8.8.8.8"), &mut kept, &save, &write).unwrap();
        assert_eq!((windows.borrow().clone(), kept["{a}"].clone()), (set("8.8.8.8"), set("10.0.0.1")));
        let before = kept["{a}"].clone();
        change("{a}", &set("8.8.8.8"), &before, &mut kept, &save, &write).unwrap();
        assert!(*windows.borrow() == set("10.0.0.1") && disk.borrow().is_empty());
        // Without a copy nothing is written.
        let never = |_: &Servers| -> Res<()> { panic!("written") };
        assert!(change("{a}", &set("10.0.0.1"), &set("1.1.1.1"), &mut Kept::new(), &|_| Err("полный диск".into()), &never).is_err());
        // Refused: the old servers are written again.
        let refused = |next: &Servers| if *next == set("1.1.1.1") { Err("нет.".to_string()) } else { write(next) };
        *windows.borrow_mut() = set("half");
        assert!(change("{a}", &set("10.0.0.1"), &set("1.1.1.1"), &mut kept, &save, &refused).unwrap_err().contains("остался прежним"));
        assert_eq!(*windows.borrow(), set("10.0.0.1"));
        assert!(kept.is_empty() && disk.borrow().is_empty(), "a refusal leaves no copy that grows old");
    }

    /// Only reads. --nocapture shows this PC.
    #[test]
    #[ignore = "needs the network"]
    fn the_real_network() {
        println!("{:#}", state(true, &Kept::new()).unwrap());
    }

    /// Downloads up to 500 MB.
    #[test]
    #[ignore = "needs the network"]
    fn the_real_line() {
        let start = Instant::now();
        println!("{:#}\n{:?}", check(true, &|text| println!("{text}")).unwrap(), start.elapsed());
    }
}
