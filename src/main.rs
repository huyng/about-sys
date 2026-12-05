use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;

// libc is a Unix-only dep (see Cargo.toml); only referenced inside #[cfg(unix)] blocks.
#[cfg(unix)]
use libc;

const LINE_WIDTH: usize = 70;

/// Indent used by the multi-line tables (disks, IP addresses). Four spaces rather
/// than a tab: a tab renders to the terminal's next tab stop (usually 8 columns),
/// so spaces are the only way to guarantee the indent stays this narrow.
const TABLE_INDENT: &str = "    ";

/// Columns the table indent occupies, used when budgeting line width.
const TABLE_INDENT_WIDTH: usize = 4;

struct SystemInfo {
    os_name:       String,
    os_version:    String,
    distribution:  String,
    arch:          String,
    // endianness:    &'static str,
    cpu_cores:     usize,
    cpu_name:      String,
    cpu_speed_mhz: f64,
    ram:           u64,
    ram_type:      String,
    hostname:      String,
    is_termux:     bool,
    is_jailbroken: bool,
    ip_addresses:  Vec<String>,
    disks:         Vec<DiskUsage>,
    gpu_names:     Vec<String>,
}

fn main() {
    // Reading process arguments belongs here; everything below takes the choice as a value.
    let format = match parse_args(std::env::args().skip(1)) {
        Ok(format) => format,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let info = get_system_info();
    print_system_info(&info, format);
}

/// How the collected information should be written to stdout.
enum OutputFormat {
    /// The aligned, human-readable block.
    Text,
    /// Machine-readable JSON.
    Json,
}

/// Turns command line arguments into an output format.
///
/// Args:
///     args: The arguments after the program name, in the order given.
///
/// Returns:
///     The requested format, defaulting to Text when no flag is passed.
///
/// Raises:
///     Nothing; an unusable argument comes back as the Err string to print.
fn parse_args<I>(args: I) -> Result<OutputFormat, String>
where
    I: IntoIterator<Item = String>,
{
    let mut format = OutputFormat::Text;
    for arg in args {
        match arg.as_str() {
            "--json" => format = OutputFormat::Json,
            other => return Err(format!("unknown argument: {other}\nusage: about [--json]")),
        }
    }
    Ok(format)
}

fn get_system_info() -> SystemInfo {
    let mut info = SystemInfo {
        os_name:       std::env::consts::OS.to_string(),
        arch:          normalize_arch(std::env::consts::ARCH),
        cpu_cores:     std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        // endianness:    get_endianness(),
        hostname:      get_hostname(),
        os_version:    String::new(),
        distribution:  String::new(),
        cpu_speed_mhz: 0.0,
        cpu_name:      String::new(),
        ram:           0,
        ram_type:      String::new(),
        is_termux:     false,
        is_jailbroken: false,
        ip_addresses:  Vec::new(),
        disks:         Vec::new(),
        gpu_names:     Vec::new(),
    };

    // Runtime OS dispatch — every branch is compiled on every platform.
    // #[cfg] only appears deeper, at actual syscall boundaries.
    match info.os_name.as_str() {
        "linux"   => detect_linux_info(&mut info),
        "macos"   => detect_macos_info(&mut info),
        "windows" => detect_windows_info(&mut info),
        "android" => detect_android_info(&mut info),
        "ios"     => detect_ios_info(&mut info),
        _         => {}
    }

    info.ip_addresses  = get_ip_addresses();
    info.gpu_names     = detect_gpu_names();
    info.cpu_speed_mhz = detect_cpu_speed();
    info.cpu_name      = detect_cpu_name();
    info.ram           = detect_ram();
    info.ram_type      = detect_ram_type();
    info.disks         = detect_disks();
    info
}

fn normalize_arch(arch: &str) -> String {
    match arch {
        "x86_64"  => "amd64",
        "aarch64" => "arm64",
        "x86"     => "i386",
        "arm"     => "arm",
        other     => other,
    }
    .to_string()
}

// Runtime byte-order check — no compile-time flags needed.
// fn get_endianness() -> &'static str {
//     let x: u32 = 0x01020304;
//     if x.to_ne_bytes()[0] == 0x04 { "Little Endian" } else { "Big Endian" }
// }

// #[cfg] is confined to the syscall sites inside this function; the function itself
// always exists and always returns a String on every platform.
fn get_hostname() -> String {
    #[cfg(unix)]
    unsafe {
        let mut buf = [0u8; 256];
        if libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) == 0 {
            return CStr::from_ptr(buf.as_ptr() as *const libc::c_char).to_string_lossy().into_owned();
        }
    }
    #[cfg(target_os = "windows")]
    unsafe {
        extern "system" {
            fn GetComputerNameA(buf: *mut i8, size: *mut u32) -> i32;
        }
        let mut buf  = [0i8; 256];
        let mut size = 256u32;
        if GetComputerNameA(buf.as_mut_ptr(), &mut size) != 0 {
            return CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned();
        }
    }
    String::from("unknown")
}

// --- IP Addresses ---

// Returns addresses formatted as "interface=ip", IPv4 first then IPv6.
// Skips loopback, link-local, and APIPA (169.254.x.x) addresses.
fn get_ip_addresses() -> Vec<String> {
    let mut ipv4 = Vec::new();
    let mut ipv6 = Vec::new();
    match std::env::consts::OS {
        "linux" | "macos" | "android" | "ios" => get_ip_addresses_posix(&mut ipv4, &mut ipv6),
        "windows"                              => get_ip_addresses_windows(&mut ipv4, &mut ipv6),
        _                                      => {}
    }
    ipv4.extend(ipv6);
    ipv4
}

fn get_ip_addresses_posix(ipv4: &mut Vec<String>, ipv6: &mut Vec<String>) {
    // getifaddrs/inet_ntop are POSIX — confined to a #[cfg(unix)] block so
    // this function still compiles (and returns nothing) on Windows.
    #[cfg(unix)]
    unsafe {
        use std::net::{Ipv4Addr, Ipv6Addr};

        let mut addr_list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut addr_list) != 0 {
            return;
        }
        let mut entry = addr_list;
        while !entry.is_null() {
            let e = &*entry;
            if !e.ifa_addr.is_null() {
                let sock_addr = &*e.ifa_addr;
                let iface     = CStr::from_ptr(e.ifa_name).to_string_lossy();

                // libc::sockaddr.sa_family is u8 on macOS and u16 on Linux;
                // libc abstracts this — comparing to AF_* works on both.
                let family = sock_addr.sa_family as i32;
                if family == libc::AF_INET {
                    let sin = &*(e.ifa_addr as *const libc::sockaddr_in);
                    // s_addr is network byte order; from_be → host order for Ipv4Addr.
                    let ip     = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    let ip_str = ip.to_string();
                    // skip loopback and APIPA (169.254.x.x, assigned when DHCP fails)
                    if !ip_str.starts_with("127.") && !ip_str.starts_with("169.254.") {
                        ipv4.push(format!("{}={}", iface, ip_str));
                    }
                } else if family == libc::AF_INET6 {
                    let sin6   = &*(e.ifa_addr as *const libc::sockaddr_in6);
                    // s6_addr is [u8; 16] in network order — Ipv6Addr::from takes it directly.
                    let ip     = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                    let ip_str = ip.to_string();
                    // skip loopback (::1) and link-local (fe80::)
                    if ip_str != "::1" && !ip_str.starts_with("fe80:") {
                        ipv6.push(format!("{}={}", iface, ip_str));
                    }
                }
            }
            entry = (*entry).ifa_next;
        }
        libc::freeifaddrs(addr_list);
    }
}

