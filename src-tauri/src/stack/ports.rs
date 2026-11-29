//! The port book (docs/hive.md §6.9): which `{port}`/`{port2}` each running copy was given.
//!
//! In memory only: after a restart nothing runs, so nothing holds a port. A port is given only
//! when it is unbooked, bindable on both loopbacks (probed by binding and closing at once; nothing
//! is ever killed to free one), and never one of maiTerm's own: its MCP server (which also serves
//! the MCP proxy and the browser link), maiLink, or the other maiTerms' (`instance::RESERVED_PORTS`,
//! 8765 among them).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::time::Duration;

/// A service with no port on record scans up from Vite's.
pub const DEFAULT_BASE: u16 = 5173;
const TRIES: u16 = 200;
/// A closed loopback port refuses at once; this only bounds a listener too busy to accept.
const PROBE_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Debug, Default)]
pub struct PortBook {
    /// Copy key → its ports, while booked.
    booked: HashMap<String, Vec<u16>>,
    /// Copy key → the ports it last had, tried first next time so a restart keeps its address.
    last: HashMap<String, Vec<u16>>,
}

impl PortBook {
    fn held_by_other(&self, key: &str, port: u16) -> bool {
        self.booked.iter().any(|(k, ps)| k != key && ps.contains(&port))
    }

    /// `n` ports for `key`. A copy that holds ports keeps them (its own process may be the one
    /// bound to them); otherwise its last ports if still free, then a scan of `TRIES` ports from
    /// `base` (`own`, the service's own folder) or `base + 1` (any other copy, which must not
    /// take the address the own copy is known by).
    pub fn take(&mut self, key: &str, n: usize, base: u16, own: bool, forbidden: &[u16], free: impl Fn(u16) -> bool) -> Result<Vec<u16>, String> {
        let mut chosen: Vec<u16> = self.booked.get(key).map(|ps| ps.iter().copied().take(n).collect()).unwrap_or_default();
        let usable = |p: u16, chosen: &[u16]| p >= 1024 && !forbidden.contains(&p) && !chosen.contains(&p) && !self.held_by_other(key, p);
        let start = if own { base } else { base.saturating_add(1) }.max(1024);
        while chosen.len() < n {
            let i = chosen.len();
            let remembered = self.last.get(key).and_then(|ps| ps.get(i)).copied().filter(|&p| usable(p, &chosen) && free(p));
            let found = remembered.or_else(|| {
                (0..TRIES).filter_map(|k| start.checked_add(k)).find(|&p| usable(p, &chosen) && free(p))
            });
            match found {
                Some(p) => chosen.push(p),
                None => {
                    return Err(format!(
                        "no free port from {start} to {}: every one is taken or maiTerm's own",
                        start.saturating_add(TRIES - 1)
                    ))
                }
            }
        }
        self.booked.insert(key.to_string(), chosen.clone());
        self.last.insert(key.to_string(), chosen.clone());
        Ok(chosen)
    }

    /// Free a copy's ports; it is still offered them first next time. False if it held none.
    pub fn release(&mut self, key: &str) -> bool {
        self.booked.remove(key).is_some()
    }
}

static BOOK: Mutex<Option<PortBook>> = Mutex::new(None);

fn with_book<R>(f: impl FnOnce(&mut PortBook) -> R) -> R {
    let mut guard = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(PortBook::default))
}

/// `PortBook::take` on the process's book, probing for real.
pub fn take(key: &str, n: usize, base: u16, own: bool, forbidden: &[u16]) -> Result<Vec<u16>, String> {
    with_book(|b| b.take(key, n, base, own, forbidden, bindable))
}

pub fn release(key: &str) -> bool {
    with_book(|b| b.release(key))
}

/// The ports `key` holds now: a job's sandbox opens exactly these on loopback (docs/hive.md §6.8).
pub fn held(key: &str) -> Vec<u16> {
    with_book(|b| b.booked.get(key).cloned().unwrap_or_default())
}

