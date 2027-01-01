//! OS-native loopback TCP listener ownership checks for managed SSH forwards.
//!
//! Confirms whether a specific child PID owns a listening TCP socket on loopback
//! (`127.0.0.1`, `::1`, or `::ffff:127.0.0.1`) at `local` without opening a probe
//! TCP connection. Platforms without native inspection return `None` so callers can
//! choose an explicit fallback.

/// Whether this platform verifies loopback listener ownership natively.
#[cfg(test)]
pub(crate) const SUPPORTS_OWNERSHIP_CHECK: bool =
    cfg!(any(target_os = "linux", target_os = "macos"));

/// Returns `Some(true)` when `pid` owns a listening TCP socket on loopback at `local`,
/// `Some(false)` when it does not (or has exited), and `None` on platforms that do not
/// support native listener-ownership inspection.
pub(crate) fn owns_loopback_listener(pid: u32, local: u16) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        Some(linux_proc::owns_loopback_listener(pid, local))
    }
    #[cfg(target_os = "macos")]
    {
        Some(macos_proc::owns_loopback_listener(pid, local))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (pid, local);
        None
    }
}

#[cfg(any(target_os = "linux", test))]
mod linux_proc {
    use std::{
        collections::HashSet,
        io::BufRead,
        net::{Ipv4Addr, Ipv6Addr},
    };

    #[cfg(target_os = "linux")]
    const MAX_PROC_FDS: usize = 4096;
    const MAX_PROC_NET_LINES: usize = 65_536;

    pub(super) fn parse_socket_inode(target: &str) -> Option<u64> {
        let inner = target.strip_prefix("socket:[")?.strip_suffix(']')?;
        if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let inode = inner.parse::<u64>().ok()?;
        (inode != 0).then_some(inode)
    }

    fn parse_ipv4_hex(hex: &str) -> Option<Ipv4Addr> {
        if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let raw = u32::from_str_radix(hex, 16).ok()?;
        Some(Ipv4Addr::from(raw.to_ne_bytes()))
    }

    fn parse_ipv6_hex(hex: &str) -> Option<Ipv6Addr> {
        if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut bytes = [0u8; 16];
        let (chunks, remainder) = hex.as_bytes().as_chunks::<8>();
        if !remainder.is_empty() {
            return None;
        }
        for (i, chunk) in chunks.iter().enumerate() {
            let word = u32::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
            bytes[i * 4..(i + 1) * 4].copy_from_slice(&word.to_ne_bytes());
        }
        Some(Ipv6Addr::from(bytes))
    }

    pub(super) fn line_matches_loopback_listener(
        line: &str,
        ipv6: bool,
        port: u16,
        inodes: &HashSet<u64>,
    ) -> bool {
        let mut cols = line.split_ascii_whitespace();
        let Some(sl) = cols.next() else {
            return false;
        };
        if !sl.ends_with(':') {
            return false;
        }
        let Some(local_addr) = cols.next() else {
            return false;
        };
        let Some(_rem_addr) = cols.next() else {
            return false;
        };
        let Some(state) = cols.next() else {
            return false;
        };
        // TCP_LISTEN is 0x0A in Linux /proc/net/tcp{,6}.
        if state.len() != 2 || !state.eq_ignore_ascii_case("0A") {
            return false;
        }
        let Some((addr_hex, port_hex)) = local_addr.split_once(':') else {
            return false;
        };
        if port_hex.len() != 4 || !port_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let Ok(parsed_port) = u16::from_str_radix(port_hex, 16) else {
            return false;
        };
        if parsed_port != port {
            return false;
        }
        let is_loopback = if ipv6 {
            parse_ipv6_hex(addr_hex).is_some_and(|ip| {
                ip == Ipv6Addr::LOCALHOST || ip.to_ipv4_mapped() == Some(Ipv4Addr::LOCALHOST)
            })
        } else {
            parse_ipv4_hex(addr_hex) == Some(Ipv4Addr::LOCALHOST)
        };
        if !is_loopback {
            return false;
        }
        // Remaining columns: tx:rx (4), tr:tm->when (5), retrnsmt (6), uid (7), timeout (8), inode (9).
        let Some(inode_str) = cols.nth(5) else {
            return false;
        };
        if inode_str.is_empty() || !inode_str.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(inode) = inode_str.parse::<u64>() else {
            return false;
        };
        inode != 0 && inodes.contains(&inode)
    }