fn get_ip_addresses_windows(_ipv4: &mut Vec<String>, _ipv6: &mut Vec<String>) {
    // GetAdaptersAddresses is Windows-only — confined inside #[cfg(windows)].
    #[cfg(target_os = "windows")]
    unsafe {
        // Minimal repr(C) structs matching the first fields of the Windows IP helper structs.
        // The union at the start of each adapter struct is 8 bytes (ULONGLONG Alignment).
        // Rename shadowed params inside cfg block to use the real names.
        let (ipv4, ipv6) = (_ipv4, _ipv6);
        #[repr(C)]
        struct SocketAddress { lp_sockaddr: *mut u8, sockaddr_length: i32 }
        #[repr(C)]
        struct IpAdapterUnicastAddress {
            _alignment: u64,
            next:       *mut IpAdapterUnicastAddress,
            address:    SocketAddress,
        }
        #[repr(C)]
        struct IpAdapterAddresses {
            _alignment:            u64,
            next:                  *mut IpAdapterAddresses,
            adapter_name:          *mut i8,
            first_unicast_address: *mut IpAdapterUnicastAddress,
        }
        extern "system" {
            fn GetAdaptersAddresses(family: u32, flags: u32, reserved: *mut core::ffi::c_void,
                adapter_addresses: *mut IpAdapterAddresses, size_pointer: *mut u32) -> u32;
            fn inet_ntop(af: i32, src: *const core::ffi::c_void, dst: *mut i8, size: u32) -> *const i8;
        }
        const AF_INET:  i32 = 2;
        const AF_INET6: i32 = 23;

        let mut buf_size: u32 = 15000;
        let mut raw_buf = vec![0u8; buf_size as usize];
        let status = GetAdaptersAddresses(0, 0, std::ptr::null_mut(),
            raw_buf.as_mut_ptr() as *mut IpAdapterAddresses, &mut buf_size);
        if status != 0 { return; }

        let mut adapter = raw_buf.as_ptr() as *const IpAdapterAddresses;
        while !adapter.is_null() {
            let iface   = CStr::from_ptr((*adapter).adapter_name).to_string_lossy();
            let mut uni = (*adapter).first_unicast_address;
            while !uni.is_null() {
                let sa_ptr = (*uni).address.lp_sockaddr;
                let family = *(sa_ptr as *const i16) as i32;
                let mut buf = [0i8; 46];
                if family == AF_INET {
                    let src = sa_ptr.add(4) as *const core::ffi::c_void; // sin_addr at offset 4
                    if !inet_ntop(AF_INET, src, buf.as_mut_ptr(), 46).is_null() {
                        let ip = CStr::from_ptr(buf.as_ptr()).to_string_lossy();
                        if !ip.starts_with("127.") && !ip.starts_with("169.254.") {
                            ipv4.push(format!("{}={}", iface, ip));
                        }
                    }
                } else if family == AF_INET6 {
                    let src = sa_ptr.add(8) as *const core::ffi::c_void; // sin6_addr at offset 8
                    if !inet_ntop(AF_INET6, src, buf.as_mut_ptr(), 46).is_null() {
                        let ip = CStr::from_ptr(buf.as_ptr()).to_string_lossy();
                        if ip != "::1" && !ip.starts_with("fe80:") {
                            ipv6.push(format!("{}={}", iface, ip));
                        }
                    }
                }
                uni = (*uni).next;
            }
            adapter = (*adapter).next;
        }
    }
}

// --- Linux ---

fn detect_linux_info(info: &mut SystemInfo) {
    // Kernel version lives in /proc/version — a plain file read, no libc needed.
    if let Ok(content) = fs::read_to_string("/proc/version") {
        if let Some(rest) = content.strip_prefix("Linux version ") {
            info.os_version = rest.split_whitespace().next().unwrap_or("").to_string();
        }
    }
    info.distribution = detect_linux_distribution();
}

fn detect_linux_distribution() -> String {
    if let Some(d) = parse_os_release()  { return d; }
    if let Some(d) = parse_lsb_release() { return d; }

    let distro_files = [
        ("/etc/redhat-release", "Red Hat Enterprise Linux"),
        ("/etc/centos-release",  "CentOS"),
        ("/etc/fedora-release",  "Fedora"),
        ("/etc/debian_version",  "Debian"),
        ("/etc/arch-release",    "Arch Linux"),
        ("/etc/gentoo-release",  "Gentoo"),
        ("/etc/SuSE-release",    "openSUSE"),
        ("/etc/alpine-release",  "Alpine Linux"),
    ];
    for (path, name) in &distro_files {
        if let Ok(content) = fs::read_to_string(path) {
            if *name == "Arch Linux" { return "Arch Linux (Rolling Release)".to_string(); }
            if *name == "Debian" {
                let ver = content.lines().next().unwrap_or("").trim();
                return if ver.is_empty() { "Debian".to_string() } else { format!("Debian {}", ver) };
            }
            let version = parse_simple_release(&content);
            return if version.is_empty() { name.to_string() } else { format!("{} {}", name, version) };
        }
    }
    "Linux".to_string()
}

fn parse_os_release() -> Option<String> {
    let content     = fs::read_to_string("/etc/os-release").ok()?;
    let mut pretty  = String::new();
    let mut name    = String::new();
    let mut version = String::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        if let Some(idx) = line.find('=') {
            let key   = &line[..idx];
            let value = line[idx + 1..].trim_matches(|c| c == '"' || c == '\'');
            match key {
                "PRETTY_NAME" => pretty  = value.to_string(),
                "NAME"        => name    = value.to_string(),
                "VERSION_ID"  => if version.is_empty() { version = value.to_string() },
                "VERSION"     => if version.is_empty() { version = value.to_string() },
                _             => {}
            }
        }
    }
    if !pretty.is_empty()                          { return Some(pretty); }
    if !name.is_empty() && !version.is_empty()     { return Some(format!("{} {}", name, version)); }
    if !name.is_empty()                            { return Some(name); }
    None
}

fn parse_lsb_release() -> Option<String> {
    let content     = fs::read_to_string("/etc/lsb-release").ok()?;
    let mut distro  = String::new();
    let mut release = String::new();
    for line in content.lines() {
        if let Some(v) = line.strip_prefix("DISTRIB_ID=") {
            distro = v.trim_matches(|c| c == '"' || c == '\'').to_string();
        } else if let Some(v) = line.strip_prefix("DISTRIB_RELEASE=") {
            release = v.trim_matches(|c| c == '"' || c == '\'').to_string();
        }
    }
    if !distro.is_empty() && !release.is_empty() { return Some(format!("{} {}", distro, release)); }
    if !distro.is_empty()                         { return Some(distro); }
    None
}

fn parse_simple_release(content: &str) -> String {
    let line = content.lines().next().unwrap_or("").trim();
    // Extract version number after 'release '
    if let Some(idx) = line.find("release ") {
        let rest = &line[idx + 8..];
        if let Some(end) = rest.find(|c| c == ' ' || c == '(' || c == '\t') {
            return rest[..end].to_string();
        }
        return rest.to_string();
    }
    line.to_string()
}

// --- macOS ---

fn detect_macos_info(info: &mut SystemInfo) {
    if let Ok(content) =
        fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
    {
        info.os_version   = extract_plist_value(&content, "ProductVersion");
        info.distribution = extract_plist_value(&content, "ProductName");
    }
    if info.distribution.is_empty() {
        info.distribution = "macOS".to_string();
    }
}

// Extracts the <string> value following <key>key_name</key> in a plist file.
fn extract_plist_value(content: &str, key: &str) -> String {
    fn inner(content: &str, key: &str) -> Option<String> {
        let marker    = format!("<key>{}</key>", key);
        let after_key = content.split_once(&marker)?.1;
        let after_tag = after_key.split_once("<string>")?.1;
        Some(after_tag.split_once("</string>")?.0.to_string())
    }
    inner(content, key).unwrap_or_default()
}

// --- Windows ---

fn detect_windows_info(info: &mut SystemInfo) {
    info.distribution = "Windows".to_string();
    info.os_version   = "windows".to_string();
}