/// Free on 127.0.0.1 and on ::1: nothing answers a connect there, and both bind. The connect is
/// what sees a wildcard listener (`*:P`, Node's default `::`): std binds with SO_REUSEADDR, which
/// on macOS lets a loopback bind succeed beside one. A machine with no IPv6 loopback can't have
/// anything bound there, so "address not available" passes.
pub fn bindable(port: u16) -> bool {
    let answers = |ip: IpAddr| TcpStream::connect_timeout(&SocketAddr::new(ip, port), PROBE_TIMEOUT).is_ok();
    if answers(Ipv4Addr::LOCALHOST.into()) || answers(Ipv6Addr::LOCALHOST.into()) {
        return false;
    }
    if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err() {
        return false;
    }
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(_) => true,
        Err(e) => e.kind() == std::io::ErrorKind::AddrNotAvailable,
    }
}

/// maiTerm's own ports, never given to a copy.
pub fn forbidden(mcp_port: Option<u16>, mailink_port: Option<u16>) -> Vec<u16> {
    let mut out: Vec<u16> = crate::instance::RESERVED_PORTS.to_vec();
    out.extend(mcp_port);
    out.extend(mailink_port);
    out
}

/// What process is currently listening on a local TCP port (pre-start port conflict check).
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct PortListener {
    pub port: u16,
    /// Listening PID, or `0` when a listener holds the port (e.g. owned by another user) and
    /// cannot be inspected by our user.
    pub pid: u32,
    /// Executable basename (e.g. `"mysqld"`, `"postgres"`, `"node"`, or `"another process"`).
    pub process: String,
    /// Full command line, when readable.
    pub command: String,
    /// True when the listener (or an ancestor) belongs to a live maiTerm service or terminal tab
    /// across any window.
    #[serde(default)]
    pub owned_by_maiterm: bool,
    /// If `owned_by_maiterm` and attributable to a live Stack service copy, its copy key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_copy_key: Option<String>,
}

#[cfg(unix)]
fn parse_lsof_pc(text: &str) -> Option<(u32, String)> {
    let mut pid: Option<u32> = None;
    let mut comm = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            if pid.is_some() {
                break;
            }
            if let Ok(p) = rest.trim().parse::<u32>() {
                if p > 0 {
                    pid = Some(p);
                }
            }
        } else if let Some(rest) = line.strip_prefix('c') {
            if pid.is_some() && comm.is_empty() {
                comm = rest.trim().to_string();
            }
        }
    }
    pid.map(|p| (p, comm))
}