    pub(super) fn table_has_owned_listener<R: BufRead>(
        reader: R,
        ipv6: bool,
        port: u16,
        inodes: &HashSet<u64>,
    ) -> bool {
        if inodes.is_empty() {
            return false;
        }
        for line in reader.lines().take(MAX_PROC_NET_LINES) {
            let Ok(line) = line else {
                break;
            };
            if line_matches_loopback_listener(&line, ipv6, port, inodes) {
                return true;
            }
        }
        false
    }

    #[cfg(target_os = "linux")]
    fn read_socket_inodes(pid: u32) -> HashSet<u64> {
        let mut inodes = HashSet::new();
        if pid == 0 {
            return inodes;
        }
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return inodes;
        };
        for entry in entries.take(MAX_PROC_FDS) {
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            if let Some(inode) = target.to_str().and_then(parse_socket_inode) {
                inodes.insert(inode);
            }
        }
        inodes
    }

    #[cfg(target_os = "linux")]
    fn file_has_owned_listener(path: &str, ipv6: bool, port: u16, inodes: &HashSet<u64>) -> bool {
        let Ok(file) = std::fs::File::open(path) else {
            return false;
        };
        table_has_owned_listener(std::io::BufReader::new(file), ipv6, port, inodes)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn owns_loopback_listener(pid: u32, local: u16) -> bool {
        let inodes = read_socket_inodes(pid);
        if inodes.is_empty() {
            return false;
        }
        file_has_owned_listener("/proc/net/tcp", false, local, &inodes)
            || file_has_owned_listener("/proc/net/tcp6", true, local, &inodes)
    }
}

#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
mod macos_proc {
    use std::net::{Ipv4Addr, Ipv6Addr};