// --- Android ---

fn detect_android_info(info: &mut SystemInfo) {
    if std::path::Path::new("/data/data/com.termux").exists() {
        info.is_termux = true;
    }
    if let Some(props) = read_build_properties() {
        let release      = props.get("ro.build.version.release").map(String::as_str).unwrap_or("");
        let sdk          = props.get("ro.build.version.sdk").map(String::as_str).unwrap_or("");
        let manufacturer = props.get("ro.product.manufacturer").map(String::as_str).unwrap_or("");
        let model        = props.get("ro.product.model").map(String::as_str).unwrap_or("");
        info.os_version = match (!release.is_empty(), !sdk.is_empty()) {
            (true,  true)  => format!("Android {} (API {})", release, sdk),
            (true,  false) => format!("Android {}", release),
            (false, true)  => format!("Android API {}", sdk),
            _              => String::new(),
        };
        info.distribution = match (!manufacturer.is_empty(), !model.is_empty()) {
            (true, true)  => format!("{} {}", manufacturer, model),
            (true, false) => manufacturer.to_string(),
            _             => "Android Device".to_string(),
        };
    }
    if info.distribution.is_empty() {
        info.distribution = "Android Device".to_string();
    }
}

fn read_build_properties() -> Option<HashMap<String, String>> {
    for path in &["/system/build.prop", "/default.prop", "/prop.default"] {
        if let Ok(content) = fs::read_to_string(path) {
            let mut props = HashMap::new();
            for line in content.lines() {
                if line.starts_with('#') || !line.contains('=') { continue; }
                // split_once splits on the first '=' only
                if let Some((k, v)) = line.split_once('=') {
                    props.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            return Some(props);
        }
    }
    None
}

// --- iOS ---

fn detect_ios_info(info: &mut SystemInfo) {
    info.is_jailbroken = check_jailbreak();
    for path in &[
        "/System/Library/CoreServices/SystemVersion.plist",
        "/AppleInternal/Library/SystemVersion.plist",
    ] {
        if let Ok(content) = fs::read_to_string(path) {
            let v = extract_plist_value(&content, "ProductVersion");
            if !v.is_empty() { info.os_version = v; break; }
        }
    }
    if info.os_version.is_empty()   { info.os_version   = "Unknown iOS version".to_string(); }
    if info.distribution.is_empty() { info.distribution = "iOS Device".to_string(); }
}

fn check_jailbreak() -> bool {
    [
        "/Applications/Cydia.app",
        "/Applications/Sileo.app",
        "/usr/bin/ssh",
        "/etc/apt",
        "/var/lib/apt",
        "/private/var/lib/apt",
        "/private/var/stash",
    ]
    .iter()
    .any(|p| std::path::Path::new(p).exists())
}

// --- CPU ---

/// Reads a `sysctlbyname` value of the requested type, or None when unavailable.
/// Apple-only: the symbol does not exist on other platforms, so the whole helper is
/// compiled out and every call site sits inside a matching #[cfg] block.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn sysctl_raw(name: &[u8], out: *mut libc::c_void, size: &mut usize) -> bool {
    unsafe {
        libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            out,
            size,
            std::ptr::null_mut(),
            0,
        ) == 0
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn sysctl_u64(name: &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    let mut size       = std::mem::size_of::<u64>();
    let out            = &mut value as *mut u64 as *mut libc::c_void;
    if sysctl_raw(name, out, &mut size) && value > 0 { Some(value) } else { None }
}

/// Reads a `sysctlbyname` C string, such as machdep.cpu.brand_string.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn sysctl_string(name: &[u8]) -> Option<String> {
    let mut buf = [0u8; 256];
    let mut size = buf.len();
    let out      = buf.as_mut_ptr() as *mut libc::c_void;
    if !sysctl_raw(name, out, &mut size) {
        return None;
    }
    let text = String::from_utf8_lossy(&buf).trim_end_matches('\0').trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn detect_cpu_name() -> String {
    let raw = match std::env::consts::OS {
        "linux" | "android" => detect_cpu_name_linux(),
        "macos" | "ios"     => detect_cpu_name_macos(),
        "windows"           => detect_cpu_name_windows(),
        _                   => String::new(),
    };
    clean_cpu_name(&raw)
}

/// Tidies an OS CPU brand string for display.
///
/// Drops the (R)/(TM) marks, the clock suffix and filler words such as "CPU" or
/// "Processor", so "Intel(R) Core(TM) i5-4460  CPU @ 3.20GHz" becomes
/// "Intel Core i5-4460". The clock is reported separately by the CPU Speed line.
///
/// Args:
///     raw: The brand string exactly as the platform reported it.
///
/// Returns:
///     The tidied name, or an empty string when nothing usable is left.
fn clean_cpu_name(raw: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for token in raw.split_whitespace() {
        // The clock runs to the end of the string, so stop here.
        if token.starts_with('@') {
            break;
        }
        let token = strip_brand_marks(token);
        // Filler words carry no model information.
        let bare = token.trim_matches(|c| c == '(' || c == ')');
        if bare.eq_ignore_ascii_case("cpu") || bare.eq_ignore_ascii_case("processor") {
            continue;
        }
        if !token.is_empty() {
            words.push(token);
        }
    }
    let cleaned = words.join(" ");
    // A string that was nothing but filler still beats an empty line.
    if cleaned.is_empty() { raw.trim().to_string() } else { cleaned }
}

/// Removes the (R) and (TM) trademark marks from a single token.
///
/// Args:
///     token: One whitespace-separated word, possibly containing a mark.
///
/// Returns:
///     The token without trademark marks; other parenthesised text is kept.
fn strip_brand_marks(token: &str) -> String {
    let mut out       = String::new();
    let mut remaining = token;
    while let Some(open) = remaining.find('(') {
        let Some(close) = remaining[open..].find(')') else {
            break;
        };
        let close = open + close;
        let inner = &remaining[open + 1..close];
        out.push_str(&remaining[..open]);
        if !inner.eq_ignore_ascii_case("r") && !inner.eq_ignore_ascii_case("tm") {
            out.push_str(&remaining[open..=close]);
        }
        remaining = &remaining[close + 1..];
    }
    out.push_str(remaining);
    out
}

// x86 /proc/cpuinfo carries "model name", which already includes the vendor.
// ARM kernels usually omit it, so fall back to board names, then the implementer code.
fn detect_cpu_name_linux() -> String {
    let mut implementer = String::new();
    let mut hardware    = String::new();
    if let Ok(content) = fs::read_to_string("/proc/cpuinfo") {
        if let Some(name) = parse_cpuinfo_name(&content, &mut hardware, &mut implementer) {
            return name;
        }
        if !hardware.is_empty() {
            return hardware;
        }
    }
    // Raspberry Pi and similar boards name themselves in the device tree.
    if let Ok(model) = fs::read_to_string("/proc/device-tree/model") {
        let model = model.trim_end_matches('\0').trim().to_string();
        if !model.is_empty() {
            return model;
        }
    }
    // Last resort: a vendor name from the implementer code. Empty when unknown.
    arm_implementer_name(&implementer).unwrap_or("").to_string()
}

/// Returns "model name" when present, and fills in the ARM fallbacks the caller
/// needs afterwards. Reports None when this kernel has no per-CPU model string.
fn parse_cpuinfo_name(
    content: &str,
    hardware: &mut String,
    implementer: &mut String,
) -> Option<String> {
    for line in content.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "model name" if !value.is_empty() => return Some(value.to_string()),
            "Hardware" if !value.is_empty() => *hardware = value.to_string(),
            "CPU implementer" if !value.is_empty() => *implementer = value.to_string(),
            _ => {}
        }
    }
    None
}