#[cfg(target_os = "linux")]
fn parse_ss_pid(text: &str) -> Option<u32> {
    for line in text.lines() {
        if let Some(pos) = line.find("pid=") {
            let digits: String = line[pos + 4..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(p) = digits.parse::<u32>() {
                if p > 0 {
                    return Some(p);
                }
            }
        }
    }
    None
}

#[cfg(unix)]
fn command_for_pid(pid: u32) -> Option<String> {
    let mut cmd = crate::util::proc::command("ps");
    cmd.args(["-p", &pid.to_string(), "-o", "command="]);
    let out = crate::util::proc::output_timeout(&mut cmd, Duration::from_secs(2)).ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn process_basename(command: &str, fallback: &str) -> String {
    let from_cmd = command
        .split_whitespace()
        .next()
        .and_then(|t| std::path::Path::new(t).file_name())
        .and_then(|n| n.to_str())
        .map(|s| s.trim_start_matches('-'))
        .filter(|s| !s.is_empty());
    if let Some(name) = from_cmd {
        return name.to_string();
    }
    if !fallback.is_empty() {
        return fallback.to_string();
    }
    "another process".to_string()
}

/// Inspect whether anything is currently listening on `port`.
///
/// Fast-path: when `bindable(port)` succeeds, returns `None` immediately with zero subprocesses.
/// Only spawns a listener lookup (`lsof`/`ss`/`netstat`) when the port is actually held.
pub fn find_port_listener(port: u16) -> Option<PortListener> {
    if port == 0 || bindable(port) {
        return None;
    }

    #[cfg(unix)]
    {
        let mut found: Option<(u32, String)> = None;
        #[cfg(target_os = "linux")]
        {
            let mut ss = crate::util::proc::command("ss");
            ss.args(["-H", "-ltnp", &format!("sport = :{port}")]);
            if let Ok(out) = crate::util::proc::output_timeout(&mut ss, Duration::from_secs(2)) {
                if out.status.success() {
                    if let Some(pid) = parse_ss_pid(&String::from_utf8_lossy(&out.stdout)) {
                        found = Some((pid, String::new()));
                    }
                }
            }
        }
        if found.is_none() {
            let mut lsof = crate::util::proc::command("lsof");
            lsof.args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-F", "pc"]);
            if let Ok(out) = crate::util::proc::output_timeout(&mut lsof, Duration::from_secs(2)) {
                found = parse_lsof_pc(&String::from_utf8_lossy(&out.stdout));
            }
        }
        if let Some((pid, comm)) = found {
            let command = command_for_pid(pid).unwrap_or_default();
            let process = process_basename(&command, &comm);
            return Some(PortListener {
                port,
                pid,
                process,
                command,
                owned_by_maiterm: false,
                owner_copy_key: None,
            });
        }
        Some(PortListener {
            port,
            pid: 0,
            process: "another process".to_string(),
            command: String::new(),
            owned_by_maiterm: false,
            owner_copy_key: None,
        })
    }

    #[cfg(windows)]
    {
        // Query both IPv4 (`tcp`) and IPv6 (`tcpv6`) so Node/Vite `[::]` listeners are found too.
        let needle = format!(":{port}");
        for proto in ["tcp", "tcpv6"] {
            let mut ns = crate::util::proc::command("netstat");
            ns.args(["-ano", "-p", proto]);
            if let Ok(out) = crate::util::proc::output_timeout(&mut ns, Duration::from_secs(2)) {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let cols: Vec<&str> = line.split_whitespace().collect();
                    if cols.len() >= 5
                        && cols[3].eq_ignore_ascii_case("LISTENING")
                        && cols[1].ends_with(&needle)
                    {
                        if let Ok(pid) = cols[4].parse::<u32>() {
                            if pid > 0 {
                                use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
                                let mut sys = System::new();
                                let refresh = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
                                sys.refresh_processes_specifics(
                                    ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
                                    true,
                                    refresh,
                                );
                                let (process, command) = sys
                                    .process(Pid::from_u32(pid))
                                    .map(|p| {
                                        let cmd = p
                                            .cmd()
                                            .iter()
                                            .map(|s| s.to_string_lossy().into_owned())
                                            .collect::<Vec<_>>()
                                            .join(" ");
                                        let name = p.name().to_string_lossy().into_owned();
                                        (process_basename(&cmd, &name), cmd)
                                    })
                                    .unwrap_or_else(|| ("another process".to_string(), String::new()));
                                return Some(PortListener {
                                    port,
                                    pid,
                                    process,
                                    command,
                                    owned_by_maiterm: false,
                                    owner_copy_key: None,
                                });
                            }
                        }
                    }
                }
            }
        }
        Some(PortListener {
            port,
            pid: 0,
            process: "another process".to_string(),
            command: String::new(),
            owned_by_maiterm: false,
            owner_copy_key: None,
        })
    }
}

/// Stop a leftover service process holding `port`, after re-verifying that `pid` is STILL the
/// listener on `port` and is never maiTerm itself. Sends SIGTERM, waits up to 3 s for the port
/// to become bindable, then escalates to SIGKILL with a 1 s wait.
pub fn stop_leftover_listener(pid: u32, port: u16) -> Result<bool, String> {
    if pid <= 1 || pid == std::process::id() {
        return Err("refusing to signal that pid".to_string());
    }
    let Some(listener) = find_port_listener(port) else {
        return Ok(true);
    };
    if listener.pid != pid {
        return Err(format!(
            "port {port} is now held by {} (pid {}), not pid {pid}",
            listener.process, listener.pid
        ));
    }
    if matches!(listener.process.to_ascii_lowercase().as_str(), "aiterm" | "maiterm") {
        return Err("refusing to stop maiTerm".to_string());
    }

    #[cfg(unix)]
    {
        let pid_i = i32::try_from(pid).map_err(|_| "invalid pid".to_string())?;
        let self_pgid = unsafe { libc::getpgrp() };
        let pgid = unsafe { libc::getpgid(pid_i) };
        let signal_group = pgid == pid_i && pgid > 1 && pgid != self_pgid;
        let send = |sig: i32| unsafe {
            if signal_group {
                libc::kill(-pgid, sig)
            } else {
                libc::kill(pid_i, sig)
            }
        };
        if send(libc::SIGTERM) != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ESRCH) {
                return Err(format!("couldn't signal pid {pid}: {err}"));
            }
            return Ok(bindable(port));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if bindable(port) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = send(libc::SIGKILL);
        let kill_deadline = std::time::Instant::now() + Duration::from_secs(1);
        while std::time::Instant::now() < kill_deadline {
            if bindable(port) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(bindable(port))
    }

    #[cfg(not(unix))]
    {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        let mut sys = System::new();
        let target = Pid::from_u32(pid);
        sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
        let Some(proc) = sys.process(target) else {
            return Ok(bindable(port));
        };
        let _ = proc.kill_with(sysinfo::Signal::Term).unwrap_or_else(|| proc.kill());
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if bindable(port) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
        if let Some(proc) = sys.process(target) {
            let _ = proc.kill();
        }
        let kill_deadline = std::time::Instant::now() + Duration::from_secs(1);
        while std::time::Instant::now() < kill_deadline {
            if bindable(port) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(bindable(port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORBIDDEN: [u16; 3] = [1420, 8765, 27365];

    #[test]
    fn copies_never_share_a_port_and_skip_taken_and_forbidden_ones() {
        let mut book = PortBook::default();
        let taken = [5174u16, 5176];
        let free = |p: u16| !taken.contains(&p);
        assert_eq!(book.take("web", 1, 5173, true, &FORBIDDEN, free).unwrap(), vec![5173], "the own copy starts at its port");
        assert_eq!(book.take("web@branch:a", 1, 5173, false, &FORBIDDEN, free).unwrap(), vec![5175], "+1, and 5174 is bound");
        assert_eq!(book.take("web@branch:b", 2, 5173, false, &FORBIDDEN, free).unwrap(), vec![5177, 5178]);
        assert_eq!(book.take("api", 1, 8764, false, &FORBIDDEN, |_| true).unwrap(), vec![8766], "never 8765");
        assert_eq!(book.take("x", 1, 27364, true, &[27364, 27365], |_| true).unwrap(), vec![27366], "nor maiTerm's own");
    }

    #[test]
    fn a_booked_copy_keeps_its_ports_and_a_released_one_gets_them_back() {
        let mut book = PortBook::default();
        assert_eq!(book.take("web@branch:a", 1, 5173, false, &FORBIDDEN, |_| true).unwrap(), vec![5174]);
        // Its own server is bound there now: still its port.
        assert_eq!(book.take("web@branch:a", 1, 5173, false, &FORBIDDEN, |_| false).unwrap(), vec![5174]);
        assert!(book.release("web@branch:a"));
        assert!(!book.release("web@branch:a"));
        assert_eq!(book.take("web@branch:b", 1, 5173, false, &FORBIDDEN, |p| p != 5174).unwrap(), vec![5175]);
        assert_eq!(book.take("web@branch:a", 1, 5173, false, &FORBIDDEN, |_| true).unwrap(), vec![5174], "its last port, still free");
        book.release("web@branch:a");
        assert_eq!(book.take("web@branch:c", 1, 5173, false, &FORBIDDEN, |_| true).unwrap(), vec![5174], "released means free");
        assert_eq!(book.take("web@branch:a", 1, 5173, false, &FORBIDDEN, |_| true).unwrap(), vec![5176], "its last is someone else's now");
    }

    #[test]
    fn a_full_range_is_refused_and_the_top_never_wraps() {
        let mut book = PortBook::default();
        assert!(book.take("web", 1, 6000, false, &FORBIDDEN, |_| false).unwrap_err().contains("no free port"));
        assert_eq!(book.take("web", 1, 65535, true, &FORBIDDEN, |_| true).unwrap(), vec![65535]);
        assert!(book.take("api", 1, 65535, false, &FORBIDDEN, |_| true).is_err(), "65536 doesn't exist");
        assert_eq!(book.take("low", 1, 80, true, &FORBIDDEN, |_| true).unwrap(), vec![1024], "never a privileged port");
    }

    #[test]
    fn a_real_listener_is_never_offered() {
        let held = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(!bindable(port), "bound on 127.0.0.1");
        let mut book = PortBook::default();
        let got = book.take("web", 1, port, true, &FORBIDDEN, bindable).unwrap();
        assert_ne!(got[0], port);
        drop(held);
    }

    #[test]
    fn a_wildcard_listener_is_never_offered() {
        let v4 = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let p4 = v4.local_addr().unwrap().port();
        assert!(!bindable(p4), "held on 0.0.0.0");
        if let Ok(v6) = TcpListener::bind((Ipv6Addr::UNSPECIFIED, 0)) {
            let p6 = v6.local_addr().unwrap().port();
            assert!(!bindable(p6), "held on [::], as Node's listen(port) does");
            let mut book = PortBook::default();
            assert_ne!(book.take("web", 1, p6, true, &FORBIDDEN, bindable).unwrap()[0], p6);
        }
        let mut book = PortBook::default();
        assert_ne!(book.take("web", 1, p4, true, &FORBIDDEN, bindable).unwrap()[0], p4);
    }

    #[test]
    fn forbidden_always_holds_the_other_maiterms() {
        let f = forbidden(Some(40000), None);
        assert!(f.contains(&8765) && f.contains(&27365) && f.contains(&1420) && f.contains(&40000));
    }

    #[test]
    fn parse_lsof_pc_reads_first_pid_and_command() {
        #[cfg(unix)]
        {
            let sample = "p12345\ncmysqld\nn*:3306\np67890\ncother\n";
            assert_eq!(parse_lsof_pc(sample), Some((12345, "mysqld".to_string())));
            assert_eq!(parse_lsof_pc(""), None);
        }
    }

    #[test]
    fn find_port_listener_detects_bound_port_and_refuses_stopping_self() {
        // Pick an ephemeral port that is genuinely free on both IPv4 and IPv6 so releasing it
        // cannot be shadowed by an unrelated IPv6 listener on the same port.
        let (held, port) = (0..16)
            .find_map(|_| {
                let l = TcpListener::bind(("127.0.0.1", 0)).ok()?;
                let p = l.local_addr().ok()?.port();
                let v6_ok = match TcpListener::bind((Ipv6Addr::LOCALHOST, p)) {
                    Ok(_) => true,
                    Err(e) => e.kind() == std::io::ErrorKind::AddrNotAvailable,
                };
                v6_ok.then_some((l, p))
            })
            .expect("find dual-stack-free ephemeral port");
        let found = find_port_listener(port).expect("listener must be reported for bound port");
        assert_eq!(found.port, port);
        // Never allow stopping self or a mismatched pid.
        assert!(stop_leftover_listener(std::process::id(), port).is_err());
        assert!(stop_leftover_listener(1, port).is_err());
        drop(held);
        // Under parallel `cargo test`, a sibling thread mid-`fork()` can briefly hold the
        // `FD_CLOEXEC` socket fd until its child calls `exec()`, so allow a short settle window.
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while find_port_listener(port).is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(find_port_listener(port).is_none(), "released port must report no listener");
    }

    #[cfg(unix)]
    #[test]
    fn stop_leftover_listener_stops_child_holding_ephemeral_port() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        if Command::new("python3").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_err() {
            return;
        }
        let py = "import signal, socket, sys, time\nsignal.signal(signal.SIGHUP, signal.SIG_IGN)\ns = socket.socket()\ns.bind(('127.0.0.1', 0))\ns.listen(1)\nprint(s.getsockname()[1], flush=True)\ntime.sleep(30)\n";
        let mut cmd = Command::new("python3");
        cmd.args(["-c", py]).stdout(Stdio::piped()).stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = cmd.spawn().expect("spawn python listener");
        let child_pid = child.id();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port: u16 = line.trim().parse().expect("ephemeral port");

        let found = find_port_listener(port).expect("listener must be detected");
        assert_eq!(found.port, port);
        // On sandboxed runs where lsof can inspect our own child, verify full stop flow.
        if found.pid == child_pid {
            assert!(stop_leftover_listener(child_pid + 1, port).is_err(), "mismatched pid must be refused");
            assert!(stop_leftover_listener(child_pid, port).unwrap(), "leftover listener must be stopped");
            let _ = child.wait();
            assert!(bindable(port), "port must be free after stop_leftover_listener");
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