    // XNU `<sys/proc_info.h>` constants and ABI layouts for `PROC_PIDFDSOCKETINFO`.
    pub(super) const PROC_PIDFDSOCKETINFO: i32 = 3;
    pub(super) const SOCKINFO_TCP: i32 = 2;
    pub(super) const TSI_S_LISTEN: i32 = 1;
    pub(super) const INI_IPV4: u8 = 0x1;
    pub(super) const INI_IPV6: u8 = 0x2;
    #[cfg(target_os = "macos")]
    const MAX_PROC_FDS: usize = 4096;

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct ProcFileInfo {
        pub fi_openflags: u32,
        pub fi_status: u32,
        pub fi_offset: i64,
        pub fi_type: i32,
        pub fi_guardflags: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct VinfoStat {
        pub vst_dev: u32,
        pub vst_mode: u16,
        pub vst_nlink: u16,
        pub vst_ino: u64,
        pub vst_uid: u32,
        pub vst_gid: u32,
        pub vst_atime: i64,
        pub vst_atimensec: i64,
        pub vst_mtime: i64,
        pub vst_mtimensec: i64,
        pub vst_ctime: i64,
        pub vst_ctimensec: i64,
        pub vst_birthtime: i64,
        pub vst_birthtimensec: i64,
        pub vst_size: i64,
        pub vst_blocks: i64,
        pub vst_blksize: i32,
        pub vst_flags: u32,
        pub vst_gen: u32,
        pub vst_rdev: u32,
        pub vst_qspare: [i64; 2],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct SockbufInfo {
        pub sbi_cc: u32,
        pub sbi_hiwat: u32,
        pub sbi_mbcnt: u32,
        pub sbi_mbmax: u32,
        pub sbi_lowat: u32,
        pub sbi_flags: i16,
        pub sbi_timeo: i16,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct In4In6Addr {
        pub i46a_pad32: [u32; 3],
        pub i46a_addr4: [u8; 4],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) union InAddrUnion {
        pub ina_46: In4In6Addr,
        pub ina_6: [u8; 16],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct InSockInfoV4 {
        pub in4_tos: u8,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct InSockInfoV6 {
        pub in6_hlim: u8,
        pub in6_cksum: i32,
        pub in6_ifindex: u16,
        pub in6_hops: i16,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct InSockInfo {
        pub insi_fport: i32,
        pub insi_lport: i32,
        pub insi_gencnt: u64,
        pub insi_flags: u32,
        pub insi_flow: u32,
        pub insi_vflag: u8,
        pub insi_ip_ttl: u8,
        pub rfu_1: u32,
        pub insi_faddr: InAddrUnion,
        pub insi_laddr: InAddrUnion,
        pub insi_v4: InSockInfoV4,
        pub insi_v6: InSockInfoV6,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct TcpSockInfo {
        pub tcpsi_ini: InSockInfo,
        pub tcpsi_state: i32,
        pub tcpsi_timer: [i32; 4],
        pub tcpsi_mss: i32,
        pub tcpsi_flags: u32,
        pub rfu_1: u32,
        pub tcpsi_tp: u64,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) union SoiProto {
        pub pri_tcp: TcpSockInfo,
        // Largest member of XNU's `soi_proto` is `struct un_sockinfo` (528 bytes, align 8).
        pub _pad: [u64; 528 / 8],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct SocketInfo {
        pub soi_stat: VinfoStat,
        pub soi_so: u64,
        pub soi_pcb: u64,
        pub soi_type: i32,
        pub soi_protocol: i32,
        pub soi_family: i32,
        pub soi_options: i16,
        pub soi_linger: i16,
        pub soi_state: i16,
        pub soi_qlen: i16,
        pub soi_incqlen: i16,
        pub soi_qlimit: i16,
        pub soi_timeo: i16,
        pub soi_error: u16,
        pub soi_oobmark: u32,
        pub soi_rcv: SockbufInfo,
        pub soi_snd: SockbufInfo,
        pub soi_kind: i32,
        pub rfu_1: u32,
        pub soi_proto: SoiProto,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub(super) struct SocketFdInfo {
        pub pfi: ProcFileInfo,
        pub psi: SocketInfo,
    }

    const _: () = {
        assert!(std::mem::size_of::<ProcFileInfo>() == 24);
        assert!(std::mem::size_of::<VinfoStat>() == 136);
        assert!(std::mem::size_of::<SockbufInfo>() == 24);
        assert!(std::mem::size_of::<InSockInfo>() == 80);
        assert!(std::mem::size_of::<TcpSockInfo>() == 120);
        assert!(std::mem::size_of::<SoiProto>() == 528);
        assert!(std::mem::size_of::<SocketInfo>() == 768);
        assert!(std::mem::size_of::<SocketFdInfo>() == 792);
        assert!(std::mem::offset_of!(SocketFdInfo, psi) == 24);
        assert!(std::mem::offset_of!(SocketInfo, soi_type) == 152);
        assert!(std::mem::offset_of!(SocketInfo, soi_family) == 160);
        assert!(std::mem::offset_of!(SocketInfo, soi_kind) == 232);
        assert!(std::mem::offset_of!(SocketInfo, soi_proto) == 240);
        assert!(std::mem::offset_of!(InSockInfo, insi_lport) == 4);
        assert!(std::mem::offset_of!(InSockInfo, insi_vflag) == 24);
        assert!(std::mem::offset_of!(InSockInfo, insi_laddr) == 48);
        assert!(std::mem::offset_of!(TcpSockInfo, tcpsi_state) == 80);
    };

    pub(super) fn socket_fdinfo_matches_loopback_listener(
        info: &SocketFdInfo,
        local: u16,
        af_inet: i32,
        af_inet6: i32,
        sock_stream: i32,
    ) -> bool {
        let psi = &info.psi;
        if psi.soi_kind != SOCKINFO_TCP || psi.soi_type != sock_stream {
            return false;
        }
        // SAFETY: `soi_kind == SOCKINFO_TCP` selects `pri_tcp`.
        let tcp = unsafe { &psi.soi_proto.pri_tcp };
        if tcp.tcpsi_state != TSI_S_LISTEN {
            return false;
        }
        let Ok(raw_port) = u16::try_from(tcp.tcpsi_ini.insi_lport) else {
            return false;
        };
        if u16::from_be(raw_port) != local {
            return false;
        }
        if psi.soi_family == af_inet {
            if (tcp.tcpsi_ini.insi_vflag & INI_IPV4) == 0 {
                return false;
            }
            // SAFETY: `AF_INET` + `INI_IPV4` selects `ina_46`.
            let addr4 = unsafe { tcp.tcpsi_ini.insi_laddr.ina_46.i46a_addr4 };
            Ipv4Addr::from(addr4) == Ipv4Addr::LOCALHOST
        } else if psi.soi_family == af_inet6 {
            if (tcp.tcpsi_ini.insi_vflag & INI_IPV6) == 0 {
                return false;
            }
            // SAFETY: `AF_INET6` + `INI_IPV6` selects `ina_6`.
            let addr6 = unsafe { tcp.tcpsi_ini.insi_laddr.ina_6 };
            let ip = Ipv6Addr::from(addr6);
            ip == Ipv6Addr::LOCALHOST || ip.to_ipv4_mapped() == Some(Ipv4Addr::LOCALHOST)
        } else {
            false
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn owns_loopback_listener(pid: u32, local: u16) -> bool {
        let Ok(pid) = libc::c_int::try_from(pid) else {
            return false;
        };
        if pid <= 0 {
            return false;
        }
        let needed =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return false;
        }
        let fd_size = std::mem::size_of::<libc::proc_fdinfo>();
        let count = (needed as usize / fd_size)
            .saturating_add(32)
            .min(MAX_PROC_FDS);
        let Some(buf_bytes) = count
            .checked_mul(fd_size)
            .and_then(|n| libc::c_int::try_from(n).ok())
        else {
            return false;
        };
        let mut fds = Vec::<libc::proc_fdinfo>::with_capacity(count);
        fds.resize_with(count, || unsafe { std::mem::zeroed() });
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                buf_bytes,
            )
        };
        if written <= 0 {
            return false;
        }
        let returned = (written as usize / fd_size).min(fds.len());
        let info_size = std::mem::size_of::<SocketFdInfo>() as libc::c_int;
        for fd in &fds[..returned] {
            if fd.proc_fdtype != libc::PROX_FDTYPE_SOCKET as u32 {
                continue;
            }
            let mut info: SocketFdInfo = unsafe { std::mem::zeroed() };
            let got = unsafe {
                libc::proc_pidfdinfo(
                    pid,
                    fd.proc_fd,
                    PROC_PIDFDSOCKETINFO,
                    (&raw mut info).cast(),
                    info_size,
                )
            };
            if got == info_size
                && socket_fdinfo_matches_loopback_listener(
                    &info,
                    local,
                    libc::AF_INET,
                    libc::AF_INET6,
                    libc::SOCK_STREAM,
                )
            {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashSet,
        io,
        net::{Ipv4Addr, Ipv6Addr, TcpListener},
    };

    fn encode_proc_ipv4(ip: Ipv4Addr) -> String {
        format!("{:08X}", u32::from_ne_bytes(ip.octets()))
    }

    fn encode_proc_ipv6(ip: Ipv6Addr) -> String {
        let octets = ip.octets();
        let mut out = String::with_capacity(32);
        for &chunk in octets.as_chunks::<4>().0 {
            let word = u32::from_ne_bytes(chunk);
            out.push_str(&format!("{word:08X}"));
        }
        out
    }

    fn proc_line(sl: &str, addr: &str, port: &str, state: &str, inode: &str) -> String {
        format!(
            "  {sl} {addr}:{port} 00000000:0000 {state} 00000000:00000000 00:00000000 00000000 1000 0 {inode} 1 0000000000000000 100 0 0 10 0"
        )
    }

    #[test]
    fn parse_socket_inode_rejects_zero_and_malformed_links() {
        use linux_proc::parse_socket_inode;

        assert_eq!(parse_socket_inode("socket:[12345]"), Some(12345));
        assert_eq!(parse_socket_inode("socket:[1]"), Some(1));
        assert_eq!(parse_socket_inode("socket:[0]"), None);
        for bad in [
            "",
            "socket:[]",
            "socket:[-1]",
            "socket:[+1]",
            "socket:[12a]",
            "socket:[123]extra",
            "pipe:[12345]",
            "anon_inode:[eventpoll]",
            "/dev/null",
        ] {
            assert_eq!(parse_socket_inode(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn proc_net_tcp_parser_checks_loopback_state_port_and_inode() {
        use linux_proc::{line_matches_loopback_listener, table_has_owned_listener};

        let loopback_hex = encode_proc_ipv4(Ipv4Addr::LOCALHOST);
        #[cfg(target_endian = "little")]
        assert_eq!(loopback_hex, "0100007F");

        let owned: HashSet<u64> = [42_424].into_iter().collect();

        // Exact IPv4 loopback, TCP_LISTEN (0A), non-palindromic port 8080 (0x1F90).
        let valid = proc_line("0:", &loopback_hex, "1F90", "0A", "42424");
        assert!(line_matches_loopback_listener(&valid, false, 8080, &owned));
        // Lowercase hex is accepted too.
        let valid_lower = proc_line("1:", &loopback_hex.to_lowercase(), "1f90", "0a", "42424");
        assert!(line_matches_loopback_listener(
            &valid_lower,
            false,
            8080,
            &owned
        ));

        // Port hex endianness: 1F90 is 8080, never byte-swapped 0x901F (36895).
        assert!(!line_matches_loopback_listener(
            &valid, false, 0x901F, &owned
        ));
        let port80 = proc_line("0:", &loopback_hex, "0050", "0A", "42424");
        assert!(line_matches_loopback_listener(&port80, false, 80, &owned));
        assert!(!line_matches_loopback_listener(
            &port80, false, 0x5000, &owned
        ));

        // Non-loopback and other 127/8 addresses are rejected.
        for other_ip in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::new(127, 0, 0, 2),
            Ipv4Addr::new(127, 0, 2, 2),
            Ipv4Addr::new(192, 168, 1, 10),
        ] {
            let line = proc_line("0:", &encode_proc_ipv4(other_ip), "1F90", "0A", "42424");
            assert!(
                !line_matches_loopback_listener(&line, false, 8080, &owned),
                "should reject {other_ip}"
            );
        }

        // Non-LISTEN states are rejected.
        for state in ["00", "01", "02", "03", "04", "06", "07", "0B", "A", "00A"] {
            let line = proc_line("0:", &loopback_hex, "1F90", state, "42424");
            assert!(
                !line_matches_loopback_listener(&line, false, 8080, &owned),
                "should reject state {state}"
            );
        }

        // Zero inode is always rejected, even if 0 were present in the set.
        let zero_set: HashSet<u64> = [0, 42_424].into_iter().collect();
        let zero_inode = proc_line("0:", &loopback_hex, "1F90", "0A", "0");
        assert!(!line_matches_loopback_listener(
            &zero_inode,
            false,
            8080,
            &zero_set
        ));

        // Wrong inode is rejected.
        let wrong_inode = proc_line("0:", &loopback_hex, "1F90", "0A", "99999");
        assert!(!line_matches_loopback_listener(
            &wrong_inode,
            false,
            8080,
            &owned
        ));

        // Malformed lines are rejected without panicking.
        for bad in [
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode",
            "",
            "0 0100007F:1F90 00000000:0000 0A 0:0 0:0 0 1000 0 42424",
            "0: 0100007F1F90 00000000:0000 0A 0:0 0:0 0 1000 0 42424",
            "0: 0100007:1F90 00000000:0000 0A 0:0 0:0 0 1000 0 42424",
            "0: 0100007F:+F90 00000000:0000 0A 0:0 0:0 0 1000 0 42424",
            "0: 0100007F:1F9 00000000:0000 0A 0:0 0:0 0 1000 0 42424",
            "0: 0100007F:1F90 00000000:0000 0A 0:0 0:0 0 1000 0",
            "0: 0100007F:1F90 00000000:0000 0A 0:0 0:0 0 1000 0 notaninode",
            "0: 0100007F:1F90 00000000:0000 0A 0:0 0:0 0 1000 0 +42424",
        ] {
            assert!(
                !line_matches_loopback_listener(bad, false, 8080, &owned),
                "should reject malformed line {bad:?}"
            );
        }

        // Table scan skips header and non-matching entries and finds owned row.
        let table = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             {wrong_inode}\n\
             {zero_inode}\n\
             {valid}\n"
        );
        assert!(table_has_owned_listener(
            table.as_bytes(),
            false,
            8080,
            &owned
        ));
        assert!(!table_has_owned_listener(
            table.as_bytes(),
            false,
            8080,
            &HashSet::new()
        ));
    }

    #[test]
    fn proc_net_tcp6_parser_checks_ipv6_loopback_and_rejects_wildcards() {
        use linux_proc::line_matches_loopback_listener;

        let lo6 = encode_proc_ipv6(Ipv6Addr::LOCALHOST);
        #[cfg(target_endian = "little")]
        assert_eq!(lo6, "00000000000000000000000001000000");

        let mapped_lo = encode_proc_ipv6(Ipv4Addr::LOCALHOST.to_ipv6_mapped());
        #[cfg(target_endian = "little")]
        assert_eq!(mapped_lo, "0000000000000000FFFF00000100007F");

        let owned: HashSet<u64> = [77_777].into_iter().collect();

        let valid_v6 = proc_line("0:", &lo6, "1F90", "0A", "77777");
        assert!(line_matches_loopback_listener(
            &valid_v6, true, 8080, &owned
        ));
        assert!(!line_matches_loopback_listener(
            &valid_v6, true, 0x901F, &owned
        ));

        let valid_mapped = proc_line("1:", &mapped_lo, "1F90", "0A", "77777");
        assert!(line_matches_loopback_listener(
            &valid_mapped,
            true,
            8080,
            &owned
        ));

        for other_ip in [
            Ipv6Addr::UNSPECIFIED,
            Ipv4Addr::UNSPECIFIED.to_ipv6_mapped(),
            Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 2),
            Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1),
        ] {
            let line = proc_line("0:", &encode_proc_ipv6(other_ip), "1F90", "0A", "77777");
            assert!(
                !line_matches_loopback_listener(&line, true, 8080, &owned),
                "should reject {other_ip}"
            );
        }

        let established = proc_line("0:", &lo6, "1F90", "01", "77777");
        assert!(!line_matches_loopback_listener(
            &established,
            true,
            8080,
            &owned
        ));
        let zero_inode = proc_line("0:", &lo6, "1F90", "0A", "0");
        assert!(!line_matches_loopback_listener(
            &zero_inode,
            true,
            8080,
            &[0, 77_777].into_iter().collect()
        ));
    }

    #[test]
    fn macos_socket_fdinfo_matcher_checks_loopback_listen_and_port_endianness() {
        use macos_proc::{
            INI_IPV4, INI_IPV6, SOCKINFO_TCP, SocketFdInfo, TSI_S_LISTEN,
            socket_fdinfo_matches_loopback_listener,
        };

        const AF_INET: i32 = 2;
        const AF_INET6: i32 = 30;
        const SOCK_STREAM: i32 = 1;

        let make_tcp_v4 = |addr: [u8; 4], port_be: i32, state: i32| -> SocketFdInfo {
            let mut info: SocketFdInfo = unsafe { std::mem::zeroed() };
            info.psi.soi_kind = SOCKINFO_TCP;
            info.psi.soi_type = SOCK_STREAM;
            info.psi.soi_family = AF_INET;
            info.psi.soi_proto.pri_tcp.tcpsi_state = state;
            info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_vflag = INI_IPV4;
            info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_lport = port_be;
            info.psi
                .soi_proto
                .pri_tcp
                .tcpsi_ini
                .insi_laddr
                .ina_46
                .i46a_addr4 = addr;
            info
        };

        let port_be = i32::from(8080u16.to_be());
        let valid_v4 = make_tcp_v4([127, 0, 0, 1], port_be, TSI_S_LISTEN);
        assert!(socket_fdinfo_matches_loopback_listener(
            &valid_v4,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
        // Wrong port / byte-swapped port rejected.
        assert!(!socket_fdinfo_matches_loopback_listener(
            &valid_v4,
            8080u16.swap_bytes(),
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
        // Negative / out-of-range insi_lport rejected.
        let neg_port = make_tcp_v4([127, 0, 0, 1], -1, TSI_S_LISTEN);
        assert!(!socket_fdinfo_matches_loopback_listener(
            &neg_port,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
        // Non-loopback IPv4 rejected.
        for addr in [[0, 0, 0, 0], [127, 0, 0, 2], [192, 168, 1, 1]] {
            let bad = make_tcp_v4(addr, port_be, TSI_S_LISTEN);
            assert!(!socket_fdinfo_matches_loopback_listener(
                &bad,
                8080,
                AF_INET,
                AF_INET6,
                SOCK_STREAM
            ));
        }
        // Non-LISTEN state rejected.
        let established = make_tcp_v4([127, 0, 0, 1], port_be, 4);
        assert!(!socket_fdinfo_matches_loopback_listener(
            &established,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
        // Non-TCP kind and non-STREAM type rejected.
        let mut not_tcp = valid_v4;
        not_tcp.psi.soi_kind = 1;
        assert!(!socket_fdinfo_matches_loopback_listener(
            &not_tcp,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
        let mut not_stream = valid_v4;
        not_stream.psi.soi_type = 2;
        assert!(!socket_fdinfo_matches_loopback_listener(
            &not_stream,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));

        // IPv6 ::1 and IPv4-mapped ::ffff:127.0.0.1 accepted; wildcard :: rejected.
        let make_tcp_v6 = |addr: [u8; 16]| -> SocketFdInfo {
            let mut info: SocketFdInfo = unsafe { std::mem::zeroed() };
            info.psi.soi_kind = SOCKINFO_TCP;
            info.psi.soi_type = SOCK_STREAM;
            info.psi.soi_family = AF_INET6;
            info.psi.soi_proto.pri_tcp.tcpsi_state = TSI_S_LISTEN;
            info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_vflag = INI_IPV6;
            info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_lport = port_be;
            info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_laddr.ina_6 = addr;
            info
        };
        let lo6 = make_tcp_v6(Ipv6Addr::LOCALHOST.octets());
        assert!(socket_fdinfo_matches_loopback_listener(
            &lo6,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
        let mapped = make_tcp_v6(Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets());
        assert!(socket_fdinfo_matches_loopback_listener(
            &mapped,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
        let any6 = make_tcp_v6(Ipv6Addr::UNSPECIFIED.octets());
        assert!(!socket_fdinfo_matches_loopback_listener(
            &any6,
            8080,
            AF_INET,
            AF_INET6,
            SOCK_STREAM
        ));
    }

    #[test]
    fn owns_loopback_listener_matches_this_process_without_probing() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        if SUPPORTS_OWNERSHIP_CHECK {
            assert_eq!(owns_loopback_listener(std::process::id(), port), Some(true));
            assert_eq!(owns_loopback_listener(0, port), Some(false));
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        } else {
            assert_eq!(owns_loopback_listener(std::process::id(), port), None);
        }
    }
}