/// Maps the ARM "CPU implementer" code from /proc/cpuinfo to a vendor name.
fn arm_implementer_name(code: &str) -> Option<&'static str> {
    match code.to_ascii_lowercase().as_str() {
        "0x41" => Some("ARM"),
        "0x42" => Some("Broadcom"),
        "0x43" => Some("Cavium"),
        "0x48" => Some("HiSilicon"),
        "0x4e" => Some("NVIDIA"),
        "0x51" => Some("Qualcomm"),
        "0x53" => Some("Samsung"),
        "0x61" => Some("Apple"),
        "0xc8" => Some("Marvell"),
        _      => None,
    }
}

// brand_string gives "Apple M1 Pro" on Apple Silicon and the full Intel brand
// string on Intel Macs. system_profiler's "Chip:" line is the fallback.
fn detect_cpu_name_macos() -> String {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        if let Some(brand) = sysctl_string(b"machdep.cpu.brand_string\0") {
            return brand;
        }
    }
    let Ok(output) = std::process::Command::new("system_profiler")
        .arg("SPHardwareDataType")
        .output()
    else {
        return String::new();
    };
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(chip) = line.trim().strip_prefix("Chip: ") {
            return chip.trim().to_string();
        }
    }
    String::new()
}

// Win32_Processor.Name is the full brand string, e.g. "Intel(R) Core(TM) i7-1165G7".
fn detect_cpu_name_windows() -> String {
    win32_processor_field("Name").unwrap_or_default()
}

/// Reads one Win32_Processor property through PowerShell and returns its first line.
///
/// Args:
///     property: A Win32_Processor property name, such as "Name". Must be a literal
///         from this file; it is pasted into the script text.
///
/// Returns:
///     The first non-empty output line, or None when PowerShell fails or prints nothing.
fn win32_processor_field(property: &str) -> Option<String> {
    let script = format!("(Get-CimInstance Win32_Processor).{}", property);
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    // One line per socket, so the first is enough for a single-line display.
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim().to_string())
        .find(|line| !line.is_empty())
}

// --- CPU Speed ---

fn detect_cpu_speed() -> f64 {
    match std::env::consts::OS {
        "linux" | "android" => detect_cpu_speed_linux(),
        "macos" | "ios"     => detect_cpu_speed_macos(),
        "windows"           => detect_cpu_speed_windows(),
        _                   => 0.0,
    }
}

// MaxClockSpeed is already reported in MHz. Needed because the CPU name no longer
// carries the clock, so this line is the only place Windows shows it.
fn detect_cpu_speed_windows() -> f64 {
    win32_processor_field("MaxClockSpeed")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.0)
}

// Prefers the cpufreq max-frequency sysfs file (kHz).
// Falls back to the current speed reported in /proc/cpuinfo.
fn detect_cpu_speed_linux() -> f64 {
    if let Ok(content) =
        fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
    {
        let khz: u64 = content.trim().parse().unwrap_or(0);
        if khz > 0 { return khz as f64 / 1000.0; }
    }
    if let Ok(content) = fs::read_to_string("/proc/cpuinfo") {
        for line in content.lines() {
            if line.starts_with("cpu MHz") {
                if let Some((_, val)) = line.split_once(':') {
                    return val.trim().parse().unwrap_or(0.0);
                }
            }
        }
    }
    0.0
}

// Tries the Intel sysctl key first, then the Apple Silicon performance-core key.
// Neither key exists on Apple Silicon — correctly returns 0 there.
// sysctlbyname does not exist on non-Apple platforms, so it stays inside #[cfg].
fn detect_cpu_speed_macos() -> f64 {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        if let Some(f) = sysctl_u64(b"hw.cpufrequency_max\0")           { return f as f64 / 1_000_000.0; }
        if let Some(f) = sysctl_u64(b"hw.perflevel0.cpufrequency_max\0") { return f as f64 / 1_000_000.0; }
    }
    #[allow(unreachable_code)]
    0.0
}

fn format_cpu_speed(mhz: f64) -> String {
    if mhz >= 1000.0 { format!("{:.2} GHz", mhz / 1000.0) }
    else             { format!("{:.0} MHz", mhz) }
}

// --- RAM ---

fn detect_ram() -> u64 {
    match std::env::consts::OS {
        "linux" | "android" => detect_ram_linux(),
        "macos" | "ios"     => detect_ram_macos(),
        _                   => 0,
    }
}

fn detect_ram_linux() -> u64 {
    let content = match fs::read_to_string("/proc/meminfo") {
        Ok(c)  => c,
        Err(_) => return 0,
    };
    for line in content.lines() {
        if line.starts_with("MemTotal:") {
            let kb: u64 = line.split_whitespace().nth(1)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            return kb * 1024;
        }
    }
    0
}

// sysctlbyname("hw.memsize") returns total physical RAM as a u64.
fn detect_ram_macos() -> u64 {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unsafe {
        let mut mem: u64 = 0;
        let mut size     = std::mem::size_of::<u64>();
        libc::sysctlbyname(
            b"hw.memsize\0".as_ptr() as *const libc::c_char,
            &mut mem as *mut u64 as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        return mem;
    }
    #[allow(unreachable_code)]
    0
}

// --- RAM type (DDR generation + speed) ---

/// One memory module's spec as reported by the platform.
struct RamModule {
    /// Generation label such as "DDR4"; empty when the platform does not say.
    kind:      String,
    /// Transfer rate in MHz / MT/s; 0 when unknown.
    speed_mhz: u32,
}

fn detect_ram_type() -> String {
    let modules = match std::env::consts::OS {
        "linux" | "android" => detect_ram_modules_linux(),
        "macos" | "ios"     => detect_ram_modules_macos(),
        "windows"           => detect_ram_modules_windows(),
        _                   => Vec::new(),
    };

    let formatted = format_ram_modules(&modules);
    if !formatted.is_empty() {
        return formatted;
    }

    // Linux kernel exposes no SPD data to unprivileged users; dmidecode needs root.
    // Kept parenthesis-free because this is shown inside "Total RAM: X (type)".
    if std::env::consts::OS == "linux" {
        return "Unknown, requires sudo".to_string();
    }
    "Unknown".to_string()
}

/// Joins distinct module specs into one line, e.g. "DDR4-3200" or "DDR5-6400, DDR5-4800".
fn format_ram_modules(modules: &[RamModule]) -> String {
    let mut specs: Vec<String> = Vec::new();
    for module in modules {
        let mut spec = module.kind.clone();
        if module.speed_mhz > 0 {
            spec = if spec.is_empty() {
                format!("{} MHz", module.speed_mhz)
            } else {
                format!("{}-{}", spec, module.speed_mhz)
            };
        }
        if !spec.is_empty() && !specs.contains(&spec) {
            specs.push(spec);
        }
    }
    specs.join(", ")
}

/// Reads the leading number from strings like "3200 MT/s" or "6400 MHz".
/// Returns 0 for values such as "Unknown" or "Configured Clock Speed".
fn parse_mhz(value: &str) -> u32 {
    value
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

// dmidecode reads SPD data from the firmware tables and needs root. Without it there
// is no unprivileged source for memory type on Linux, so this yields nothing.
fn detect_ram_modules_linux() -> Vec<RamModule> {
    let Ok(output) = std::process::Command::new("dmidecode")
        .args(["-t", "memory"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_dmidecode_memory(&String::from_utf8_lossy(&output.stdout))
}

/// Extracts one module per "Memory Device" block, skipping empty slots.
fn parse_dmidecode_memory(text: &str) -> Vec<RamModule> {
    let mut modules = Vec::new();
    let mut kind      = String::new();
    let mut speed_mhz = 0;

    for line in text.lines() {
        let line = line.trim();
        if line == "Memory Device" {
            if !kind.is_empty() {
                modules.push(RamModule { kind: kind.clone(), speed_mhz });
            }
            kind.clear();
            speed_mhz = 0;
        } else if let Some(value) = line.strip_prefix("Type: ") {
            // Empty slots report "Unknown"; "Other" carries no useful detail.
            if value != "Unknown" && value != "Other" {
                kind = value.to_string();
            }
        } else if let Some(value) = line.strip_prefix("Speed: ") {
            speed_mhz = parse_mhz(value);
        }
    }
    if !kind.is_empty() {
        modules.push(RamModule { kind, speed_mhz });
    }
    modules
}

// system_profiler is a stock macOS tool; it reports Type and Speed per memory slot.
fn detect_ram_modules_macos() -> Vec<RamModule> {
    let Ok(output) = std::process::Command::new("system_profiler")
        .arg("SPMemoryDataType")
        .output()
    else {
        return Vec::new();
    };

    let text = String::from_utf8_lossy(&output.stdout);
    let mut modules   = Vec::new();
    let mut kind      = String::new();
    let mut speed_mhz = 0;

    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("Type: ") {
            // A new slot starts here, so the previous slot is complete.
            if !kind.is_empty() {
                modules.push(RamModule { kind: kind.clone(), speed_mhz });
            }
            kind      = value.to_string();
            speed_mhz = 0;
        } else if let Some(value) = line.strip_prefix("Speed: ") {
            speed_mhz = parse_mhz(value);
        }
    }
    if !kind.is_empty() {
        modules.push(RamModule { kind, speed_mhz });
    }
    modules
}

// SMBIOSMemoryType is a code; Speed is in MHz. Both come back one line per DIMM.
fn detect_ram_modules_windows() -> Vec<RamModule> {
    let Ok(output) = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_PhysicalMemory | ForEach-Object { \"$($_.SMBIOSMemoryType) $($_.Speed)\" }",
        ])
        .output()
    else {
        return Vec::new();
    };

    let text = String::from_utf8_lossy(&output.stdout);
    let mut modules = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(code) = fields.next().and_then(|c| c.parse().ok()) else {
            continue;
        };
        let speed_mhz = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        modules.push(RamModule {
            kind: smbios_memory_type_name(code).to_string(),
            speed_mhz,
        });
    }
    modules
}

/// Maps the SMBIOS memory type code reported by Windows to a generation name.
fn smbios_memory_type_name(code: u32) -> &'static str {
    match code {
        18       => "DDR",
        19 | 20   => "DDR2",
        24       => "DDR3",
        26       => "DDR4",
        27       => "LPDDR",
        28       => "LPDDR2",
        29       => "LPDDR3",
        30       => "LPDDR4",
        34       => "DDR5",
        35       => "LPDDR5",
        _        => "",
    }
}

// --- GPU ---

fn detect_gpu_names() -> Vec<String> {
    match std::env::consts::OS {
        "linux"   => detect_gpu_names_linux(),
        "macos"   => detect_gpu_names_macos(),
        "windows" => detect_gpu_names_windows(),
        _         => Vec::new(),
    }
}

// Reads GPU info from sysfs and /proc without spawning any processes.
// NVIDIA GPUs also expose a model name via /proc/driver/nvidia/gpus/*/information.
fn detect_gpu_names_linux() -> Vec<String> {
    let mut gpus: Vec<String> = Vec::new();

    // NVIDIA: /proc/driver/nvidia/gpus/<pci-addr>/information has "Model: <name>"
    if let Ok(entries) = fs::read_dir("/proc/driver/nvidia/gpus") {
        for entry in entries.flatten() {
            if let Ok(content) = fs::read_to_string(entry.path().join("information")) {
                for line in content.lines() {
                    if let Some(model) = line.strip_prefix("Model:") {
                        let name = model.trim().to_string();
                        if !gpus.contains(&name) { gpus.push(name); }
                    }
                }
            }
        }
    }

    // DRM sysfs: each cardN entry (without dashes) is a display adapter.
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        let mut cards: Vec<_> = entries.flatten().collect();
        cards.sort_by_key(|e| e.file_name());
        for entry in cards {
            let fname = entry.file_name();
            let fname = fname.to_string_lossy();
            // Skip connector entries like "card0-HDMI-A-1" — only want bare "cardN"
            if !fname.starts_with("card") || fname.contains('-') { continue; }

            let dev = entry.path().join("device");

            // Some drivers (e.g. virtio-gpu, vmwgfx) expose product_name directly.
            if let Ok(product) = fs::read_to_string(dev.join("product_name")) {
                let product = product.trim().to_string();
                if !product.is_empty() && !gpus.contains(&product) {
                    gpus.push(product);
                    continue;
                }
            }

            // Fallback: map PCI vendor ID to a label. Skip if we already have
            // a specific model name from this vendor (e.g. NVIDIA via procfs above).
            if let Ok(vendor) = fs::read_to_string(dev.join("vendor")) {
                let label = match vendor.trim() {
                    "0x10de" if gpus.iter().any(|g| g.contains("NVIDIA")) => continue,
                    "0x10de" => "NVIDIA GPU",
                    "0x1002" => "AMD GPU",
                    "0x8086" => "Intel GPU",
                    "0x1414" => "Microsoft Virtual GPU",
                    _        => continue,
                };
                if !gpus.contains(&label.to_string()) { gpus.push(label.to_string()); }
            }
        }
    }
    gpus
}

// system_profiler is a standard macOS utility — std::process::Command needs no #[cfg].
// The command simply won't exist if somehow called on another OS, producing an empty result.
fn detect_gpu_names_macos() -> Vec<String> {
    let Ok(output) = std::process::Command::new("system_profiler")
        .arg("SPDisplaysDataType")
        .output()
    else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(name) = line.trim().strip_prefix("Chipset Model: ") {
            let name = name.trim().to_string();
            if !gpus.contains(&name) { gpus.push(name); }
        }
    }
    gpus
}

// PowerShell's Get-CimInstance works on Windows 7+; wmic is deprecated on newer Windows.
fn detect_gpu_names_windows() -> Vec<String> {
    let Ok(output) = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "(Get-CimInstance Win32_VideoController).Name"])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

// --- Disk ---

/// Space used on one mounted filesystem.
struct DiskUsage {
    /// Where the filesystem is mounted, such as "/" or "D:".
    mount: String,
    /// Capacity in bytes; always greater than zero for a reported filesystem.
    total: u64,
    /// Bytes in use, or 0 when the filesystem was mounted empty.
    used:  u64,
}

fn detect_disks() -> Vec<DiskUsage> {
    let disks = match std::env::consts::OS {
        "linux" | "android" => detect_disks_linux(),
        "macos"             => detect_disks_macos(),
        "windows"           => detect_disks_windows(),
        _                   => Vec::new(),
    };
    // Stable order regardless of mount table ordering.
    let mut disks = disks;
    disks.sort_by(|a, b| a.mount.cmp(&b.mount));
    disks
}

/// Filesystem types that hold no real storage, so listing them would only add noise.
/// Also covers squashfs (snap packages) which mounts one read-only image per app.
fn is_pseudo_filesystem(fstype: &str) -> bool {
    matches!(
        fstype,
        "proc"
            | "sysfs"
            | "devtmpfs"
            | "devfs"
            | "devpts"
            | "tmpfs"
            | "ramfs"
            | "cgroup"
            | "cgroup2"
            | "pstore"
            | "securityfs"
            | "debugfs"
            | "tracefs"
            | "configfs"
            | "fusectl"
            | "mqueue"
            | "hugetlbfs"
            | "bpf"
            | "autofs"
            | "binfmt_misc"
            | "nsfs"
            | "rpc_pipefs"
            | "selinuxfs"
            | "efivarfs"
            | "squashfs"
            | "none"
    )
}

/// Reads capacity and usage for a single mount point.
///
/// Args:
///     path: The mount point to measure.
///
/// Returns:
///     (total_bytes, used_bytes), or None when the path cannot be measured or
///     reports zero capacity.
fn disk_usage_at(_path: &str) -> Option<(u64, u64)> {
    // statvfs is POSIX — confined inside #[cfg] so this function compiles everywhere.
    #[cfg(unix)]
    unsafe {
        let c_path = std::ffi::CString::new(_path).ok()?;
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c_path.as_ptr(), &mut stat) != 0 {
            return None;
        }
        let total = stat.f_frsize as u64 * stat.f_blocks as u64;
        let free  = stat.f_frsize as u64 * stat.f_bfree as u64;
        if total == 0 {
            return None;
        }
        return Some((total, total.saturating_sub(free)));
    }
    #[allow(unreachable_code)]
    None
}

// /proc/mounts lists every mount, so pseudo filesystems are filtered out and repeated
// devices are collapsed — a device mounted at several paths is one drive.
fn detect_disks_linux() -> Vec<DiskUsage> {
    let Ok(content) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };

    let mut disks: Vec<DiskUsage> = Vec::new();
    let mut seen_devices: Vec<String>  = Vec::new();

    for line in content.lines() {
        let mut fields = line.split_whitespace();
        let device = fields.next();
        let mount  = fields.next();
        let fstype = fields.next();
        let (Some(device), Some(mount), Some(fstype)) = (device, mount, fstype) else {
            continue;
        };
        if is_pseudo_filesystem(fstype) || seen_devices.iter().any(|seen| seen == device) {
            continue;
        }
        let mount = unescape_mount_path(mount);
        // Bind-mounted single files (/etc/hosts and friends, common in containers)
        // are not drives.
        if !fs::metadata(&mount).map(|meta| meta.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some((total, used)) = disk_usage_at(&mount) else {
            continue;
        };
        seen_devices.push(device.to_string());
        disks.push(DiskUsage { mount, total, used });
    }
    disks
}

/// Expands the octal escapes /proc/mounts uses for spaces and control characters.
///
/// Args:
///     path: A mount point taken straight from /proc/mounts.
///
/// Returns:
///     The path with escapes such as \040 turned back into spaces.
fn unescape_mount_path(path: &str) -> String {
    let mut out = String::new();
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        // Escapes are always three octal digits.
        let digits: String = chars.clone().take(3).collect();
        if digits.len() == 3 && digits.chars().all(|d| ('0'..='7').contains(&d)) {
            if let Ok(byte) = u8::from_str_radix(&digits, 8) {
                out.push(byte as char);
                for _ in 0..3 {
                    chars.next();
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Mount points on macOS that hold no user storage of their own.
///
/// Covers the two cases where a real filesystem exists but should not be listed:
/// APFS splits the boot volume into /System/Volumes entries that repeat the same
/// usage, and Xcode mounts its simulator runtimes as disk images under
/// /Library/Developer. Those images are backed by a .dmg on another volume, so
/// they are not separate drives. Disk images mounted elsewhere are caught by the
/// device check in `detect_disks_macos` instead.
///
/// Args:
///     mount: The mount point path from the filesystem table.
///
/// Returns:
///     True when the mount should be left out of the disk list.
/// Compiled for tests too, so the path rules can be checked on any platform.
#[cfg(any(target_os = "macos", test))]
fn is_macos_internal_mount(mount: &str) -> bool {
    // Disc images mounted by tooling: Xcode runtimes, and the per-user copies that
    // CoreSimulator creates under ~/Library/Developer.
    if mount.starts_with("/Library/Developer/")
        || mount.contains("/Library/Developer/CoreSimulator/")
    {
        return true;
    }
    mount.starts_with("/System/Volumes/")
}

/// Returns the devices held by mounted disk images (DMGs, sparse bundles, ISOs).
///
/// A disk image mounts like a real volume, so the mount point and filesystem type
/// look no different. The DiskImages framework knows what it attached, and
/// `hdiutil info` reports the `/dev/disk*` entries each image occupies.
///
/// Returns:
///     Device names such as "/dev/disk4s1". Empty when hdiutil cannot be run, in
///     which case images are listed like ordinary volumes.
#[cfg(target_os = "macos")]
fn mounted_disk_image_devices() -> Vec<String> {
    let output = match std::process::Command::new("hdiutil")
        .args(["info", "-plist"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return Vec::new(),
    };
    parse_disk_image_devices(&String::from_utf8_lossy(&output.stdout))
}

/// Picks the `/dev/disk*` entries out of `hdiutil info -plist` output.
///
/// The output is XML whose device values are never escaped, so scanning for the
/// device prefix is enough and no plist parser is needed.
///
/// Args:
///     plist: Stdout of `hdiutil info -plist`.
///
/// Returns:
///     Every device name found, in the order it was listed.
/// Compiled for tests too, so the scan can be checked on any platform.
#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
fn parse_disk_image_devices(plist: &str) -> Vec<String> {
    let mut devices: Vec<String> = Vec::new();
    let mut rest = plist;
    while let Some(start) = rest.find("/dev/disk") {
        rest = &rest[start..];
        let end = rest.find('<').unwrap_or(rest.len());
        devices.push(rest[..end].trim().to_string());
        rest = &rest[end..];
    }
    devices
}

// getfsstat is the Apple equivalent of /proc/mounts. It cannot fail on permissions,
// so one call for the count and one for the entries is enough.
fn detect_disks_macos() -> Vec<DiskUsage> {
    #[cfg(target_os = "macos")]
    unsafe {
        let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT);
        if count <= 0 {
            return Vec::new();
        }
        let mut buf: Vec<libc::statfs> = (0..count).map(|_| std::mem::zeroed()).collect();
        let size  = count as usize * std::mem::size_of::<libc::statfs>();
        let count = libc::getfsstat(buf.as_mut_ptr(), size as libc::c_int, libc::MNT_NOWAIT);
        if count <= 0 {
            return Vec::new();
        }

        // One hdiutil call for the whole table rather than one per mount.
        let image_devices = mounted_disk_image_devices();
        let mut disks: Vec<DiskUsage> = Vec::new();
        let mut seen_devices: Vec<String> = Vec::new();

        for entry in buf.iter().take(count as usize) {
            let fstype = CStr::from_ptr(entry.f_fstypename.as_ptr()).to_string_lossy();
            let mount  = CStr::from_ptr(entry.f_mntonname.as_ptr()).to_string_lossy().to_string();
            let device = CStr::from_ptr(entry.f_mntfromname.as_ptr()).to_string_lossy().to_string();
            if is_pseudo_filesystem(&fstype) || seen_devices.iter().any(|seen| seen == &device) {
                continue;
            }
            if is_macos_internal_mount(&mount) || image_devices.contains(&device) {
                continue;
            }
            let total = entry.f_bsize as u64 * entry.f_blocks as u64;
            let free  = entry.f_bsize as u64 * entry.f_bfree as u64;
            if total == 0 {
                continue;
            }
            seen_devices.push(device);
            disks.push(DiskUsage { mount, total, used: total.saturating_sub(free) });
        }
        return disks;
    }
    #[allow(unreachable_code)]
    Vec::new()
}

// GetLogicalDrives returns one bit per assigned drive letter. Network and optical
// drives are skipped because they are often empty or stall on an unreachable share.
fn detect_disks_windows() -> Vec<DiskUsage> {
    #[cfg(target_os = "windows")]
    unsafe {
        extern "system" {
            fn GetLogicalDrives() -> u32;
            fn GetDriveTypeA(root_path: *const i8) -> u32;
            fn GetDiskFreeSpaceExA(path: *const i8, free_available: *mut u64,
                total: *mut u64, total_free: *mut u64) -> i32;
        }
        const DRIVE_UNKNOWN:   u32 = 0;
        const DRIVE_NO_ROOT:   u32 = 1;
        const DRIVE_REMOTE:    u32 = 4;
        const DRIVE_CDROM:     u32 = 5;

        let mask = GetLogicalDrives();
        let mut disks = Vec::new();
        for bit in 0..26u32 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let letter = b'A' + bit as u8;
            // "X:\" followed by the C string terminator.
            let root = [letter as i8, b':' as i8, b'\\' as i8, 0];
            let kind = GetDriveTypeA(root.as_ptr());
            if matches!(kind, DRIVE_UNKNOWN | DRIVE_NO_ROOT | DRIVE_REMOTE | DRIVE_CDROM) {
                continue;
            }
            let mut free_available: u64 = 0;
            let mut total:          u64 = 0;
            let mut total_free:     u64 = 0;
            if GetDiskFreeSpaceExA(root.as_ptr(), &mut free_available, &mut total, &mut total_free) == 0
                || total == 0
            {
                continue;
            }
            disks.push(DiskUsage {
                mount: format!("{}:", letter as char),
                total,
                used:  total.saturating_sub(total_free),
            });
        }
        return disks;
    }
    #[allow(unreachable_code)]
    Vec::new()
}

/// Prints one row per filesystem, using the same padded label and continuation
/// indent as the other multi-line sections.
///
/// Args:
///     disks: Filesystems to list, in display order.
fn print_disk_usage(disks: &[DiskUsage]) {
    const GAP: usize = 2;
    let cols = LINE_WIDTH.saturating_sub(TABLE_INDENT_WIDTH + GAP);

    // Pre-format so the column widths match the text actually printed.
    let rows: Vec<(String, String)> = disks
        .iter()
        .map(|disk| {
            // format_bytes calls 0 "Unknown", which is wrong for a measured disk.
            let used = if disk.used == 0 { "0 B".to_string() } else { format_bytes(disk.used) };
            let pct  = 100 * disk.used / disk.total;
            (
                disk.mount.clone(),
                format!("{} / {} ({}%)", used, format_bytes(disk.total), pct),
            )
        })
        .collect();

    let mount_natural = rows
        .iter()
        .map(|(mount, _)| mount.chars().count())
        .max()
        .unwrap_or(0)
        .max("Mount".len());
    let usage_natural = rows
        .iter()
        .map(|(_, usage)| usage.chars().count())
        .max()
        .unwrap_or(0)
        .max("Used / Total".len());

    // The numbers matter more than the path, so shorten the path column first.
    let (mount_w, usage_w) = if mount_natural + usage_natural <= cols {
        (mount_natural, usage_natural)
    } else if usage_natural + 8 <= cols {
        (cols - usage_natural, usage_natural)
    } else {
        let mount_w = cols / 3;
        (mount_w, cols - mount_w)
    };

    let pad = TABLE_INDENT;
    // File cabinet rather than the floppy disk emoji: it reads as bulk storage, and
    // the U+FE0F variation selector forces the emoji presentation so it does not
    // fall back to a monochrome outline on terminals that default to text style.
    println!("🗄️ Hard Drives:");
    println!();
    println!("{}{:<mount_w$}  {}", pad, "Mount", "Used / Total");
    println!("{}{}  {}", pad, "─".repeat(mount_w), "─".repeat(usage_w));
    for (mount, usage) in &rows {
        println!(
            "{}{:<mount_w$}  {}",
            pad,
            truncate(mount, mount_w),
            truncate(usage, usage_w),
        );
    }
    println!();
}

/// Formats a byte count as a rounded, human-readable size.
///
/// Uses one decimal up to GB, and two from TB upward: at one decimal the rounding
/// error on a terabyte is a tenth of a terabyte, which is enough to hide real
/// differences between drive sizes.
///
/// Args:
///     bytes: The size in bytes.
///
/// Returns:
///     A string such as "13.4 GB" or "1.79 TB", or "Unknown" when the count is zero.
fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "Unknown".to_string();
    }
    let units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < units.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        return format!("{} B", bytes);
    }
    // TB is index 4; PB and EB sit above it and want the extra digit too.
    if idx >= 4 {
        format!("{:.2} {}", val, units[idx])
    } else {
        format!("{:.1} {}", val, units[idx])
    }
}

/// Wraps a value string so each line fits within LINE_WIDTH - indent columns.
/// Breaks at the last space within the limit; hard-wraps if there is no space.
fn wrap_value(value: &str, indent: usize) -> String {
    let avail = LINE_WIDTH.saturating_sub(indent);
    if value.chars().count() <= avail {
        return value.to_string();
    }
    let pad = " ".repeat(indent);
    let mut lines: Vec<String> = Vec::new();
    let mut remaining = value;
    while !remaining.is_empty() {
        if remaining.chars().count() <= avail {
            lines.push(remaining.to_string());
            break;
        }
        // byte index just past the `avail`-th character — hard-wrap limit
        let hard = remaining.char_indices().nth(avail).map(|(i, _)| i).unwrap_or(remaining.len());
        // prefer a soft break at the last space before the hard limit
        let split = match remaining[..hard].rfind(' ') {
            Some(pos) if pos > 0 => pos,
            _ => hard,
        };
        lines.push(remaining[..split].to_string());
        remaining = remaining[split..].trim_start_matches(' ');
    }
    lines.join(&format!("\n{}", pad))
}

/// Truncates s to at most max chars, appending '…' if shortened.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let end = s.char_indices()
        .nth(max.saturating_sub(1))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    format!("{}…", &s[..end])
}

/// Writes the system information in the requested format.
///
/// Args:
///     info: The collected system information.
///     format: Which rendering to write to stdout.
fn print_system_info(info: &SystemInfo, format: OutputFormat) {
    match format {
        OutputFormat::Text => print_text(info),
        OutputFormat::Json => print_json(info),
    }
}

fn print_text(info: &SystemInfo) {
    println!("╔═════════════════════════════════════════════════════════════════════╗");
    println!("║                        SYSTEM INFORMATION                           ║");
    println!("╚═════════════════════════════════════════════════════════════════════╝");
    println!();

    // Labels are padded to 21 chars so values start at the same column.
    // 🖥️ and ⚠️ get an extra space — their variation selector may render
    // 1-column wide instead of 2 in some terminals.
    println!("🖥️ Hostname:            {}", wrap_value(&info.hostname, 24));
    println!("🧮 Operating System:    {}", wrap_value(&info.os_name, 24));
    if !info.os_version.is_empty() {
        println!("📌 OS Version:          {}", wrap_value(&info.os_version, 24));
    }
    if !info.distribution.is_empty() && info.distribution != info.os_name {
        println!("📦 Distribution:        {}", wrap_value(&info.distribution, 24));
    }
    if info.is_termux    { println!("📱 Termux Environment:  Yes"); }
    if info.is_jailbroken { println!("⚠️  Jailbroken:          Yes"); }
    println!("🔧 Architecture:        {}", info.arch);
    // println!("📊 Endianness:          {}", info.endianness);
    let mut cpu_line = info.cpu_cores.to_string();
    if !info.cpu_name.is_empty() {
        cpu_line = format!("{} ({})", cpu_line, info.cpu_name);
    }
    println!("💻 CPU Cores:           {}", wrap_value(&cpu_line, 24));
    if info.cpu_speed_mhz > 0.0 {
        println!("⚡ CPU Speed:           {}", format_cpu_speed(info.cpu_speed_mhz));
    }
    if !info.gpu_names.is_empty() {
        println!("🎨 GPU:                 {}", wrap_value(&info.gpu_names[0], 24));
        for gpu in &info.gpu_names[1..] {
            println!("                        {}", wrap_value(gpu, 24));
        }
    }
    let mut ram_line = format_bytes(info.ram);
    if !info.ram_type.is_empty() {
        ram_line = format!("{} ({})", ram_line, info.ram_type);
    }
    println!("🧠 Total RAM:           {}", wrap_value(&ram_line, 24));

    // Tables print their own heading, so the blank line goes inside each one.
    if !info.disks.is_empty() {
        print_disk_usage(&info.disks);
    }
    if !info.ip_addresses.is_empty() {
        print_ip_addresses(&info.ip_addresses);
    }
}

/// One detected network address, split from the "interface=address" storage form.
struct IpEntry<'a> {
    /// Interface the address belongs to, such as "en0".
    interface: &'a str,
    /// The address itself, without the interface prefix.
    address:   &'a str,
    /// "IPv4" or "IPv6", decided by the presence of a colon.
    family:    &'static str,
}

/// Splits an "interface=address" entry and reports the address family.
///
/// Args:
///     entry: A string as stored in `SystemInfo::ip_addresses`.
///
/// Returns:
///     The split entry, or None when the string has no '=' separator.
fn parse_ip_entry(entry: &str) -> Option<IpEntry<'_>> {
    let (interface, address) = entry.split_once('=')?;
    let family = if address.contains(':') { "IPv6" } else { "IPv4" };
    Some(IpEntry { interface, address, family })
}

/// Prints one row per interface and address, with the address family alongside.
///
/// Args:
///     addresses: Entries formatted as "interface=address", as built during detection.
fn print_ip_addresses(addresses: &[String]) {
    let entries: Vec<IpEntry> = addresses.iter().filter_map(|s| parse_ip_entry(s)).collect();

    // Column widths — at least as wide as the header labels.
    // Total table content must fit in LINE_WIDTH minus the indent and the gap.
    // Layout: iface_w + 2 + addr_display_w = TABLE_COLS
    // addr_display_w includes the " (IPv4)"/" (IPv6)" suffix (7 chars).
    const SUFFIX_LEN: usize = 7; // " (IPv4)".len()
    const TABLE_COLS: usize = LINE_WIDTH - TABLE_INDENT_WIDTH - 2;

    let iface_w_nat        = entries.iter().map(|e| e.interface.len()).max().unwrap_or(0).max("Interface".len());
    let addr_display_w_nat = entries.iter().map(|e| e.address.len() + SUFFIX_LEN).max().unwrap_or(0).max("Address".len());

    // Shrink address column first (usually the longer one), then interface.
    let (iface_w, addr_display_w) = if iface_w_nat + addr_display_w_nat <= TABLE_COLS {
        (iface_w_nat, addr_display_w_nat)
    } else if iface_w_nat <= TABLE_COLS / 3 {
        (iface_w_nat, TABLE_COLS - iface_w_nat)
    } else {
        let iface_w = TABLE_COLS / 3;
        (iface_w, TABLE_COLS - iface_w)
    };

    let pad = TABLE_INDENT;
    println!("🌐 IP Addresses:");
    println!();
    println!("{}{:<iface_w$}  Address", pad, "Interface");
    println!("{}{}  {}", pad, "─".repeat(iface_w), "─".repeat(addr_display_w));
    for entry in &entries {
        let suffix = if entry.family == "IPv6" { " (IPv6)" } else { " (IPv4)" };
        let addr_str = format!("{}{}", truncate(entry.address, addr_display_w.saturating_sub(SUFFIX_LEN)), suffix);
        println!("{}{:<iface_w$}  {}", pad, truncate(entry.interface, iface_w), addr_str);
    }
    println!();
}

// --- JSON output ---

/// Writes the system information as an indented JSON object.
///
/// Field names mirror `SystemInfo`, with `_bytes` added where the number is a byte
/// count. Every field is always present, using an empty string, `0` or `[]` when a
/// platform could not report it, so the shape stays stable for consumers.
///
/// Args:
///     info: The collected system information.
fn print_json(info: &SystemInfo) {
    let indent = "  ";
    let mut fields: Vec<String> = Vec::new();

    let mut push = |name: &str, value: String| {
        fields.push(format!("{indent}{}: {}", json_string(name), value));
    };

    push("os_name", json_string(&info.os_name));
    push("os_version", json_string(&info.os_version));
    push("distribution", json_string(&info.distribution));
    push("arch", json_string(&info.arch));
    push("hostname", json_string(&info.hostname));
    push("is_termux", info.is_termux.to_string());
    push("is_jailbroken", info.is_jailbroken.to_string());
    push("cpu_cores", info.cpu_cores.to_string());
    push("cpu_name", json_string(&info.cpu_name));
    push("cpu_speed_mhz", json_number(info.cpu_speed_mhz));
    push("ram_bytes", info.ram.to_string());
    push("ram_type", json_string(&info.ram_type));
    push("gpu_names", json_string_array(&info.gpu_names, indent));
    push("disks", json_disks(&info.disks, indent));
    push("ip_addresses", json_ip_addresses(&info.ip_addresses, indent));

    println!("{{\n{}\n}}", fields.join(",\n"));
}

/// Escapes a string so it can sit inside JSON quotes.
///
/// Args:
///     value: Any text, including control characters and quotes.
///
/// Returns:
///     The text wrapped in double quotes, with `"`, `\` and control characters escaped.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"'  => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            // Remaining control characters have no short form, so they go out as \u00XX.
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Formats a float as a JSON number.
///
/// Args:
///     value: The number to write.
///
/// Returns:
///     The number as text, or 0 when it is not finite — JSON has no NaN or Infinity.
fn json_number(value: f64) -> String {
    if value.is_finite() { value.to_string() } else { "0".to_string() }
}

/// Renders a list of strings as a JSON array.
///
/// Args:
///     values: The strings to write.
///     indent: Indentation of the line the array belongs to; entries go one level deeper.
///
/// Returns:
///     The array, on one line when empty and one entry per line otherwise.
fn json_string_array(values: &[String], indent: &str) -> String {
    if values.is_empty() {
        return "[]".to_string();
    }
    let items: Vec<String> = values
        .iter()
        .map(|value| format!("{indent}  {}", json_string(value)))
        .collect();
    format!("[\n{}\n{indent}]", items.join(",\n"))
}

/// Renders the disks as a JSON array of objects.
///
/// Args:
///     disks: Filesystems to write.
///     indent: Indentation of the line the array belongs to; entries go one level deeper.
///
/// Returns:
///     The array, on one line when empty and one object per disk otherwise.
fn json_disks(disks: &[DiskUsage], indent: &str) -> String {
    if disks.is_empty() {
        return "[]".to_string();
    }
    let inner = format!("{indent}  ");
    let mut items: Vec<String> = Vec::new();
    for disk in disks {
        // A measured disk with 0 bytes used is 0%, not an unknown value.
        let percent = if disk.total > 0 { 100 * disk.used / disk.total } else { 0 };
        let object = [
            format!("{inner}  \"mount\": {}", json_string(&disk.mount)),
            format!("{inner}  \"total_bytes\": {}", disk.total),
            format!("{inner}  \"used_bytes\": {}", disk.used),
            format!("{inner}  \"used_percent\": {}", percent),
        ];
        items.push(format!("{inner}{{\n{}\n{inner}}}", object.join(",\n")));
    }
    format!("[\n{}\n{indent}]", items.join(",\n"))
}

/// Renders the addresses as a JSON array of objects.
///
/// Args:
///     addresses: Entries formatted as "interface=address".
///     indent: Indentation of the line the array belongs to; entries go one level deeper.
///
/// Returns:
///     The array, on one line when empty and one object per address otherwise.
fn json_ip_addresses(addresses: &[String], indent: &str) -> String {
    let entries: Vec<IpEntry> = addresses.iter().filter_map(|s| parse_ip_entry(s)).collect();
    if entries.is_empty() {
        return "[]".to_string();
    }
    let inner = format!("{indent}  ");
    let mut items: Vec<String> = Vec::new();
    for entry in &entries {
        let object = [
            format!("{inner}  \"interface\": {}", json_string(entry.interface)),
            format!("{inner}  \"address\": {}", json_string(entry.address)),
            format!("{inner}  \"family\": {}", json_string(entry.family)),
        ];
        items.push(format!("{inner}{{\n{}\n{inner}}}", object.join(",\n")));
    }
    format!("[\n{}\n{indent}]", items.join(",\n"))
}
