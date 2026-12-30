use std::sync::Arc;

use tauri::Emitter;

use crate::state::AppState;
use crate::util::ssh_words::bridge_key;

/// The maiTerm-owned ControlMaster socket for a bridge host. The tunnel becomes the master;
/// short-lived clients (transcript-mirror fetches, scp) mux over it with `ControlMaster=no`
/// — no re-auth, tens of ms per command. Deliberately NOT the user's `~/.ssh/master-*`
/// namespace: a maiTerm connection owning the user's socket once broke their own
/// `ssh <host>` when it died ("mux_client_request_session: Session open refused by peer").
/// Lives under `~/.maiterm` (dev/prod-suffixed) because macOS caps unix-socket paths at
/// 104 bytes — the app data dir doesn't reliably fit.
#[cfg(unix)]
pub fn cm_socket_path(host_key: &str) -> Option<std::path::PathBuf> {
    // An isolated instance has its own: its startup sweep kills whatever holds a socket here,
    // and a shared file name would hand dev's master to it.
    let flavor = match crate::instance::name() {
        Some(n) => format!("cm-dev.{n}"),
        None if cfg!(debug_assertions) => "cm-dev".to_string(),
        None => "cm".to_string(),
    };
    let dir = dirs::home_dir()?.join(".maiterm").join(flavor);
    let key = bridge_key(host_key);
    // A lossy filename used to give distinct routes the same socket. Include
    // the process so two live maiTerm instances cannot unlink each other's master.
    Some(dir.join(format!("{}-{:016x}.sock", std::process::id(), script_hash(&key))))
}

/// Create the socket dir (0700) and clear any stale socket file so `ControlMaster=yes`
/// actually becomes the master (with a leftover file ssh prints "ControlSocket already
/// exists, disabling multiplexing" and silently degrades). Only called when no live tunnel
/// is tracked for the host, so the file can't belong to a working master.
#[cfg(unix)]
fn prepare_cm_socket(host_key: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let path = cm_socket_path(host_key)?;
    let dir = path.parent()?;
    if !dir.is_dir() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).ok()?;
    }
    let _ = std::fs::remove_file(&path);
    Some(path)
}

/// Arg prefix for short-lived maiTerm ssh commands aimed at a bridge host: mux over the
/// tunnel's ControlMaster socket when it's alive (re-auth-free, ~tens of ms), fall back to
/// an independent BatchMode connection when it isn't. Used by the transcript mirror's
/// fetches and remote image staging. Callers append the tunnel's recorded `ssh_args` and
/// the remote command.
pub fn mux_client_args(host_key: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    #[cfg(unix)]
    if let Some(sock) = cm_socket_path(host_key) {
        args.push("-o".into());
        args.push("ControlMaster=no".into());
        args.push("-o".into());
        args.push(format!("ControlPath={}", sock.display()));
    }
    #[cfg(not(unix))]
    let _ = host_key;
    args.push("-o".into());
    args.push("BatchMode=yes".into());
    args.push("-o".into());
    args.push("ConnectTimeout=5".into());
    args.push("-T".into());
    args
}

/// Remove the CM socket for a host. ssh usually unlinks it when the master exits; this is
/// belt-and-braces for kills/crashes so the next tunnel start finds a clean path.
fn cleanup_cm_socket(host_key: &str) {
    #[cfg(unix)]
    if let Some(path) = cm_socket_path(host_key) {
        let _ = std::fs::remove_file(path);
    }
    #[cfg(not(unix))]
    let _ = host_key;
}

/// Ask the host's ControlMaster (if any) whether it is alive: `ssh -O check` against the
/// maiTerm-owned socket. A tunnel entry whose pid is gone can still be fully functional —
/// a CM mux client exits as soon as the master holds its forwarding — so pid liveness
/// alone under-reports. Cheap (local socket round-trip), bounded at 3s.
async fn cm_master_alive(host_key: &str, ssh_args: &str) -> bool {
    #[cfg(unix)]
    {
        let Some(sock) = cm_socket_path(host_key) else {
            return false;
        };
        if !sock.exists() {
            return false;
        }
        let args = ssh_argv(vec!["-o".into(), format!("ControlPath={}", sock.display()), "-O".into(), "check".into()], ssh_args, std::iter::empty::<String>());
        let Ok(child) = tokio::process::Command::new(crate::util::proc::program("ssh"))
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
        else {
            return false;
        };
        // Killed and reaped at the deadline, not left behind on a socket that stopped answering.
        matches!(
            crate::util::proc::wait_output_timeout(child, std::time::Duration::from_secs(3)).await,
            Ok(out) if out.status.success()
        )
    }
    #[cfg(not(unix))]
    {
        let _ = (host_key, ssh_args);
        false
    }
}

// ── Which remote port this maiTerm listens on ────────────────────────────────────────
//
// The tunnel's remote port is what identifies this maiTerm to a remote agent, and it used
// to be chosen by the remote sshd (`-R 0:`). That is the root of the shared-config problem:
// an sshd-chosen port does not exist yet when a tab's ssh command is built, so it cannot
// ride into the remote shell's environment, so it has to be baked into the per-ACCOUNT
// files instead (`~/.claude.json`, `~/.claude/settings.json`) — where the next maiTerm to
// bridge overwrites it and takes the first one's tabs down with it.
//
// Choosing it ourselves makes the port a property of THIS INSTALL rather than of one
// connection: stable across restarts (the remote config stops being rewritten every launch)
// and knowable before a tab connects (so it can be exported next to MAITERM_TAB_ID).
//
// The preferred port is drawn once per install from a range below the Linux ephemeral floor
// (32768), so the remote kernel's own outbound allocations cannot land on it. Dev and prod
// draw separately — `app_data_slug()` already splits their data dirs — because they are two
// writers of the same remote files today.
//
// A collision is still possible: a peer maiTerm that drew the same number, or our own zombie
// listener held open by a dead ControlMaster (which this codebase has seen). So a taken port
// falls through to the next candidate and, once those are exhausted, back to `-R 0:` — today's
// behaviour, kept as the floor. Port choice must never be the reason a tunnel fails to come up.
//
// But on a RECONNECT, walking is not free, and for a long time this code treated it as if it
// were. `MAITERM_PORT` is exported into a tab's shell and then BAKED INTO EVERY AGENT PROCESS
// started from it: a running `claude` resolves `http://127.0.0.1:${MAITERM_PORT}/sse` once and
// keeps that number for life. Re-injecting the export reaches the shell, never the process
// already running in it. So a tunnel that comes back on a different port does not reconnect
// those agents — it strands them, permanently and silently, on a port that is about to go dark.
// Every one of their maiTerm tool calls then answers "Unable to connect", which reads to the
// agent as maiTerm being down. On 2026-09-20 one sleep-induced drop marched ews@nova 28623 →
// 28624 and cut off 36 live agents; nova2 and flexmark@nova went the same way in the same
// minute, 51 agents in total, and nothing in the logs said so.
//
// The holder is almost always us. When the link drops, our ssh dies here immediately but the
// REMOTE sshd keeps the listening socket until it notices the transport is gone, which takes
// seconds to tens of seconds. Rebinding a second later therefore finds our own not-yet-reaped
// forward and treats it as a stranger. So a reconnect that has tabs riding on it now waits and
// retries the same port before it will consider another one: a slower bridge costs a few
// seconds, a moved port costs every agent on the host. Only once the port is genuinely held by
// someone else do we walk — and then we say so, loudly, naming the tabs we just cut off.
const REMOTE_PORT_BASE: u16 = 28000;
const REMOTE_PORT_SPAN: u16 = 1000;
const REMOTE_PORT_ATTEMPTS: usize = 4;
/// Waits before re-asking for the port a dropped tunnel held, before falling back to the walk.
/// Bounded well inside the 15s-per-candidate forward timeout this already tolerates.
const RECLAIM_BACKOFF_SECS: &[u64] = &[2, 5, 10];

/// What a dying tunnel leaves behind so the next connect knows what it has to win back.
///
/// The obvious source — the `ssh_tunnels` entry — is NOT available where it is needed. The
/// monitor task removes that entry and only then emits `ssh-tunnel-down-{tab}`, and that emit
/// is the sole trigger for the frontend's reconnect, which arrives ~5s later. So by the time
/// `start_ssh_tunnel` runs, its own `remove()` returns `None` on every real reconnect: the
/// entry is not merely stale, it is structurally guaranteed to be gone. A first version of the
/// reclaim read the entry and was therefore dead code on exactly the path it was written for.
#[derive(Clone, Copy)]
struct DroppedTunnel {
    remote_port: u16,
    /// Tabs that were bridged on it — i.e. how many agents the port move would strand.
    tab_count: usize,
    at: std::time::Instant,
}

/// How long a breadcrumb stays worth acting on. Generous on purpose: the agents it protects
/// survive the outage (they sit in the tab's own ssh session, not the tunnel's), and a host can
/// stay unreachable through several frontend backoff rounds — 36 of them were still running
/// 15h after the 2026-09-20 drop. It exists only to retire a breadcrumb no reconnect ever came
/// for, which happens when the tabs are torn down during the outage: the frontend then drops
/// the host without calling in, and without this a connect days later would pay the backoff and
/// report tabs stranded that no longer exist.
const RECLAIM_BREADCRUMB_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

fn dropped_tunnels() -> &'static parking_lot::Mutex<std::collections::HashMap<String, DroppedTunnel>>
{
    static DROPPED: std::sync::OnceLock<
        parking_lot::Mutex<std::collections::HashMap<String, DroppedTunnel>>,
    > = std::sync::OnceLock::new();
    DROPPED.get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
}

/// Called by the monitor task while it still holds the entry it is about to delete.
fn note_tunnel_dropped(host_key: &str, remote_port: u16, tab_count: usize) {
    dropped_tunnels().lock().insert(
        host_key.to_string(),
        DroppedTunnel { remote_port, tab_count, at: std::time::Instant::now() },
    );
}

/// Read by a connect that is about to bind. Deliberately a PEEK, not a take.
///
/// Consuming it here would hand the reclaim to whichever attempt happened to run first, and an
/// attempt is not the same thing as a reconnection: `start_ssh_tunnel` can still fail after
/// this point five ways (spawn, either pipe, the forward result, no bindable port), the
/// frontend treats all of them as retryable, and the retry 10s later is the one that actually
/// connects — into the reap window, with no breadcrumb left. That is how the first version of
/// this got it wrong; `SSH process exited without allocating a port` shows up several times a
/// week here, so it is the common case, not the corner. It is cleared on SUCCESS instead.
fn peek_dropped_tunnel(host_key: &str) -> Option<DroppedTunnel> {
    let dropped = dropped_tunnels().lock().get(host_key).copied()?;
    breadcrumb_live(dropped.at.elapsed()).then_some(dropped)
}

/// Is a breadcrumb this old still worth acting on? Apart from `peek_dropped_tunnel` so a test
/// can ask about an age without fabricating an old `Instant`, which panics on Windows when the
/// machine has been up for less than that age.
fn breadcrumb_live(age: std::time::Duration) -> bool {
    age < RECLAIM_BREADCRUMB_TTL
}

/// Cleared once a tunnel is actually up for this host — on the reclaimed port or, having lost
/// the fight, on another one. Either way the drop it described is now resolved, so a later
/// unrelated connect starts clean.
fn clear_dropped_tunnel(host_key: &str) {
    dropped_tunnels().lock().remove(host_key);
}

// ── Winning the port back, and serving the ones we lost ──────────────────────────────
//
// Waiting for the remote to reap our dropped session (above) works when the remote can see
// the connection die. It cannot when the path between the two machines forgets the connection
// without telling either end — a router or ISP dropping its NAT table. Our ssh times out here;
// the remote sshd hears nothing, and keeps the listener for as long as its own TCP takes to
// give up, which is minutes to hours. On 2026-11-12 that marched ews@nova 28630 → 28631 →
// 28632 in two minutes and left 46 running agents on dead ports, on the first night the tabs
// themselves reconnected unattended.
//
// Two answers, in order:
//
// 1. EVICT. While a tunnel is up we learn which remote process holds its forward (a command
//    run over the tunnel's own socket has that sshd as its parent). When the port then comes
//    back "taken", a fresh connection checks that the process is still that same sshd and that
//    the port no longer answers, and ends it. The port is free a second later and nobody moves.
//
// 2. SERVE THE OLD PORT TOO. If we had to move anyway, the port we left is owed to the agents
//    still holding it. The new tunnel keeps asking its own master to forward it as well, and
//    gets it the moment the remote lets go.

/// The remote sshd that holds a host's forward: its pid and its start time, the pair that
/// makes it this process and not a later one that was handed the same pid.
#[derive(Clone)]
struct RemoteHolder {
    port: u16,
    pid: u32,
    started: String,
}

fn remote_holders() -> &'static parking_lot::Mutex<std::collections::HashMap<String, RemoteHolder>> {
    static HOLDERS: std::sync::OnceLock<
        parking_lot::Mutex<std::collections::HashMap<String, RemoteHolder>>,
    > = std::sync::OnceLock::new();
    HOLDERS.get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
}

/// Ports this host's agents were left holding by a move, oldest first.
fn owed_ports() -> &'static parking_lot::Mutex<std::collections::HashMap<String, Vec<u16>>> {
    static OWED: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, Vec<u16>>>> =
        std::sync::OnceLock::new();
    OWED.get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
}

/// Every owed port is a listener kept open on a range other accounts on the host draw from.
const MAX_OWED_PORTS: usize = 6;

fn owe_port(host_key: &str, port: u16) {
    let mut owed = owed_ports().lock();
    let ports = owed.entry(host_key.to_string()).or_default();
    ports.retain(|p| *p != port);
    ports.push(port);
    if ports.len() > MAX_OWED_PORTS {
        ports.remove(0);
    }
}

/// The ports still owed on a host once its tunnel is up on `live_port`.
fn owed_besides(host_key: &str, live_port: u16) -> Vec<u16> {
    let mut owed = owed_ports().lock();
    let Some(ports) = owed.get_mut(host_key) else { return Vec::new() };
    ports.retain(|p| *p != live_port);
    ports.clone()
}

/// `echo $PPID; ps -o lstart= -p $PPID`, as read back: a pid line and a start-time line.
fn parse_remote_holder(port: u16, stdout: &str) -> Option<RemoteHolder> {
    let mut lines = stdout.lines().map(str::trim).filter(|l| !l.is_empty());
    let pid: u32 = lines.next()?.parse().ok()?;
    let started = lines.next()?.split_whitespace().collect::<Vec<_>>().join(" ");
    // It goes back into a remote command line later; a start time is letters, digits and colons.
    let plain = !started.is_empty()
        && started.chars().all(|c| c.is_ascii_alphanumeric() || c == ':' || c == ' ');
    (pid > 1 && plain).then_some(RemoteHolder { port, pid, started })
}

/// The check-and-end script for a holder. `*sshd*`, not `sshd*`: a macOS `ps` prints the
/// whole path. Prints one word: `evicted`, `live` (the port still
/// answers, so it is somebody's working tunnel), `gone` (that process no longer exists, or is
/// no longer that sshd) or `denied`.
fn evict_script(holder: &RemoteHolder) -> String {
    format!(
        "c=$(ps -o comm= -p {pid} 2>/dev/null); s=$(ps -o lstart= -p {pid} 2>/dev/null | tr -s ' ' | sed 's/^ //;s/ $//'); \
         case \"$c\" in *sshd*) ;; *) echo gone; exit 0;; esac; \
         [ \"$s\" = '{started}' ] || {{ echo gone; exit 0; }}; \
         curl -m 3 -s -o /dev/null http://127.0.0.1:{port}/; \
         [ $? -eq 28 ] || {{ echo live; exit 0; }}; \
         kill {pid} 2>/dev/null && sleep 1 && echo evicted || echo denied",
        pid = holder.pid,
        started = holder.started,
        port = holder.port,
    )
}

/// `prefix`, then a tab's connect args, then `tail`: the argv of every ssh this file makes from
/// a stored command. `ssh_args` is shell words (`util::ssh_words`) — `-i '/Users/me/My Keys/id'`
/// is two args; split on whitespace, it was four and ssh connected to the host `Keys/id`.
pub(crate) fn ssh_argv<I, S>(prefix: Vec<String>, ssh_args: &str, tail: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = prefix;
    // Never the user's tty switch: these are maiTerm's own ssh (`watch::without_tty`).
    args.extend(crate::watch::without_tty(crate::util::ssh_words::split(ssh_args)));
    args.extend(tail.into_iter().map(Into::into));
    args
}

/// `ssh <mux over host_key's tunnel> <connect args> <remote>`: the mirror's, maiLink's file
/// copies', inline images' and remote watch scripts' ssh.
pub(crate) fn mux_argv(host_key: &str, ssh_args: &str, remote: impl Into<String>) -> Vec<String> {
    ssh_argv(mux_client_args(host_key), ssh_args, [remote])
}

/// `probe_ssh_host`'s argv: its own BatchMode connection running `true`.
fn probe_argv(ssh_args: &str) -> Vec<String> {
    ssh_argv(independent_ssh_args_with(10), ssh_args, ["true"])
}

/// One short ssh command on its own connection or over a socket, with its stdout.
async fn ssh_capture(prefix: Vec<String>, ssh_args: &str, tail: &[&str], secs: u64) -> Option<(bool, String)> {
    let args = ssh_argv(prefix, ssh_args, tail.iter().copied());
    let child = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let output = crate::util::proc::wait_output_timeout(child, std::time::Duration::from_secs(secs)).await.ok()?;
    Some((output.status.success(), String::from_utf8_lossy(&output.stdout).into_owned()))
}

/// What a small script (it must fit a pipe's buffer) prints under POSIX `sh` on the host, whatever
/// the login shell there. None when ssh couldn't run it in `secs`.
pub(crate) async fn ssh_script(prefix: Vec<String>, ssh_args: &str, script: String, secs: u64) -> Option<String> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(ssh_argv(prefix, ssh_args, ["sh -s"]))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(script.as_bytes()).await.ok()?;
    let output = crate::util::proc::wait_output_timeout(child, std::time::Duration::from_secs(secs)).await.ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
fn independent_ssh_args() -> Vec<String> {
    independent_ssh_args_with(10)
}

/// Never the user's ControlMaster, never a prompt, a bounded connect, no terminal.
fn independent_ssh_args_with(connect_timeout: u32) -> Vec<String> {
    let timeout = format!("ConnectTimeout={connect_timeout}");
    ["-o", "ControlMaster=no", "-o", "ControlPath=none", "-o", "BatchMode=yes", "-o", &timeout, "-T"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// What one eviction check came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Eviction {
    /// Our dead session was ended: ask for the port again at once.
    Freed,
    /// The check ran and the answer won't change on a second run (still live, not ours, denied),
    /// or there is nothing recorded to check.
    Settled,
    /// The check never answered. The network change that dropped the tunnel can strand this
    /// check's own connection too (2026-12-16: a WAN failover and back, 25 s lost to a dead
    /// connection), so this is no answer, and the next reclaim attempt may check again.
    NoAnswer,
}

impl Eviction {
    fn from_verdict(verdict: &str) -> Self {
        match verdict {
            "evicted" => Eviction::Freed,
            "live" | "gone" | "denied" => Eviction::Settled,
            _ => Eviction::NoAnswer,
        }
    }
}

/// A healthy check is a connect, two `ps`, a curl capped at 3 s and a 1 s pause. Tunnelled
/// agents' MCP clients give up roughly 30 s after the drop, so a stalled check must end well
/// inside that to leave room for a second one.
const EVICT_CONNECT_SECS: u32 = 5;
const EVICT_BUDGET_SECS: u64 = 10;

/// End our own dead session on the remote if it is what holds `port`.
async fn evict_dead_holder(host_key: &str, ssh_args: &str, port: u16) -> Eviction {
    let Some(holder) = remote_holders().lock().get(host_key).cloned().filter(|h| h.port == port) else {
        log::info!("SSH tunnel: nothing recorded holds remote port {port} on {host_key} — cannot free it");
        return Eviction::Settled;
    };
    let script = evict_script(&holder);
    let verdict = ssh_capture(independent_ssh_args_with(EVICT_CONNECT_SECS), ssh_args, &[&script], EVICT_BUDGET_SECS)
        .await
        .map(|(_, out)| out.trim().to_string())
        .unwrap_or_default();
    log::info!(
        "SSH tunnel: remote port {port} on {host_key} is held by our earlier session (remote pid {}) — {}",
        holder.pid,
        match verdict.as_str() {
            "evicted" => "it no longer answers, so it was ended and the port is free",
            "live" => "it still answers, so it was left alone",
            "gone" => "that process is gone, so something else holds the port",
            "denied" => "it could not be ended",
            _ => "the check did not answer",
        }
    );
    Eviction::from_verdict(&verdict)
}

/// A stable correlation label across attempts within one app run. Keep SSH option
/// values (identity paths, proxy commands, etc.) out of the attempt log.
fn forward_label(key: &str) -> String {
    format!("instance={} target={} route={:016x}", std::process::id(), crate::watch::host_label(key), script_hash(key))
}

/// Keep retrying for long-running agents, but cap the steady rate at one
/// request per owed port every five minutes. A new master starts fresh.
fn recovery_delay(round: usize) -> u64 {
    [20, 40, 80, 160].get(round).copied().unwrap_or(300)
}

/// After a tunnel is up: learn which remote process holds it, and win back any port its
/// agents were left on. Runs for as long as that tunnel process does.
#[cfg(unix)]
fn tend_tunnel(host_key: String, ssh_args: String, local_port: u16, remote_port: u16, tunnel_pid: u32) {
    tokio::spawn(async move {
        let Some(sock) = cm_socket_path(&host_key) else { return };
        let sock_arg = format!("ControlPath={}", sock.display());

        let probe = "echo $PPID; ps -o lstart= -p $PPID";
        let holder = ssh_capture(mux_client_args(&host_key), &ssh_args, &[probe], 15)
            .await
            .and_then(|(_, out)| parse_remote_holder(remote_port, &out));
        match holder {
            Some(h) if is_process_alive(tunnel_pid) => {
                remote_holders().lock().insert(host_key.clone(), h);
            }
            _ => log::warn!(
                "SSH tunnel: could not learn which remote process holds port {remote_port} on \
                 {host_key} — if this tunnel drops, the port cannot be freed and may move"
            ),
        }

        // Owed ports: ask the master for each until it has them all or the tunnel is gone.
        let mut bound: Vec<u16> = Vec::new();
        let mut round = 0usize;
        while is_process_alive(tunnel_pid) {
            let wanted: Vec<u16> = owed_besides(&host_key, remote_port)
                .into_iter()
                .filter(|p| !bound.contains(p))
                .collect();
            if wanted.is_empty() {
                return;
            }
            let delay = recovery_delay(round);
            for port in wanted {
                if !is_process_alive(tunnel_pid) {
                    return;
                }
                let spec = format!("{port}:127.0.0.1:{local_port}");
                let prefix = vec!["-o".to_string(), sock_arg.clone(), "-O".to_string(), "forward".to_string(), "-R".to_string(), spec];
                let ok = matches!(ssh_capture(prefix, &ssh_args, &[], 10).await, Some((true, _)));
                log::info!("SSH forward mode=mux-old-port {} master={tunnel_pid} live={remote_port} requested={port} success={ok} retry_secs={}",
                    forward_label(&host_key), if ok { 0 } else { delay });
                if ok {
                    bound.push(port);
                    log::info!(
                        "SSH tunnel: {host_key} serves remote port {port} again beside {remote_port} — \
                         agents still holding {port} can reach maiTerm"
                    );
                }
            }
            round = round.saturating_add(1);
            tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
        }
    });
}

#[cfg(not(unix))]
fn tend_tunnel(_host_key: String, _ssh_args: String, _local_port: u16, _remote_port: u16, _tunnel_pid: u32) {}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct RemotePortBook {
    /// The port this install asks for on every host.
    instance_port: u16,
    /// Hosts where a collision pushed us off `instance_port`.
    #[serde(default)]
    hosts: std::collections::HashMap<String, u16>,
}

fn remote_port_book_path() -> Option<std::path::PathBuf> {
    crate::state::persistence::app_data_dir().map(|p| p.join("aiterm-remote-ports.json"))
}

/// The in-process copy. Loaded once, written through on every change — the file only
/// matters across restarts, which is the whole point of it.
fn remote_port_book() -> &'static parking_lot::Mutex<RemotePortBook> {
    static BOOK: std::sync::OnceLock<parking_lot::Mutex<RemotePortBook>> = std::sync::OnceLock::new();
    BOOK.get_or_init(|| {
        let mut book: RemotePortBook = remote_port_book_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if !(REMOTE_PORT_BASE..REMOTE_PORT_BASE + REMOTE_PORT_SPAN).contains(&book.instance_port) {
            // First run on this install (or a file from before this existed). A real PRNG, not
            // the clock: `subsec_nanos()` looks like a fine source of jitter and is not one —
            // macOS's realtime clock is microsecond-granular, so it is always a multiple of
            // 1000 and `% 1000` is always ZERO. Every install would draw the base port, which
            // turns the collision path from a rare fallback into the guaranteed case for every
            // pair of instances — including dev and prod on one Mac.
            use rand::Rng;
            book.instance_port = REMOTE_PORT_BASE + rand::thread_rng().gen_range(0..REMOTE_PORT_SPAN);
            log::info!("SSH tunnel: this install will ask for remote port {}", book.instance_port);
            save_remote_port_book(&book);
        }
        parking_lot::Mutex::new(book)
    })
}

fn save_remote_port_book(book: &RemotePortBook) {
    let Some(path) = remote_port_book_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(book) {
        let _ = std::fs::write(path, json);
    }
}

/// The first argument-taking switch owns the rest of its cluster. Only
/// consume another word if that switch was last (`-vp 22` versus `-vp22`).
fn consumes_next(token: &str) -> bool {
    let Some(flags) = token.strip_prefix('-') else { return false };
    flags.find(|c| crate::watch::SSH_ARG_FLAGS.contains(c)).is_some_and(|i| i + 1 == flags.len())
}

/// The key this host is remembered under: the `user@host` token alone, not the whole arg
/// string. The two paths that need to agree see different strings for the same host — the
/// bridge keys off the ssh command it OBSERVED in the foreground, while a tab's replay keys
/// off the one it has STORED, and those differ by flags (`-x -C ews@nova` vs `ews@nova`).
/// Keyed on the raw string, a host that had to move off the instance port would be looked up
/// under one spelling and recorded under the other, so the ssh command would predict the
/// wrong port on that host forever.
///
/// Shell words (`util::ssh_words`): `-i '/Users/me/My Keys/id' ews@nova` is keyed `ews@nova`.
pub(crate) fn port_book_key(host_key: &str) -> String {
    let words = crate::util::ssh_words::split(host_key);
    let mut tokens = words.iter().map(String::as_str);
    while let Some(token) = tokens.next() {
        if token == "--" {
            return tokens.next().unwrap_or(host_key.trim()).to_string();
        }
        if token.starts_with('-') {
            // `-p 2222` consumes its value; `-p2222` and `-oKey=Val` carry it inline.
            if consumes_next(token) {
                tokens.next();
            }
            continue;
        }
        return token.to_string();
    }
    host_key.trim().to_string()
}

/// Extract the normalized ssh target (`port_book_key`) from a foreground command line such as
/// `ssh -p 2222 ews@nova`, `/usr/bin/ssh nova`, or `autossh -t -o ControlMaster=no -M 0 ews@nova`.
/// Understands `autossh`'s `-M <port>` option (which plain `ssh` treats as a no-arg flag).
pub(crate) fn ssh_command_target(cmd: &str) -> String {
    let words = crate::util::ssh_words::split(cmd);
    let mut tokens = words.iter().map(String::as_str).peekable();
    let is_autossh = match tokens.peek() {
        Some(&first) => {
            let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
            if matches!(base, "ssh" | "autossh" | "mosh" | "mosh-client") {
                tokens.next();
                base == "autossh"
            } else {
                false
            }
        }
        None => return String::new(),
    };
    while let Some(token) = tokens.next() {
        if token == "--" {
            if let Some(host) = tokens.next() {
                return host.to_string();
            }
            break;
        }
        if token.starts_with('-') {
            if is_autossh && token == "-M" {
                tokens.next();
                continue;
            }
            if consumes_next(token) {
                tokens.next();
            }
            continue;
        }
        return token.to_string();
    }
    cmd.trim().to_string()
}

/// The remote port this maiTerm will ask for on `host_key`. Answerable without a tunnel:
/// that is what lets the ssh command carry it before the tunnel exists.
pub fn preferred_remote_port(host_key: &str) -> u16 {
    let book = remote_port_book().lock();
    *book
        .hosts
        .get(&port_book_key(host_key))
        .unwrap_or(&book.instance_port)
}

/// Remember where we actually landed, INCLUDING a port the remote chose for us. The
/// temptation is to forget that one, on the grounds that an ephemeral number is a one-off
/// not worth chasing — but the book is what `get_remote_bridge_env` predicts from, and
/// forgetting leaves it predicting `instance_port` while the tunnel is somewhere else
/// entirely. On a contended account `instance_port` is not merely wrong, it is another live
/// maiTerm, so every tab on that host would bake a stranger's port and quietly talk to them.
/// Recording it also tends to stabilise: the port was free last time, so asking for it again
/// usually works, and `next_port_candidate` pulls the walk back into our range if it does not.
fn record_remote_port(host_key: &str, port: u16) {
    let key = port_book_key(host_key);
    let mut book = remote_port_book().lock();
    let changed = if port == book.instance_port {
        book.hosts.remove(&key).is_some()
    } else {
        book.hosts.insert(key, port) != Some(port)
    };
    if changed {
        save_remote_port_book(&book);
    }
}

fn next_port_candidate(prev: u16) -> u16 {
    let offset = prev.wrapping_sub(REMOTE_PORT_BASE).wrapping_add(1) % REMOTE_PORT_SPAN;
    REMOTE_PORT_BASE + offset
}

/// The ports to ask for, in order, each with the wait that precedes the attempt.
/// `None` is the final `-R 0:` fallback that lets the remote choose.
///
/// `reclaim` is the port a just-dropped tunnel held while tabs were riding on it. It is asked
/// for first and re-asked across the backoff, because it — not `preferred` — is the number
/// those tabs' running agents have baked in. The two usually agree; they come apart when the
/// port book has been moved on by another tunnel to the same host under a different ssh-arg
/// spelling (the book normalises `user@host`, `ssh_tunnels` does not), and in that case the
/// stranded agents still need the port they actually hold, not the book's.
fn port_attempt_plan(preferred: u16, reclaim: Option<u16>) -> Vec<(Option<u16>, u64)> {
    let mut plan: Vec<(Option<u16>, u64)> =
        Vec::with_capacity(REMOTE_PORT_ATTEMPTS + RECLAIM_BACKOFF_SECS.len() + 2);
    if let Some(port) = reclaim {
        plan.push((Some(port), 0));
        for wait in RECLAIM_BACKOFF_SECS {
            plan.push((Some(port), *wait));
        }
    }
    // The walk is unchanged: the same four candidates from `preferred`, then `-R 0:`. A
    // candidate equal to the reclaim port is skipped rather than retried without its backoff.
    let mut candidate = preferred;
    for _ in 0..REMOTE_PORT_ATTEMPTS {
        if Some(candidate) != reclaim {
            plan.push((Some(candidate), 0));
        }
        candidate = next_port_candidate(candidate);
    }
    plan.push((None, 0));
    plan
}

/// The `ssh` arguments for a reverse tunnel to `host_key`. `listen` is the remote port to
/// bind; `None` lets the remote sshd choose one (`-R 0:`).
fn build_tunnel_args(host_key: &str, ssh_args: &str, local_port: u16, listen: Option<u16>) -> Vec<String> {
    let mut cmd_args: Vec<String> = Vec::new();
    cmd_args.push("-N".to_string());
    // -v is required: when SSH multiplexes through an existing ControlMaster,
    // the mux client prints nothing without it. With -v, the forwarding result
    // appears on stderr alongside debug lines (which we filter out).
    cmd_args.push("-v".to_string());
    cmd_args.push("-o".to_string());
    cmd_args.push("ExitOnForwardFailure=yes".to_string());
    // Fail fast + reap wedged tunnels: bound the initial connect and detect a dead
    // peer within ~30s (else a hung remote lingers "alive" for the user's global
    // ServerAliveInterval, often minutes), so the monitor task below removes the stale
    // tunnel and the frontend can re-establish. Explicit -o wins over ~/.ssh/config.
    cmd_args.push("-o".to_string());
    cmd_args.push("ConnectTimeout=15".to_string());
    cmd_args.push("-o".to_string());
    cmd_args.push("ServerAliveInterval=10".to_string());
    cmd_args.push("-o".to_string());
    cmd_args.push("ServerAliveCountMax=3".to_string());
    // Never touch the user's shared ControlMaster socket. With `ControlMaster auto`
    // (common in ~/.ssh/config), this long-lived `-N` tunnel would otherwise CREATE
    // and own `~/.ssh/master-<user>@<host>.socket`, forcing the user's own plain
    // `ssh <host>` to multiplex over OUR tunnel. When our connection then saturates or
    // degrades, their manual ssh breaks with "mux_client_request_session: Session open
    // refused by peer". Instead the tunnel is master of a socket in OUR OWN namespace
    // (~/.maiterm/cm*, see cm_socket_path): the user's ssh never resolves that path, so
    // the poisoning failure mode is impossible, while short-lived maiTerm clients
    // (transcript-mirror fetches, scp) get free mux'd commands over the already-
    // authenticated tunnel. The socket lives and dies with the tunnel process — no
    // ControlPersist, so no daemonized master escapes our pid tracking.
    //
    // ControlPersist MUST be forced off, and it is the whole reason tunnels used to leak.
    // We override ControlMaster and ControlPath but inherited ControlPersist from the user's
    // ~/.ssh/config (600 here), and a master with ControlPersist set FORKS ITSELF INTO THE
    // BACKGROUND once the connection is up. The pid we recorded was the parent, which exits
    // seconds later, so `is_process_alive` was false for every tunnel we owned: the reuse
    // path never hit, `detach_ssh_tunnel` and `kill_all_tunnels` killed a pid that was
    // already gone, and the real process — reparented to init, holding its remote port —
    // was abandoned. Every launch then found its own previous tunnel squatting the port and
    // walked to the next one, which is what marched ews@nova from 28599 to 28616 and left
    // ten orphans alive. Verified both ways against a live host: with ControlPersist
    // inherited the recorded pid is dead within 6s and an unparented ssh holds the forward;
    // with `no` the recorded pid stays alive, killing it removes the tunnel, and muxed
    // clients still work over the socket.
    #[cfg(unix)]
    if let Some(sock) = prepare_cm_socket(host_key) {
        cmd_args.push("-o".to_string());
        cmd_args.push("ControlMaster=yes".to_string());
        cmd_args.push("-o".to_string());
        cmd_args.push("ControlPersist=no".to_string());
        cmd_args.push("-o".to_string());
        cmd_args.push(format!("ControlPath={}", sock.display()));
    } else {
        cmd_args.push("-o".to_string());
        cmd_args.push("ControlMaster=no".to_string());
        cmd_args.push("-o".to_string());
        cmd_args.push("ControlPath=none".to_string());
    }
    // Windows OpenSSH has no ControlMaster support — plain independent connection.
    #[cfg(not(unix))]
    {
        let _ = host_key;
        cmd_args.push("-o".to_string());
        cmd_args.push("ControlMaster=no".to_string());
        cmd_args.push("-o".to_string());
        cmd_args.push("ControlPath=none".to_string());
    }
    cmd_args.push("-R".to_string());
    cmd_args.push(format!("{}:127.0.0.1:{}", listen.unwrap_or(0), local_port));

    // Add the user's SSH args
    ssh_argv(cmd_args, ssh_args, std::iter::empty::<String>())
}

#[derive(serde::Serialize)]
pub struct SshTunnelInfo {
    pub tunnel_id: String,
    pub remote_port: u16,
    pub host_key: String,
}

async fn route_gate(state: &AppState, key: &str) -> tokio::sync::OwnedMutexGuard<Option<std::time::Instant>> {
    let gate = state.ssh_tunnel_start_locks.lock().entry(key.to_string()).or_default().clone();
    gate.lock_owned().await
}

fn join_tunnel(state: &AppState, key: &str, tab: &str, master_alive: bool) -> Option<SshTunnelInfo> {
    let mut tunnels = state.ssh_tunnels.write();
    let tunnel = tunnels.get_mut(key)?;
    if !master_alive && !is_process_alive(tunnel.pid) {
        return None;
    }
    tunnel.tab_ids.insert(tab.to_string());
    state.ssh_bridged_tabs.write().insert(tab.to_string());
    log::info!("SSH forward mode=reuse {} master={} live={} tabs={}",
        forward_label(key), tunnel.pid, tunnel.remote_port, tunnel.tab_ids.len());
    Some(SshTunnelInfo { tunnel_id: key.into(), remote_port: tunnel.remote_port, host_key: key.into() })
}

/// Keep all attached tabs. The caller already receives the new port directly.
fn install_tunnel(
    state: &AppState, key: &str, ssh_args: String, caller: String, pid: u32, port: u16,
) -> Vec<String> {
    let mut tunnels = state.ssh_tunnels.write();
    let entry = tunnels.entry(key.to_string()).or_insert_with(|| crate::state::app_state::SshTunnel {
        pid, remote_port: port, host_key: key.to_string(), tab_ids: Default::default(), ssh_args: String::new(),
    });
    let mut rejoin = Vec::new();
    if entry.remote_port != port {
        rejoin.extend(entry.tab_ids.iter().filter(|id| **id != caller).cloned());
    }
    entry.pid = pid;
    entry.remote_port = port;
    entry.ssh_args = ssh_args;
    state.ssh_bridged_tabs.write().insert(caller.clone());
    state.ssh_bridged_hosts.write().insert(key.to_string());
    entry.tab_ids.insert(caller);
    rejoin
}

/// A tunnel that ends sooner than this never settled.
const TUNNEL_SETTLED: std::time::Duration = std::time::Duration::from_secs(60);
/// Waits before the next login after one, two… tunnels in a row that never settled.
const FLAP_WAITS_SECS: &[u64] = &[3, 8, 20, 40, 60];

/// A route whose tunnels keep dying young: how many in a row, and when it may log in again.
///
/// Every tab of a host asks for the tunnel, so without this the next tab in line logged in again
/// the second one died: 11 logins in one minute on 2026-12-30, each met by every agent on the
/// host redialling at once, which is what had killed the last one.
#[derive(Clone, Copy)]
struct Flapping {
    in_a_row: usize,
    until: std::time::Instant,
}

fn flapping() -> &'static parking_lot::Mutex<std::collections::HashMap<String, Flapping>> {
    static FLAPPING: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, Flapping>>> =
        std::sync::OnceLock::new();
    FLAPPING.get_or_init(Default::default)
}

/// A route's tunnel ended by itself after `lived`. The wait it earned, if any.
fn note_tunnel_lifetime(key: &str, lived: std::time::Duration) -> Option<std::time::Duration> {
    let mut map = flapping().lock();
    if lived >= TUNNEL_SETTLED {
        map.remove(key);
        return None;
    }
    let in_a_row = map.get(key).map_or(0, |f| f.in_a_row) + 1;
    let wait = std::time::Duration::from_secs(FLAP_WAITS_SECS[(in_a_row - 1).min(FLAP_WAITS_SECS.len() - 1)]);
    map.insert(key.to_string(), Flapping { in_a_row, until: std::time::Instant::now() + wait });
    Some(wait)
}

/// How long until this route may log in again.
fn flap_wait(key: &str) -> Option<std::time::Duration> {
    let until = flapping().lock().get(key)?.until;
    until.checked_duration_since(std::time::Instant::now()).filter(|d| !d.is_zero())
}

/// Only the exiting master owns its entry. A replacement may have already
/// inherited its tabs by the time the old child.wait() task is scheduled.
fn take_exited(state: &AppState, key: &str, pid: u32) -> Option<crate::state::app_state::SshTunnel> {
    let mut tunnels = state.ssh_tunnels.write();
    if tunnels.get(key)?.pid != pid {
        return None;
    }
    tunnels.remove(key)
}

/// Start a reverse SSH tunnel to expose the local MCP server on a remote host.
/// Spawns `ssh -N -o ExitOnForwardFailure=yes -R 0:127.0.0.1:{local_port} {ssh_args}`.
/// Parses the allocated remote port from stderr output.
/// Returns the tunnel info including the allocated remote port.
#[tauri::command]
pub async fn start_ssh_tunnel(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    ssh_args: String,
    host_key: String,
    tab_id: String,
    local_port: u16,
) -> Result<SshTunnelInfo, String> {
    if let Some(why) = ssh_bridge_refusal() {
        return Err(why);
    }
    let host_key = bridge_key(&host_key);
    if bridge_key(&ssh_args) != host_key {
        return Err("SSH tunnel target does not match its arguments".into());
    }
    start_or_join(&state, &host_key, &ssh_args, &tab_id, || {
        establish_tunnel(app, state.inner().clone(), ssh_args.clone(), host_key.clone(), tab_id.clone(), local_port)
    }).await
}

async fn start_or_join<F, Fut>(
    state: &AppState, host_key: &str, ssh_args: &str, tab_id: &str, establish: F,
) -> Result<SshTunnelInfo, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<SshTunnelInfo, String>>,
{
    let mut failed = loop {
        let gate = route_gate(state, host_key).await;
        if let Some(info) = join_tunnel(state, host_key, tab_id, false) {
            return Ok(info);
        }
        let has_entry = state.ssh_tunnels.read().contains_key(host_key);
        if has_entry && cm_master_alive(host_key, ssh_args).await {
            if let Some(info) = join_tunnel(state, host_key, tab_id, true) {
                return Ok(info);
            }
        }
        // Waited out rather than refused: a refusal would leave a reconnected tab without its
        // agent. Without the gate, which a closing tab and the exit monitor need; whoever gets it
        // first afterwards logs in, and the rest join.
        let Some(wait) = flap_wait(host_key) else { break gate };
        drop(gate);
        tokio::time::sleep(wait).await;
    };
    // Shorter than the frontend's first scheduled retry. A burst of waiters
    // shares a failed port walk just as it shares a successful connection.
    if failed.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(3)) {
        return Err("SSH tunnel recently failed for this route. Retry shortly.".into());
    }
    let result = establish().await;
    *failed = result.is_err().then(std::time::Instant::now);
    result
}

async fn establish_tunnel(
    app: tauri::AppHandle,
    state: Arc<AppState>,
    ssh_args: String,
    host_key: String,
    tab_id: String,
    local_port: u16,
) -> Result<SshTunnelInfo, String> {
    // Keep a stale entry until replacement succeeds. If this start fails,
    // the queued exit monitor must still notify the original tabs.
    let previous = state.ssh_tunnels.read().get(&host_key).map(|t| (t.remote_port, t.tab_ids.len()));
    if previous.is_some() {
        forget_setup_runs(&host_key);
    }

    // Ask for this install's own remote port, walking to the next candidate if something
    // already holds it, and finally letting the remote choose (`-R 0:`) so a run of
    // collisions degrades to the old behaviour instead of leaving the tab unbridged.
    // ssh_args is already cleaned (e.g. "user@host" or "-p 2222 user@host").
    let preferred = preferred_remote_port(&host_key);

    // What we lost, if anything. The breadcrumb is the load-bearing source here — see
    // `DroppedTunnel` for why the previous entry is almost always absent — but a
    // surviving entry is authoritative when there is one.
    let dropped = peek_dropped_tunnel(&host_key);
    let lost_port = previous.map(|p| p.0).or_else(|| dropped.as_ref().map(|d| d.remote_port));
    let stranded_tabs = previous.map(|p| p.1).or_else(|| dropped.as_ref().map(|d| d.tab_count)).unwrap_or(0);

    // Reclaim, not walk, when tabs were riding on the port we lost: their running agents
    // cannot follow us anywhere else (see REMOTE_PORT_BASE). A first connect, or a drop with
    // no tabs on it, has nothing to strand and keeps the old fail-fast behaviour.
    let reclaim_port = lost_port.filter(|_| stranded_tabs > 0);

    let mut established: Option<(tokio::process::Child, u16, LastWords)> = None;
    let mut plan: std::collections::VecDeque<(Option<u16>, u64)> =
        port_attempt_plan(preferred, reclaim_port).into();
    // Once per connect: an eviction check that answered will answer the same a second time.
    // One that never answered (its own connection died) has not been tried.
    let mut eviction_tried = false;
    while let Some((listen, wait_secs)) = plan.pop_front() {
        if wait_secs > 0 {
            log::info!(
                "SSH tunnel: remote port {} on {} is still held — waiting {}s for our dropped \
                 session to be reaped rather than moving off it ({} tab(s) would be stranded)",
                reclaim_port.unwrap_or(preferred),
                host_key,
                wait_secs,
                stranded_tabs
            );
            tokio::time::sleep(tokio::time::Duration::from_secs(wait_secs)).await;
        }
        let cmd_args = build_tunnel_args(&host_key, &ssh_args, local_port, listen);
        log::info!("SSH forward mode=login {} local={local_port} requested={} reclaim={}",
            forward_label(&host_key), listen.unwrap_or(0), reclaim_port.is_some() && listen == reclaim_port);

        let mut child = tokio::process::Command::new(crate::util::proc::program("ssh"))
            .args(&cmd_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn SSH tunnel: {}", e))?;

        // Read both stdout and stderr for the forwarding result. Direct connections
        // report on stderr, but ControlMaster-multiplexed ones use stdout instead.
        let stdout = child.stdout.take().ok_or("Failed to capture stdout")?;
        let stderr = child.stderr.take().ok_or("Failed to capture stderr")?;
        // Kill before propagating. The timeout arm is reached only while BOTH pipes are still
        // open — i.e. the ssh is provably alive and merely slow to authenticate — and tokio
        // does not kill on drop, so returning here used to abandon a running process that
        // goes on to bind its remote port with no entry in `ssh_tunnels` to reach it by. That
        // is the same orphan this file's startup sweep exists to clean up, except created
        // fresh, and the frontend's retry loop can mint another on the next term-title event.
        let (outcome, last_words) = match await_forward_result(stdout, stderr, listen).await {
            Ok(outcome) => outcome,
            Err(e) => {
                let _ = child.kill().await;
                return Err(e);
            }
        };
        match outcome {
            ForwardOutcome::Ready(port) => {
                established = Some((child, port, last_words));
                break;
            }
            ForwardOutcome::PortTaken => {
                // ExitOnForwardFailure has already ended it; kill() is the reap.
                let _ = child.kill().await;
                log::info!(
                    "SSH tunnel: remote port {} is taken on {} — trying the next candidate",
                    listen.unwrap_or(0),
                    host_key
                );
                // The port agents are pinned to, held by the session we just lost: free it
                // and ask again at once, rather than waiting on a remote that may never notice.
                if let Some(port) = listen.filter(|p| Some(*p) == reclaim_port && !eviction_tried) {
                    match evict_dead_holder(&host_key, &ssh_args, port).await {
                        Eviction::Freed => {
                            eviction_tried = true;
                            plan.push_front((Some(port), 0));
                        }
                        Eviction::Settled => eviction_tried = true,
                        Eviction::NoAnswer => {}
                    }
                }
            }
        }
    }

    let (mut child, remote_port, last_words) =
        established.ok_or_else(|| "SSH tunnel: no remote port could be bound".to_string())?;
    let pid = child.id().ok_or("Failed to get SSH tunnel PID")?;
    record_remote_port(&host_key, remote_port);
    // The drop this attempt was answering is now resolved, whichever port we ended on.
    clear_dropped_tunnel(&host_key);

    log::info!("SSH forward mode=established {} master={pid} live={remote_port}", forward_label(&host_key));

    // Losing the port after all is a mass outage for the agents on this host, not a detail.
    // Nothing downstream can see it — the tabs reconnect, the tunnel reports healthy, and the
    // only symptom is every agent on the host insisting maiTerm is down. Say it here, in the
    // one place that knows both numbers, so the next diagnosis starts from the answer.
    if let Some(prev) = lost_port {
        if prev != remote_port && stranded_tabs > 0 {
            log::warn!(
                "SSH tunnel: {} came back on remote port {} instead of {} — {} tab(s) were \
                 bridged on {}, and any agent ALREADY RUNNING in them has that port baked into \
                 its environment, so its maiTerm MCP and hooks now point at a dead port and it \
                 will report maiTerm as down until {} is served again (on macOS and Linux this \
                 tunnel keeps trying for it).",
                host_key,
                remote_port,
                prev,
                stranded_tabs,
                prev,
                prev
            );
            owe_port(&host_key, prev);
        }
    }
    tend_tunnel(host_key.clone(), ssh_args.clone(), local_port, remote_port, pid);

    // If we replaced a dead master before its monitor ran, the monitor
    // will stand down. Rejoin inherited tabs on a port move so their UI and
    // trigger variables follow the live port without typing into agent PTYs.
    for tid in install_tunnel(&state, &host_key, ssh_args, tab_id, pid, remote_port) {
        let _ = app.emit(&format!("ssh-tunnel-down-{tid}"), ());
    }

    // Spawn background task to monitor the process and clean up on exit.
    //
    // This used to keep the tunnel's state on a clean exit, reasoning that the process was a
    // ControlMaster mux client whose master still held the forwarding. That reading was
    // wrong: what actually exited was the master forking itself into the background under an
    // inherited ControlPersist (see build_tunnel_args). The entry it preserved held a pid
    // that was already dead, which is how a leaked tunnel stayed invisible. With
    // ControlPersist forced off we own the master and it does not fork, so an exit — clean
    // or not — means the forwarding is gone and the tabs on it need to hear about it.
    let state_clone = state.clone();
    let hk = host_key.clone();
    let app_clone = app.clone();
    let up_since = std::time::Instant::now();
    tokio::spawn(async move {
        let status = child.wait().await;
        let lived = up_since.elapsed();
        let exit_ok = status.map(|s| s.success()).unwrap_or(false);
        let _gate = route_gate(&state_clone, &hk).await;
        let Some(tunnel) = take_exited(&state_clone, &hk, pid) else { return };
        let wait = note_tunnel_lifetime(&hk, lived).map_or(0, |w| w.as_secs());
        log::info!("SSH forward mode=exit {} master={pid} clean={exit_ok} lived_secs={} next_login_wait_secs={wait}", forward_label(&hk), lived.as_secs());
        let said = last_words.collect().await;
        if !said.is_empty() {
            log::warn!("SSH tunnel: ssh to {} ended saying: {}", crate::watch::host_label(&hk), said.join(" | "));
        }
        cleanup_cm_socket(&hk);
        forget_setup_runs(&hk);
        if !tunnel.tab_ids.is_empty() {
            note_tunnel_dropped(&hk, tunnel.remote_port, tunnel.tab_ids.len());
        }
        for tid in &tunnel.tab_ids {
            let _ = app_clone.emit(&format!("ssh-tunnel-down-{}", tid), ());
        }
    });

    Ok(SshTunnelInfo {
        tunnel_id: host_key.clone(),
        remote_port,
        host_key,
    })
}

/// Remove a tab from a tunnel's ref count. Kills the tunnel if no tabs remain.
#[tauri::command]
pub async fn detach_ssh_tunnel(
    state: tauri::State<'_, Arc<AppState>>,
    host_key: String,
    tab_id: String,
) -> Result<(), String> {
    let host_key = bridge_key(&host_key);
    let _gate = route_gate(&state, &host_key).await;
    state.ssh_bridged_tabs.write().remove(&tab_id);
    let should_kill = {
        let mut tunnels = state.ssh_tunnels.write();
        if let Some(tunnel) = tunnels.get_mut(&host_key) {
            tunnel.tab_ids.remove(&tab_id);
            if tunnel.tab_ids.is_empty() {
                let pid = tunnel.pid;
                tunnels.remove(&host_key);
                Some(pid)
            } else {
                None
            }
        } else {
            None
        }
    };

    if let Some(pid) = should_kill {
        kill_process(pid);
        cleanup_cm_socket(&host_key);
        forget_setup_runs(&host_key);
        // No tab is left on this host, so no agent of ours is left holding an old port:
        // stop keeping listeners open on a range other installs draw from.
        owed_ports().lock().remove(&host_key);
        log::info!("Killed SSH tunnel for {} (pid {})", host_key, pid);
    }

    Ok(())
}

/// Get info about an active tunnel for a host.
#[tauri::command]
pub fn get_ssh_tunnel(
    state: tauri::State<'_, Arc<AppState>>,
    host_key: String,
) -> Option<SshTunnelInfo> {
    let tunnels = state.ssh_tunnels.read();
    tunnels.get(&bridge_key(&host_key)).map(|t| SshTunnelInfo {
        tunnel_id: t.host_key.clone(),
        remote_port: t.remote_port,
        host_key: t.host_key.clone(),
    })
}

/// Whether a `ps` row is one of OUR reverse tunnels AND genuinely orphaned.
///
/// `needle` carries the trailing separator so `…/cm/` cannot match `…/cm-dev/`; `-R` excludes
/// the short-lived muxed clients (transcript fetches, scp) that share the same socket and are
/// none of our business to kill.
///
/// `ppid == 1` is the part that makes this safe to run at all, and it only became checkable
/// with `ControlPersist=no`: a tunnel belonging to a LIVE maiTerm is now that process's child,
/// while one whose owner is gone has been reparented to init. Without it the sweep rests on
/// "no other instance of my flavour is running", which nothing enforces — there is no
/// single-instance guard, and on Linux a second launch is simply a second process. It would
/// then SIGTERM the live instance's tunnels and take its remote agents offline.
///
/// KNOWN GAP, and the paragraph above is the reason it is easy to miss: that argument shows
/// why the guard is SAFE on Linux, not that Linux is served by it. `ppid == 1` assumes an
/// orphan is reparented to init, which holds on macOS. Under a systemd user session the user
/// manager sets itself as a child subreaper and adopts orphaned descendants instead, so an
/// abandoned tunnel there keeps a ppid that is not 1 and this returns false for every one of
/// them — the sweep no-ops on Linux and the ports it exists to reclaim stay held. UNVERIFIED:
/// no Linux host was available to observe the reparent target. Fixing it needs a different
/// orphan test (e.g. "the parent is not a live maiTerm"), not a different parse.
fn is_orphaned_tunnel(cmd: &str, ppid: u32, needle: &str) -> bool {
    ppid == 1 && cmd.contains(needle) && cmd.contains(" -R ")
}

/// One `ps -eo pid=,ppid=,command=` row → `(pid, ppid, command)`.
///
/// Both numeric columns are RIGHT-ALIGNED in a padded field, so what separates them is a RUN
/// of spaces, not one. The first version of this split with `splitn(3, char::is_whitespace)`,
/// which breaks on each single space: for `"  134     1 /usr/libexec/logd"` the middle field
/// came out EMPTY, the `u32` parse failed, and the row was skipped. That discarded every row
/// whose ppid is short — which is every orphan, the only rows this sweep looks for. Measured
/// against a live process table: 670 rows with ppid 1, none of them seen, so `killed` was
/// always 0. Nothing logs on zero kills, so the sweep looked like it was working while doing
/// nothing at all; the ports kept walking (28607 → 28609 on the first boot after it shipped).
///
/// Consume a whole run of whitespace per column, and keep the command verbatim after it —
/// `is_orphaned_tunnel` matches on `" -R "`, so the interior spacing has to survive.
fn parse_ps_row(line: &str) -> Option<(u32, u32, &str)> {
    let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
    let (ppid, cmd) = rest.trim_start().split_once(char::is_whitespace)?;
    Some((pid.parse().ok()?, ppid.parse().ok()?, cmd.trim_start()))
}

/// The pids of our abandoned tunnels in a `ps` dump. Split out from the sweep so the parse and
/// the predicate can be tested together against REAL `ps` output — testing the predicate alone
/// on pre-split fields is what let the row parse ship broken.
fn orphaned_tunnel_pids<'a>(ps_output: &'a str, needle: &str) -> Vec<(u32, &'a str)> {
    ps_output
        .lines()
        .filter_map(parse_ps_row)
        .filter(|(_, ppid, cmd)| is_orphaned_tunnel(cmd, *ppid, needle))
        .map(|(pid, _, cmd)| (pid, cmd))
        .collect()
}

/// Kill reverse tunnels left behind by a previous run (called at startup).
///
/// `kill_all_tunnels` runs on a clean exit, and a crash or an externally-issued quit — which
/// is how the local deploy script restarts maiTerm — bypasses it. Anything still holding one
/// of our ControlPath sockets at startup is therefore an orphan by definition: this process
/// has not opened a tunnel yet. Left alone they squat their remote ports, and the port walk
/// steps over them, which is how one host marched from 28599 to 28616.
///
/// Matched on our OWN socket directory, with the separator included so the prod sweep cannot
/// reach `cm-dev/` — dev and prod run at the same time by design, and each must only ever
/// kill its own.
#[cfg(unix)]
pub fn kill_orphaned_tunnels() {
    let Some(dir) = cm_socket_path("x").and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
        return;
    };
    let needle = format!("ControlPath={}/", dir.display());
    let Ok(out) = std::process::Command::new(crate::util::proc::program("ps")).args(["-eo", "pid=,ppid=,command="]).output() else {
        return;
    };
    let mut killed = 0;
    let stdout = String::from_utf8_lossy(&out.stdout);
    for (pid, cmd) in orphaned_tunnel_pids(&stdout, &needle) {
        log::info!("Killing orphaned SSH tunnel from a previous run (pid {}): {}", pid, cmd);
        kill_process(pid);
        killed += 1;
    }
    if killed > 0 {
        log::info!("Killed {} orphaned SSH tunnel(s) left by a previous run", killed);
    }
    // Only the sockets of what we just killed. NOT the whole directory: a live sibling
    // instance of this flavour keeps its own masters' sockets in here, and deleting one
    // silently downgrades every muxed client (transcript fetches, remote image staging) to a
    // fresh authenticated connection.
    if killed > 0 {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                // A socket whose master answers is somebody's live tunnel — leave it.
                if !std::os::unix::net::UnixStream::connect(&path).is_ok() {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

#[cfg(not(unix))]
pub fn kill_orphaned_tunnels() {}

/// Kill all SSH tunnels (called on app exit).
pub fn kill_all_tunnels(state: &Arc<AppState>) {
    let tunnels: Vec<(String, u32)> = {
        let mut map = state.ssh_tunnels.write();
        let items: Vec<_> = map.drain().map(|(k, t)| (k, t.pid)).collect();
        items
    };
    for (host_key, pid) in tunnels {
        kill_process(pid);
        cleanup_cm_socket(&host_key);
        log::info!("Killed SSH tunnel for {} on shutdown", host_key);
    }
}

/// Get the local MCP server port (needed by frontend to construct tunnel).
#[tauri::command]
pub fn get_mcp_port(state: tauri::State<'_, Arc<AppState>>) -> Option<u16> {
    *state.mcp_port.read()
}

/// Why the SSH MCP bridge is off in this launch, or None. Its remote setup rewrites the host's
/// `~/.codex/config.toml` with this instance's tunnel port and token, which would point
/// the other maiTerms' agents on that host at an isolated instance (crate::instance).
#[tauri::command]
pub fn get_ssh_bridge_refusal() -> Result<Option<String>, String> {
    Ok(ssh_bridge_refusal())
}

fn ssh_bridge_refusal() -> Option<String> {
    crate::instance::global_write_refusal()
}

/// Get the MCP auth token (needed by frontend to write remote lockfile).
#[tauri::command]
pub fn get_mcp_auth(state: tauri::State<'_, Arc<AppState>>) -> Option<String> {
    state.mcp_auth.read().clone()
}

/// What a tab's ssh command exports so the remote agent can reach THIS maiTerm.
#[derive(serde::Serialize)]
pub struct RemoteBridgeEnv {
    pub codex: bool,
    pub port: u16,
    pub auth: String,
}

/// The bridge values for a host, answerable BEFORE its tunnel exists — which is the whole
/// point: they are baked into the tab's ssh command, and that command is built while the
/// remote is still a login prompt.
///
/// A LIVE tunnel to that host outranks the book, because it is not a prediction: it is where
/// this maiTerm is actually listening. That matters most in the case the book is worst at —
/// a host where collisions pushed us onto a port we did not choose. Tunnels are per-host and
/// shared by every tab on it, so one lookup answers for all of them. Matched on the
/// normalised key, since the tunnel was opened under the ssh command the bridge OBSERVED and
/// this is called with the one the tab has STORED.
#[tauri::command]
pub fn get_remote_bridge_env(
    state: tauri::State<'_, Arc<AppState>>,
    host_key: String,
) -> Option<RemoteBridgeEnv> {
    if ssh_bridge_refusal().is_some() {
        return None;
    }
    let auth = state.mcp_auth.read().clone()?;
    let key = bridge_key(&host_key);
    let live = state.ssh_tunnels.read().get(&key)
        .map(|t| t.remote_port);
    let data = state.app_data.read();
    Some(RemoteBridgeEnv {
        codex: data.preferences.codex_ide && data.preferences.codex_ide_ssh,
        port: live.unwrap_or_else(|| preferred_remote_port(&key)),
        auth,
    })
}

/// The `/maiterm` and `/maiterm-statusline` skills, served from the same bundled
/// source the local install uses. The frontend embeds these in the remote
/// (SSH) skill setup so both work on remote hosts too.
#[derive(serde::Serialize)]
pub struct MaitermSkillScripts {
    pub skill_md: String,
    pub statusline_skill_md: String,
    pub setup_statusline: String,
    pub statusline_command: String,
    /// The maiterm-tab mod's files, (path inside its folder, contents), for the remote copy
    /// in `~/.maiterm/claude-mod/maiterm-tab` (claude_code/claude_mod.rs).
    pub claude_mod: Vec<(String, String)>,
    /// Proxied MCP servers' remote entries: `{ set: {name: entry}, gone: [{name, marker}] }`
    /// (mcp_proxy::entries::remote, docs/mcp-proxy.md §6).
    pub mcp_proxy: serde_json::Value,
}

#[tauri::command]
pub fn get_maiterm_skill_scripts() -> MaitermSkillScripts {
    MaitermSkillScripts {
        mcp_proxy: crate::mcp_proxy::entries::remote(),
        skill_md: crate::claude_code::lockfile::MAITERM_SKILL_MD.to_string(),
        statusline_skill_md: crate::claude_code::lockfile::STATUSLINE_SKILL_MD.to_string(),
        setup_statusline: crate::claude_code::lockfile::STATUSLINE_SETUP_SCRIPT.to_string(),
        statusline_command: crate::claude_code::lockfile::STATUSLINE_PAYLOAD_SCRIPT.to_string(),
        claude_mod: crate::claude_code::claude_mod::files()
            .iter()
            .map(|(p, c)| (p.to_string(), c.to_string()))
            .collect(),
    }
}

/// python3 merge for `~/.codex/config.toml`: textual block-replace of our
/// `[mcp_servers.<name>]` table (NO tomllib/tomli_w dependency — read-only/non-stdlib).
/// Block on stdin, table name via `$__codex_name`. NO single quotes (shell wraps in `''`).
const CODEX_TOML_MERGE_PY: &str = concat!(
    "import os,sys,re\n",
    "p=os.path.expanduser(\"~/.codex/config.toml\")\n",
    "name=os.environ.get(\"__codex_name\",\"\")\n",
    "block=sys.stdin.read()\n",
    "try:\n src=open(p,encoding=\"utf-8\").read()\nexcept FileNotFoundError:\n src=\"\"\n",
    "bom=src[:1] if src.startswith(chr(65279)) else \"\"\nsrc=src[len(bom):]\n",
    // Recognise the table header in every form TOML allows for it, not just the exact string
    // we happen to emit: leading/inner whitespace, a trailing comment, and a quoted key.
    // Matching literally meant `[mcp_servers.maiterm] # note` survived the strip and the block
    // was appended anyway — two declarations of one table, which Codex then cannot parse
    // (review C4).
    "def is_target(line):\n",
    " s=line.strip()\n",
    " if not s.startswith(\"[\"):\n  return False\n",
    " h=s.split(\"#\",1)[0].strip()\n",
    " if not (h.startswith(\"[\") and h.endswith(\"]\")):\n  return False\n",
    " parts=h[1:-1].strip().split(\".\")\n",
    " if len(parts)!=2:\n  return False\n",
    " a=parts[0].strip().strip(chr(34))\n",
    " b=parts[1].strip().strip(chr(34))\n",
    " return a==\"mcp_servers\" and b==name\n",
    "lines=src.splitlines(True)\n",
    "out=[]\ni=0\nhdr=re.compile(r\"^\\s*\\[\")\n",
    "while i<len(lines):\n",
    " if is_target(lines[i]):\n",
    "  i+=1\n",
    "  while i<len(lines) and not hdr.match(lines[i]):\n",
    "   if lines[i].split(\"=\",1)[0].strip().strip(chr(34)+chr(39))==\"command\":\n",
    "    sys.stderr.write(\"maiterm: leaving user stdio server unchanged\\n\")\n    sys.exit(0)\n",
    "   i+=1\n",
    "  continue\n",
    " out.append(lines[i])\n i+=1\n",
    "base=\"\".join(out).rstrip()\n",
    "res=(base+\"\\n\\n\"+block.strip()+\"\\n\") if base else (block.strip()+\"\\n\")\n",
    // Refuse before writing rather than leaving a file Codex cannot load. Exactly one
    // declaration of our table is the only acceptable outcome.
    "n=len([l for l in res.splitlines() if is_target(l)])\n",
    "if n!=1:\n",
    " sys.stderr.write(\"maiterm: refusing config.toml merge, mcp_servers.\"+name+\" would appear \"+str(n)+\" times\\n\")\n",
    " sys.exit(1)\n",
    "open(p,\"w\",encoding=\"utf-8\").write(bom+res)\n",
);

/// python3 merge for `~/.codex/hooks.json`: replace the shim placeholder with the
/// remote's absolute path, then replace-or-append OUR entries per event (matched by
/// `agent-hook.sh`), preserving user hooks and other top-level keys. Ours on stdin,
/// absolute shim path via `$MAITERM_SHIM`. NO single quotes.
const CODEX_HOOKS_MERGE_PY: &str = concat!(
    "import os,sys,json\n",
    "p=os.path.expanduser(\"~/.codex/hooks.json\")\n",
    "shim=os.environ.get(\"MAITERM_SHIM\",\"\")\n",
    "ours=json.loads(sys.stdin.read().replace(\"__MAITERM_SHIM__\",shim))\n",
    // A MISSING file is fine — start fresh. A file that exists and will not parse is not:
    // falling back to {} here rewrote the whole file and took every user hook with it
    // (review C4). Refuse, and say so on stderr where ssh_run_setup surfaces it.
    "try:\n f=open(p)\n",
    "except IOError:\n cur={}\n",
    "else:\n",
    " try:\n  cur=json.load(f)\n",
    " except Exception:\n",
    "  sys.stderr.write(\"maiterm: refusing to rewrite unparseable ~/.codex/hooks.json\\n\")\n",
    "  sys.exit(1)\n",
    "if not isinstance(cur,dict):\n",
    " sys.stderr.write(\"maiterm: refusing to rewrite ~/.codex/hooks.json, top level is not an object\\n\")\n",
    " sys.exit(1)\n",
    "ch=cur.get(\"hooks\")\n",
    "if not isinstance(ch,dict):\n ch={}\n cur[\"hooks\"]=ch\n",
    "def isours(e):\n",
    " for h in e.get(\"hooks\",[]):\n",
    "  if \"agent-hook.sh\" in (h.get(\"command\") or \"\"):\n   return True\n",
    " return False\n",
    "for ev,entries in ours.get(\"hooks\",{}).items():\n",
    " keep=[e for e in ch.get(ev,[]) if not isours(e)]\n",
    " keep.extend(entries)\n",
    " ch[ev]=keep\n",
    "open(p,\"w\").write(json.dumps(cur,indent=2))\n",
);

/// python3 strip for `~/.codex/hooks.json`: remove ONLY maiTerm's entries (matched by
/// `agent-hook.sh`), drop event keys we emptied, and leave user hooks and other top-level keys
/// untouched. Runs when `codex_hooks` is off, so the toggle actually removes a bridged remote's
/// hooks. Absent or unreadable file: exit without writing. NO single quotes (shell wraps in `''`).
const CODEX_HOOKS_STRIP_PY: &str = concat!(
    "import os,json,sys\n",
    "p=os.path.expanduser(\"~/.codex/hooks.json\")\n",
    // A file we cannot parse is a file we must not rewrite — the same rule the merge follows.
    "try:\n cur=json.load(open(p))\nexcept Exception:\n sys.exit(0)\n",
    "if not isinstance(cur,dict):\n sys.exit(0)\n",
    "ch=cur.get(\"hooks\")\n",
    "if not isinstance(ch,dict):\n sys.exit(0)\n",
    "def isours(e):\n",
    " for h in e.get(\"hooks\",[]):\n",
    "  if \"agent-hook.sh\" in (h.get(\"command\") or \"\"):\n   return True\n",
    " return False\n",
    "changed=False\n",
    "for ev in list(ch.keys()):\n",
    " entries=ch.get(ev) or []\n",
    " keep=[e for e in entries if not isours(e)]\n",
    " if len(keep)!=len(entries):\n  changed=True\n",
    " if keep:\n  ch[ev]=keep\n else:\n  del ch[ev]\n",
    "if changed:\n open(p,\"w\").write(json.dumps(cur,indent=2))\n",
);

/// Build the shell script that installs maiTerm's Codex integration on a REMOTE host
/// over the SSH reverse tunnel, mirroring the local `CodexRegistrar` by reusing the SAME
/// Rust renderers (`render_codex_remote_artifacts`) so remote and local artifacts can't
/// drift. Writes `~/.codex/config.toml` (`[mcp_servers.<name>]` → the tunnel port via the
/// streamable-HTTP `/mcp` endpoint + `http_headers` auth), the executable hook shim, a
/// merged `~/.codex/hooks.json` (user hooks preserved), and the prompt. The whole body
/// no-ops on hosts without the `codex` CLI. Run it via `ssh_run_setup` (background SSH,
/// NOT the interactive PTY). `tab_id` reaches the shim through the env / `~/.aiterm` file
/// the Claude setup block already writes — identical to how remote Claude resolves it.
#[tauri::command]
pub fn build_codex_setup_script(remote_port: u16, auth: String, tab_id: String, hooks: bool) -> String {
    let _ = tab_id; // resolved on the remote via env / ~/.aiterm, like Claude's hooks

    let (config_block, hooks_json, prompt) =
        crate::claude_code::codex::render_codex_remote_artifacts(remote_port, &auth);
    let name = crate::state::agent_runtime::mcp_server_name(crate::state::AgentRuntime::Codex);
    // Reconnect may move the tunnel without updating the interactive shell.
    // Keep connection details out of the trusted command and the token out of the shim.
    use sha2::{Digest, Sha256};
    // Use the same node check at installation and delivery. Hostnames can repeat
    // across VMs sharing a home. Without a boot identity, keep live ports unchanged.
    let node_check = r#"import hashlib,os,sys,subprocess
try:
    if sys.platform.startswith("linux"):
        boot=open("/proc/sys/kernel/random/boot_id","rb").read().strip()
        if boot:
            boot+=os.fsencode(os.readlink("/proc/self/ns/net"))
    elif sys.platform=="darwin":
        boot=subprocess.check_output(["/usr/sbin/sysctl","-n","kern.bootsessionuuid"],stderr=subprocess.DEVNULL).strip()
    else:
        boot=b""
except (OSError,subprocess.CalledProcessError):
    boot=b""
node=hashlib.sha256(os.fsencode(os.uname().nodename)+boot).hexdigest() if boot else ""
"#;
    let shim = crate::claude_code::lockfile::AGENT_HOOK_SHIM
        .replace("# __MAITERM_NODE_CHECK__", node_check)
        .replacen("bridge_port=''", &format!("bridge_port='{remote_port}'"), 1)
        .replace("bridge_digest=''", &format!("bridge_digest='{:x}'", Sha256::digest(auth.as_bytes())));
    let stamp_node = format!(r#"python3 -I -c '{node_check}sys.stdout.write(sys.stdin.read().replace("__MAITERM_NODE__",node))'"#);

    // Single-quote shell-var payloads (escape embedded single quotes the POSIX way).
    let q = |s: &str| s.replace('\'', "'\\''");
    let python_check = "python3 -I -c 'import http.client, secrets, sys; sys.exit(sys.version_info < (3, 6))' 2>/dev/null";
    let bridge = include_str!("../../resources/codex/bridge.py");
    let route = include_str!("../../resources/codex/route.py");
    let ssh = include_str!("../../resources/codex/ssh.sh")
        .replace("__MAITERM_PYTHON_CHECK__", python_check)
        .replace("__MAITERM_PORT__", &remote_port.to_string())
        .replace("__MAITERM_ROUTE__", &q(&format!("{bridge}\n{route}")));
    let launcher = crate::claude_code::codex::CODEX_LAUNCH_SH.replace(
        "# __MAITERM_SSH_LAUNCH__",
        ssh.trim_end(),
    );

    let toml_py = CODEX_TOML_MERGE_PY;
    let hooks_py = CODEX_HOOKS_MERGE_PY;

    let mut lines: Vec<String> = Vec::new();
    // Run inside a subshell so augmenting PATH (appended after user's $PATH so virtualenv/nvm/
    // pyenv precedence is preserved) and temp vars never leak into an interactive PTY shell when
    // reused by "Install MCP for Current User". Non-interactive sshd sessions have a minimal PATH
    // that omits ~/.local/bin, Homebrew, and user npm/bun/volta shims where `codex` is installed.
    lines.push("(".to_string());
    lines.push(
        "PATH=\"$PATH:$HOME/.local/bin:$HOME/.npm-global/bin:$HOME/.bun/bin:$HOME/.volta/bin:$HOME/bin:/opt/homebrew/bin:/usr/local/bin\""
            .to_string(),
    );
    // No-op cleanly on hosts without the Codex CLI. Use if/then/fi (NOT `|| exit`).
    lines.push("if command -v codex >/dev/null 2>&1; then".to_string());
    // Install the guarded shell launcher even without Python. Never cache
    // partial setup as successful or write a new token-bearing config then.
    lines.push(format!("python_ok=0; if {python_check}; then python_ok=1; fi"));
    // A different host sharing HOME may still have a verified session.
    // Keep the previous reconnect port only as a hint. A launch-time
    // environment cannot prove who owns a listener at hook delivery.
    lines.push("shim_abs=\"$HOME/.codex/hooks/agent-hook.sh\"".into());
    if hooks {
        lines.push(r#"if [ "$python_ok" = 0 ] && [ -f "$shim_abs" ]; then
last_port=$(sed -n "/^bridge_port='[0-9][0-9]*'$/ { s/[^0-9]//g; p; q; }" "$shim_abs")"#.into());
        lines.push("guard_tmp=$(mktemp \"$shim_abs.XXXXXX\") || exit 1".into());
        lines.push(r#"printf '%s\n' '#!/usr/bin/env bash' "bridge_port='$last_port'" > "$guard_tmp" || exit 1"#.into());
        lines.push("cat >> \"$guard_tmp\" <<'MAITERM_CODEX_GUARD_EOF' || exit 1".into());
        lines.push(r#"skip_unverified() { cat >/dev/null; printf '{}'; exit 0; }
case "${MAITERM_CODEX_ROUTE:-}" in
  ''|*[!0-9]*) skip_unverified ;;
esac
if [ "$MAITERM_CODEX_ROUTE" != "${MAITERM_PORT:-}" ] ||
   [ -z "${MAITERM_TAB_ID:-}" ] || [ -z "${MAITERM_AUTH:-}" ]; then
  skip_unverified
fi"#.into());
        let recovery = include_str!("../../resources/codex/recovery.py");
        let budgets = crate::claude_code::codex::recovery_hook_budgets();
        let program = q(&format!("{bridge}\nHOOK_BUDGETS = {budgets}\n{recovery}"));
        lines.push(format!(r#"payload=$(cat)
reply=$(printf '%s' "$payload" | python3 -I -c '{program}' "$MAITERM_PORT" "$bridge_port" 2>/dev/null) || reply=
if [ -n "$reply" ]; then printf '%s' "$reply"; else printf '{{}}'; fi"#));
        lines.push("MAITERM_CODEX_GUARD_EOF".into());
        lines.push("chmod 755 \"$guard_tmp\" && mv -f \"$guard_tmp\" \"$shim_abs\" || exit 1".into());
        lines.push("fi".into());
    } else {
        lines.push("rm -f \"$shim_abs\" || exit 1".into());
    }
    lines.push("mkdir -p ~/.maiterm/codex && launch_tmp=$(mktemp ~/.maiterm/codex/launch.XXXXXX) && cat > \"$launch_tmp\" <<'MAITERM_CODEX_LAUNCH_EOF' && mv -f \"$launch_tmp\" ~/.maiterm/codex/launch.sh || exit 1".into());
    lines.push(launcher.trim_end().into());
    lines.push("MAITERM_CODEX_LAUNCH_EOF".into());
    lines.push("login_tmp=$(mktemp ~/.maiterm/codex/login.XXXXXX) && cat > \"$login_tmp\" <<'MAITERM_CODEX_LOGIN_EOF' && mv -f \"$login_tmp\" ~/.maiterm/codex/login.sh || exit 1".into());
    lines.push(crate::claude_code::codex::CODEX_LOGIN_SH.trim_end().into());
    lines.push("MAITERM_CODEX_LOGIN_EOF".into());
    lines.push("[ \"$python_ok\" = 1 ] || { echo 'maiterm: Codex SSH integration needs Python 3.6 or later' >&2; exit 1; }".into());
    lines.push("mkdir -p ~/.codex/hooks ~/.codex/prompts || exit 1".into());
    if hooks {
        // Hook shim — literal bytes via a quoted heredoc (no expansion of $1/$HOME/etc).
        // Two hosts can mount the same home. A port override belongs to the
        // installing node, even when both tunnels share a maiTerm instance.
        lines.push("shim_tmp=$(mktemp \"$shim_abs.XXXXXX\") || exit 1".into());
        lines.push(format!(r#"{stamp_node} > "$shim_tmp" <<'MAITERM_CODEX_SHIM_EOF' || exit 1"#));
        lines.push(shim.trim_end().to_string());
        lines.push("MAITERM_CODEX_SHIM_EOF".to_string());
        lines.push("chmod 755 \"$shim_tmp\" && mv -f \"$shim_tmp\" \"$shim_abs\" || exit 1".to_string());
    }
    // The skill follows the remote setup shell's CODEX_HOME. Never run its
    // helper here: opting into the layout is an independent user action.
    lines.push("python3 -I - <<'MAITERM_CODEX_STATUSLINE_EOF' || echo 'maiterm: could not install the optional Codex status line skill' >&2".into());
    lines.push(format!("files = {}", serde_json::to_string(&crate::claude_code::codex::statusline_files()).unwrap()));
    lines.push(r#"import hashlib, os, pathlib, sys, tempfile
root = pathlib.Path(os.environ.get("CODEX_HOME") or pathlib.Path.home() / ".codex")
folder = root / "skills" / "maiterm-statusline"
def managed_digest(directory):
    if directory.is_symlink() or not directory.is_dir():
        return None
    paths = [directory / name for name, _ in files]
    if any(p.is_symlink() or not p.is_file() for p in paths) or set(directory.iterdir()) != set(paths):
        return None
    digest = hashlib.sha256(paths[0].read_bytes() + paths[1].read_bytes()).hexdigest()
    return digest if paths[2].read_bytes() == digest.encode() else None

existing = os.path.lexists(folder)
if existing:
    current = managed_digest(folder)
    if not current or current == files[2][1]:
        raise SystemExit(0)
folder.parent.mkdir(parents=True, exist_ok=True)
# Hidden siblings stay on the same filesystem. Never recursively clean a backup.
stage = pathlib.Path(tempfile.mkdtemp(prefix=".maiterm-footer-", dir=folder.parent))
slot = stage / "bundle"

def exchange():
    # Never hide a working installation, even if setup is killed mid-upgrade.
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    a, b = os.fsencode(folder), os.fsencode(slot)
    if sys.platform == "darwin":
        rc = libc.renamex_np(a, b, 2)  # RENAME_SWAP
    elif sys.platform == "linux" and hasattr(libc, "renameat2"):
        rc = libc.renameat2(-100, a, -100, b, 2)  # AT_FDCWD, RENAME_EXCHANGE
    else:
        raise OSError("Atomic skill upgrade unavailable")
    if rc:
        raise OSError(os.strerror(ctypes.get_errno()))

def discard(expected):
    if managed_digest(slot) != expected:
        raise OSError("Previous skill changed during installation")
    for name, _ in files:
        (slot / name).unlink()
    slot.rmdir()

try:
    slot.mkdir()
    for name, text in files:
        (slot / name).write_bytes(text.encode())
    if not existing:
        try:
            slot.rename(folder)
        except OSError:
            discard(files[2][1])
            raise
    else:
        try:
            exchange()
        except (ImportError, AttributeError, OSError):
            discard(files[2][1])
            raise
        try:
            if managed_digest(slot) != current:
                raise OSError("Codex skill changed during installation")
        except OSError:
            if managed_digest(folder) == files[2][1]:
                exchange()
                discard(files[2][1])
            raise
        discard(current)
finally:
    if os.path.lexists(slot):
        print("maiterm: Codex skill staging files retained at", slot, file=sys.stderr)
    else:
        stage.rmdir()
MAITERM_CODEX_STATUSLINE_EOF"#.into());
    // Prompt.
    lines.push("cat > ~/.codex/prompts/maiterm.md <<'MAITERM_CODEX_PROMPT_EOF'".to_string());
    lines.push(prompt.trim_end().to_string());
    lines.push("MAITERM_CODEX_PROMPT_EOF".to_string());
    // Reconcile hooks even on a read-only config. Neither failure can be
    // remembered as successful setup by the per-tunnel cache.
    lines.push("codex_setup_ok=1".into());
    lines.push(format!("__codex_toml='{}'", q(&config_block)));
    lines.push(
        format!("printf '%s' \"$__codex_toml\" | __codex_name='{}' python3 -c '", q(name))
            + toml_py
            + "' || codex_setup_ok=0",
    );
    // hooks.json merge (ours on stdin, abs shim path via env). Gated on the same
    // `codex_hooks` preference as the local install — the remote path used to install hooks
    // whatever the toggle said (review C3). With hooks off, ours are stripped instead, so
    // turning the preference off actually stops a bridged remote reporting.
    if hooks {
        lines.push(format!("__codex_hooks='{}'", q(&hooks_json)));
        lines.push(
            "printf '%s' \"$__codex_hooks\" | MAITERM_SHIM=\"$shim_abs\" python3 -c '".to_string()
                + hooks_py
                + "' || codex_setup_ok=0",
        );
    } else {
        lines.push("python3 -c '".to_string() + CODEX_HOOKS_STRIP_PY + "' || codex_setup_ok=0");
    }
    lines.push("[ \"$codex_setup_ok\" = 1 ]".into());
    lines.push("fi".to_string());
    lines.push(")".to_string());

    lines.join("\n")
}

/// python3 merge for `~/.gemini/config/mcp_config.json` on a remote host: sets `mcpServers.maiterm`
/// (pointing at `$HOME/.gemini/config/plugins/maiterm/mcp-stdio.sh`) and add-only merges any
/// enabled proxied MCP servers (`$__agy_proxy` JSON `{ "set": { name: { path, marker } } }`)
/// without overwriting native user entries, symlinks, or malformed JSON. NO single quotes (wrapped in `''`).
const AGY_MCP_CONFIG_MERGE_PY: &str = concat!(
    "import json,os,sys,tempfile\n",
    "p=os.path.expanduser(\"~/.gemini/config/mcp_config.json\")\n",
    "wrapper=os.path.expanduser(\"~/.gemini/config/plugins/maiterm/mcp-stdio.sh\")\n",
    "if os.path.islink(p):\n",
    " if not os.path.exists(p):\n",
    "  sys.stderr.write(\"maiterm: refusing to rewrite dangling symlink ~/.gemini/config/mcp_config.json\\n\")\n",
    "  sys.exit(0)\n",
    " p=os.path.realpath(p)\n",
    "cur={}\n",
    "orig_mode=None\n",
    "if os.path.exists(p):\n",
    " try:\n",
    "  orig_mode=os.stat(p).st_mode&0o7777\n",
    "  raw=open(p).read()\n",
    "  cur=json.loads(raw) if raw.strip() else {}\n",
    " except Exception:\n",
    "  sys.stderr.write(\"maiterm: refusing to rewrite unparseable ~/.gemini/config/mcp_config.json\\n\")\n",
    "  sys.exit(0)\n",
    "if not isinstance(cur,dict):\n",
    " sys.stderr.write(\"maiterm: refusing to rewrite ~/.gemini/config/mcp_config.json, top level is not an object\\n\")\n",
    " sys.exit(0)\n",
    "servers=cur.get(\"mcpServers\")\n",
    "if servers is None:\n",
    " servers={}\n",
    " cur[\"mcpServers\"]=servers\n",
    "if not isinstance(servers,dict):\n",
    " sys.exit(0)\n",
    "changed=False\n",
    "want={\"command\":\"bash\",\"args\":[wrapper]}\n",
    "if servers.get(\"maiterm\")!=want:\n",
    " servers[\"maiterm\"]=want\n",
    " changed=True\n",
    "proxy_raw=os.environ.get(\"__agy_proxy\",\"\")\n",
    "if proxy_raw:\n",
    " try:\n",
    "  pset=json.loads(proxy_raw).get(\"set\",{})\n",
    " except Exception:\n",
    "  pset={}\n",
    " if isinstance(pset,dict):\n",
    "  for name,spec in pset.items():\n",
    "   if not isinstance(spec,dict):\n",
    "    continue\n",
    "   path_arg=spec.get(\"path\",\"\")\n",
    "   marker=spec.get(\"marker\",\"\")\n",
    "   if not path_arg or not marker:\n",
    "    continue\n",
    "   entry={\"command\":\"bash\",\"args\":[wrapper,\"--path\",path_arg],\"env\":{\"MAITERM_PROXY\":marker}}\n",
    "   ex=servers.get(name)\n",
    "   if ex is None:\n",
    "    servers[name]=entry\n",
    "    changed=True\n",
    "   elif isinstance(ex,dict) and isinstance(ex.get(\"env\"),dict) and ex[\"env\"].get(\"MAITERM_PROXY\")==marker and ex!=entry:\n",
    "    servers[name]=entry\n",
    "    changed=True\n",
    "if changed:\n",
    " parent=os.path.dirname(p)\n",
    " tmp=None\n",
    " try:\n",
    "  os.makedirs(parent,exist_ok=True)\n",
    "  fd,tmp=tempfile.mkstemp(prefix=\".maiterm-tmp-\",dir=parent)\n",
    "  with os.fdopen(fd,\"w\") as f:\n",
    "   f.write(json.dumps(cur,indent=2)+\"\\n\")\n",
    "  if orig_mode is not None:\n",
    "   os.chmod(tmp,orig_mode)\n",
    "  os.replace(tmp,p)\n",
    " except Exception as e:\n",
    "  sys.stderr.write(\"maiterm: could not update ~/.gemini/config/mcp_config.json: \"+str(e)+\"\\n\")\n",
    "  if tmp is not None:\n",
    "   try:\n",
    "    os.unlink(tmp)\n",
    "   except OSError:\n",
    "    pass\n",
    "  sys.exit(0)\n",
);

/// python3 merge for `~/.gemini/antigravity-cli/settings.json` on a remote host: ensures
/// `"mcp(maiterm/*)"` is in `permissions.allow`, preserving symlinks, file permissions, and
/// all other settings while refusing dangling symlinks or malformed JSON. NO single quotes (shell wraps in `''`).
const AGY_SETTINGS_ALLOW_MERGE_PY: &str = concat!(
    "import json,os,sys,tempfile\n",
    "p=os.path.expanduser(\"~/.gemini/antigravity-cli/settings.json\")\n",
    "rule=\"mcp(maiterm/*)\"\n",
    "if os.path.islink(p):\n",
    " if not os.path.exists(p):\n",
    "  sys.stderr.write(\"maiterm: refusing to rewrite dangling symlink ~/.gemini/antigravity-cli/settings.json\\n\")\n",
    "  sys.exit(0)\n",
    " p=os.path.realpath(p)\n",
    "cur={}\n",
    "orig_mode=None\n",
    "if os.path.exists(p):\n",
    " try:\n",
    "  orig_mode=os.stat(p).st_mode&0o7777\n",
    "  raw=open(p).read()\n",
    "  cur=json.loads(raw) if raw.strip() else {}\n",
    " except Exception:\n",
    "  sys.stderr.write(\"maiterm: refusing to rewrite unparseable ~/.gemini/antigravity-cli/settings.json\\n\")\n",
    "  sys.exit(0)\n",
    "if not isinstance(cur,dict):\n",
    " sys.exit(0)\n",
    "perms=cur.get(\"permissions\")\n",
    "if perms is None:\n",
    " perms={}\n",
    " cur[\"permissions\"]=perms\n",
    "if not isinstance(perms,dict):\n",
    " sys.exit(0)\n",
    "allow=perms.get(\"allow\")\n",
    "if allow is None:\n",
    " allow=[]\n",
    " perms[\"allow\"]=allow\n",
    "if not isinstance(allow,list):\n",
    " sys.exit(0)\n",
    "if not any(isinstance(x,str) and x==rule for x in allow):\n",
    " allow.append(rule)\n",
    " parent=os.path.dirname(p)\n",
    " tmp=None\n",
    " try:\n",
    "  os.makedirs(parent,exist_ok=True)\n",
    "  fd,tmp=tempfile.mkstemp(prefix=\".maiterm-tmp-\",dir=parent)\n",
    "  with os.fdopen(fd,\"w\") as f:\n",
    "   f.write(json.dumps(cur,indent=2)+\"\\n\")\n",
    "  if orig_mode is not None:\n",
    "   os.chmod(tmp,orig_mode)\n",
    "  os.replace(tmp,p)\n",
    " except Exception as e:\n",
    "  sys.stderr.write(\"maiterm: could not update ~/.gemini/antigravity-cli/settings.json: \"+str(e)+\"\\n\")\n",
    "  if tmp is not None:\n",
    "   try:\n",
    "    os.unlink(tmp)\n",
    "   except OSError:\n",
    "    pass\n",
    "  sys.exit(0)\n",
);

/// Non-interactive sshd PATH fallback dirs so default `agy` installs (`~/.local/bin/agy`,
/// `/opt/homebrew/bin/agy`, `$HOME/bin/agy`) are found during `ssh_run_setup`. Appended after
/// `$PATH` inside a subshell so interactive PTY runs never mutate or reorder the user's `PATH`.
const AGY_REMOTE_PATH_LINE: &str =
    "PATH=\"$PATH:$HOME/.local/bin:$HOME/.antigravity/bin:$HOME/bin:/opt/homebrew/bin:/usr/local/bin\"";

/// Build the shell script that installs maiTerm's Antigravity (`agy`) integration on a REMOTE
/// host over the SSH reverse tunnel, reusing the same Rust renderers (`render_agy_remote_artifacts`)
/// so local and remote never drift. Instance-independent: no port or token is baked into disk
/// files — `mcp-stdio.sh` + `mcp-stdio.py` read `$MAITERM_PORT`, `$MAITERM_AUTH`, and
/// `$MAITERM_TAB_ID` from the shell environment (with `~/.aiterm` fallback). Wrapped in a subshell
/// and guarded with `if/fi` (never `exit`), so it is safe in interactive `sudo`/`su` shells too.
#[tauri::command]
pub fn build_agy_setup_script(hooks: bool) -> String {
    let art = crate::claude_code::agy::render_agy_remote_artifacts();
    let proxy_json = crate::mcp_proxy::entries::remote_agy().to_string();
    let q = |s: &str| s.replace('\'', "'\\''");

    let mut lines: Vec<String> = Vec::new();
    lines.push("(".to_string());
    lines.push(AGY_REMOTE_PATH_LINE.to_string());
    lines.push("if command -v agy >/dev/null 2>&1; then".to_string());
    lines.push("__agy_plugin=\"$HOME/.gemini/config/plugins/maiterm\"".to_string());
    lines.push("mkdir -p \"$__agy_plugin/rules\" \"$__agy_plugin/skills/maiterm\" \"$__agy_plugin/skills/maiterm-statusline/bin\"".to_string());
    lines.push("cat > \"$__agy_plugin/plugin.json\" <<'MAITERM_AGY_PLUGIN_EOF'".to_string());
    lines.push(art.plugin_json.trim_end().to_string());
    lines.push("MAITERM_AGY_PLUGIN_EOF".to_string());
    lines.push("cat > \"$__agy_plugin/rules/AGENTS.md\" <<'MAITERM_AGY_AGENTS_EOF'".to_string());
    lines.push(art.agents_md.trim_end().to_string());
    lines.push("MAITERM_AGY_AGENTS_EOF".to_string());
    lines.push("cat > \"$__agy_plugin/skills/maiterm/SKILL.md\" <<'MAITERM_AGY_SKILL_EOF'".to_string());
    lines.push(art.skill_md.trim_end().to_string());
    lines.push("MAITERM_AGY_SKILL_EOF".to_string());
    lines.push("cat > \"$__agy_plugin/skills/maiterm-statusline/SKILL.md\" <<'MAITERM_AGY_SL_SKILL_EOF'".to_string());
    lines.push(art.statusline_skill_md.trim_end().to_string());
    lines.push("MAITERM_AGY_SL_SKILL_EOF".to_string());
    lines.push("cat > \"$__agy_plugin/skills/maiterm-statusline/bin/setup-statusline.sh\" <<'MAITERM_AGY_SL_SETUP_EOF'".to_string());
    lines.push(art.statusline_setup_sh.trim_end().to_string());
    lines.push("MAITERM_AGY_SL_SETUP_EOF".to_string());
    lines.push("cat > \"$__agy_plugin/skills/maiterm-statusline/bin/statusline-command.sh\" <<'MAITERM_AGY_SL_CMD_EOF'".to_string());
    lines.push(art.statusline_command_sh.trim_end().to_string());
    lines.push("MAITERM_AGY_SL_CMD_EOF".to_string());
    lines.push("chmod 755 \"$__agy_plugin/skills/maiterm-statusline/bin/setup-statusline.sh\" \"$__agy_plugin/skills/maiterm-statusline/bin/statusline-command.sh\"".to_string());
    lines.push("cat > \"$__agy_plugin/mcp-stdio.py\" <<'MAITERM_AGY_BRIDGE_EOF'".to_string());
    lines.push(art.mcp_stdio_py.trim_end().to_string());
    lines.push("MAITERM_AGY_BRIDGE_EOF".to_string());
    lines.push("chmod 755 \"$__agy_plugin/mcp-stdio.py\"".to_string());
    lines.push("cat > \"$__agy_plugin/mcp-stdio.sh\" <<'MAITERM_AGY_WRAPPER_EOF'".to_string());
    lines.push(art.mcp_stdio_sh.trim_end().to_string());
    lines.push("MAITERM_AGY_WRAPPER_EOF".to_string());
    lines.push("chmod 755 \"$__agy_plugin/mcp-stdio.sh\"".to_string());
    lines.push("rm -f \"$__agy_plugin/mcp_config.json\"".to_string());
    if hooks {
        lines.push("mkdir -p \"$__agy_plugin/hooks\"".to_string());
        lines.push("cat > \"$__agy_plugin/hooks/agy-hook.sh\" <<'MAITERM_AGY_SHIM_EOF'".to_string());
        lines.push(art.hook_shim.trim_end().to_string());
        lines.push("MAITERM_AGY_SHIM_EOF".to_string());
        lines.push("chmod 755 \"$__agy_plugin/hooks/agy-hook.sh\"".to_string());
        lines.push("cat > \"$__agy_plugin/hooks.json\" <<'MAITERM_AGY_HOOKS_EOF'".to_string());
        lines.push(art.hooks_json.trim_end().to_string());
        lines.push("MAITERM_AGY_HOOKS_EOF".to_string());
    } else {
        lines.push("rm -f \"$__agy_plugin/hooks.json\" \"$__agy_plugin/hooks/agy-hook.sh\"".to_string());
    }
    lines.push(format!("__agy_proxy='{}'", q(&proxy_json)));
    lines.push(
        "__agy_proxy=\"$__agy_proxy\" python3 -c '".to_string() + AGY_MCP_CONFIG_MERGE_PY + "'",
    );
    lines.push("python3 -c '".to_string() + AGY_SETTINGS_ALLOW_MERGE_PY + "'");
    lines.push("fi".to_string());
    lines.push(")".to_string());

    lines.join("\n")
}

/// Lightweight remote proxy-only refresh script for already-bridged SSH hosts (called when a
/// proxied MCP server is added/enabled via `mcp-proxy-entries-changed`). Only touches
/// `~/.gemini/config/mcp_config.json` if `agy` is installed and the maiTerm plugin wrapper exists.
#[tauri::command]
pub fn build_agy_proxy_refresh_script() -> String {
    let proxy_json = crate::mcp_proxy::entries::remote_agy().to_string();
    let q = |s: &str| s.replace('\'', "'\\''");
    [
        "(".to_string(),
        AGY_REMOTE_PATH_LINE.to_string(),
        "if command -v agy >/dev/null 2>&1 && [ -x \"$HOME/.gemini/config/plugins/maiterm/mcp-stdio.sh\" ]; then".to_string(),
        format!("__agy_proxy='{}'", q(&proxy_json)),
        "__agy_proxy=\"$__agy_proxy\" python3 -c '".to_string() + AGY_MCP_CONFIG_MERGE_PY + "'",
        "fi".to_string(),
        ")".to_string(),
    ]
    .join("\n")
}

// ── Bounding maiTerm's own short-lived ssh connections per host ─────────────────────────────
//
// A restart reopens every ssh tab at once, and each bridged tab used to run its five setup
// scripts (Claude, Codex, Antigravity, Deshittify, Agent Defaults) on its own connection. With
// 60 tabs on one login that was ~300 connections in two minutes to one server, which reset them
// at key exchange; the resets killed the interactive tabs, whose reconnects sent more
// (2026-12-05, ~720 connections to one host). Two rules stop it:
//
// 1. At most `HOST_SSH_CONCURRENCY` of these connections run at once per login (`host_permit`).
//    The setup's own 30 s deadline starts only once it holds a permit.
// 2. A connect's setup script is run once per tunnel: tabs on one login get the same script
//    (it carries the tunnel's port, never the tab, except a sole tab's `~/.aiterm` line), so
//    every tab after the first joins the run in flight or, once it ran cleanly, skips it.
//    Only the LAST script of each kind (claude, codex, …) on a login counts as done: a
//    different one since — a preference flipped, a sole tab's `~/.aiterm` variant — has
//    rewritten the same remote files, so going back to an earlier script runs it again. The
//    records are dropped when that login's tunnel goes down (`forget_setup_runs`), so a
//    reconnect sets the host up again once.

const HOST_SSH_CONCURRENCY: usize = 3;

fn host_key_of(ssh_args: &str) -> String {
    bridge_key(ssh_args.trim().trim_start_matches("ssh ").trim())
}

static HOST_PERMITS: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>>,
> = std::sync::LazyLock::new(Default::default);

/// Wait for a turn to open one of maiTerm's own short-lived ssh connections to this login.
pub(crate) async fn host_permit(ssh_args: &str) -> tokio::sync::OwnedSemaphorePermit {
    let sem = HOST_PERMITS
        .lock()
        .entry(host_key_of(ssh_args))
        .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(HOST_SSH_CONCURRENCY)))
        .clone();
    // Never closed, so acquiring can't fail.
    sem.acquire_owned().await.expect("host permit semaphore is never closed")
}

/// `Ok(true)`: the script ran and exited 0. `Ok(false)`: ssh itself failed (255) — kept as
/// success for the bridge, as before, but never recorded as done.
type SetupOutcome = Result<bool, String>;

type SetupCell = Arc<tokio::sync::OnceCell<SetupOutcome>>;

/// (login, kind) → the last script of that kind started there (its hash) and its run.
static SETUP_RUNS: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<(String, String), (u64, SetupCell)>>,
> = std::sync::LazyLock::new(Default::default);

fn script_hash(script: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    script.hash(&mut h);
    h.finish()
}

/// The login's tunnel went down: its next connect runs its setup again.
pub(crate) fn forget_setup_runs(host_key: &str) {
    let key = host_key_of(host_key);
    SETUP_RUNS.lock().retain(|(h, _), _| *h != key);
}

/// Run setup commands on a remote host via a separate background SSH connection.
/// This avoids injecting commands into the user's interactive PTY.
/// Spawns `ssh {ssh_args} 'sh -s'` and feeds `setup_script` on stdin so the script always runs
/// under POSIX `sh` regardless of whether the remote user's login shell is zsh, bash, fish, or csh.
///
/// `once_kind`: a connect's setup, named by its kind (`claude`, `codex`, `agy`, `deshittify`,
/// `agent_defaults`) — run once per tunnel while it is the last script of that kind (see
/// above). Refreshes leave it unset: they run because something changed.
#[tauri::command]
pub async fn ssh_run_setup(
    ssh_args: String,
    setup_script: String,
    once_kind: Option<String>,
) -> Result<(), String> {
    if let Some(why) = ssh_bridge_refusal() {
        return Err(why);
    }
    let Some(kind) = once_kind else {
        return run_setup_now(&ssh_args, &setup_script).await.map(|_| ());
    };
    once_per_connection_run(
        (host_key_of(&ssh_args), kind),
        script_hash(&setup_script),
        || run_setup_now(&ssh_args, &setup_script),
    )
    .await
    .map(|_| ())
}

/// Join the run of this script in flight, skip it if it was the last of its kind to run
/// cleanly on this connection, or start it with `run`.
async fn once_per_connection_run<F, Fut>(key: (String, String), hash: u64, run: F) -> SetupOutcome
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = SetupOutcome>,
{
    let cell = {
        let mut runs = SETUP_RUNS.lock();
        // Replay and foreground detection can spell one login differently. A
        // Codex setup on either tunnel rewrites the same MCP URL.
        // Invalidate the other spelling, but never share success across SSH
        // arguments: different ports or identities can reach different homes.
        if key.1 == "codex" {
            let target = port_book_key(&key.0);
            runs.retain(|(host, kind), _| {
                kind != "codex" || host == &key.0 || port_book_key(host) != target
            });
        }
        match runs.get(&key) {
            Some((h, cell)) if *h == hash => cell.clone(),
            // None yet, or another script of this kind since: this one runs (again).
            _ => {
                let cell = SetupCell::default();
                runs.insert(key.clone(), (hash, cell.clone()));
                cell
            }
        }
    };
    let outcome = cell.get_or_init(run).await.clone();
    if !matches!(outcome, Ok(true)) {
        // Not done: the next tab tries again. Only this run's own entry is removed.
        let mut runs = SETUP_RUNS.lock();
        if runs.get(&key).is_some_and(|(_, c)| Arc::ptr_eq(c, &cell)) {
            runs.remove(&key);
        }
    }
    outcome
}

async fn run_setup_now(ssh_args: &str, setup_script: &str) -> SetupOutcome {
    let _permit = host_permit(ssh_args).await;
    let setup_script = setup_script.to_string();
    let ssh_args = ssh_args.to_string();
    log::info!("SSH setup: ssh {} sh -s <script>", ssh_args);
    let cmd_args = setup_argv(&ssh_args);

    // Killed and reaped at the deadline: a setup ssh left running on a hung host is one more
    // connection per retry.
    use crate::util::proc::{self, RunError};
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&cmd_args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed to spawn SSH setup: {}", e))?;
    // Feed stdin concurrently with draining stdout/stderr so a large script can never deadlock on
    // pipe buffers, and drop stdin (EOF) so `sh -s` finishes cleanly.
    let writer = child.stdin.take().map(|mut stdin| {
        tokio::spawn(async move {
            let _ = stdin.write_all(setup_script.as_bytes()).await;
            if !setup_script.ends_with('\n') {
                let _ = stdin.write_all(b"\n").await;
            }
            let _ = stdin.shutdown().await;
        })
    });
    let output_res = proc::wait_output_timeout(child, std::time::Duration::from_secs(30)).await;
    if let Some(w) = writer {
        w.abort();
    }
    let output = output_res.map_err(|e| match e {
        RunError::TimedOut => "SSH setup timed out (30s)".to_string(),
        RunError::Spawn(e) | RunError::Io(e) => format!("Failed to spawn SSH setup: {}", e),
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // Ignore "Connection to ... closed" messages (normal for batch SSH)
        if !stderr.trim().is_empty() && !stderr.contains("Connection to") {
            log::warn!("SSH setup stderr: {}", stderr);
        }
        // Still consider it a success if exit code is 0 or if the commands ran
        // Some SSH servers return non-zero even when commands succeed
        if output.status.code() != Some(0) && output.status.code() != Some(255) {
            return Err(format!("SSH setup failed (exit {}): {}",
                output.status.code().unwrap_or(-1), stderr.trim()));
        }
    } else {
        // A merge that left a remote file alone says why on stderr ("maiterm: …") and the
        // script still exits 0: keep that in the log, or a skipped host leaves no trace.
        for line in String::from_utf8_lossy(&output.stderr).lines().filter(|l| l.starts_with("maiterm:")) {
            log::warn!("SSH setup on {}: {}", ssh_args, line);
        }
    }

    log::info!("SSH setup completed for {}", ssh_args);
    Ok(output.status.success())
}

/// `ssh_run_setup`'s argv: a fully independent connection (never the user's ControlMaster —
/// see start_ssh_tunnel: sharing it lets the bridge poison the user's own `ssh <host>`), batch
/// mode so a host with no usable auth fails fast, a connect bound well inside the 30 s run
/// deadline, no terminal; then the tab's connect args and `sh -s` (the script travels on stdin so
/// remote zsh/fish/csh login shells never re-parse POSIX setup syntax or trip zsh `NOMATCH`).
fn setup_argv(ssh_args: &str) -> Vec<String> {
    ssh_argv(independent_ssh_args_with(15), ssh_args, ["sh -s"])
}

/// Does this host take an ssh connection right now?
///
/// The gate in front of an unattended reconnect: after a drop nothing is typed into a tab
/// until this says yes, so an outage leaves the tabs at their prompts instead of with an ssh
/// hanging in each. Its own connection, like the setup one above — never the user's
/// ControlMaster socket.
///
/// "Yes" is ssh logging in and running `true`. An exit of 255 is ssh's own failure: no route,
/// a timeout, or a host that wants a password — and a host that wants a password is not one
/// to reconnect to unattended either.
#[tauri::command]
pub async fn probe_ssh_host(ssh_args: String) -> bool {
    let cmd_args = probe_argv(&ssh_args);
    let Ok(child) = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&cmd_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return false;
    };
    match crate::util::proc::wait_output_timeout(child, std::time::Duration::from_secs(25)).await {
        Ok(out) => matches!(out.status.code(), Some(code) if code != 255),
        Err(_) => false,
    }
}

enum ForwardOutcome {
    /// The remote is listening on this port.
    Ready(u16),
    /// Something else already holds the port we asked for.
    PortTaken,
}

/// Classify one line of `ssh -v` output. `requested` is the port we asked to bind, or
/// `None` when we left the choice to the remote.
fn classify_forward_line(line: &str, requested: Option<u16>) -> Option<ForwardOutcome> {
    // The remote chose for us (`-R 0:`): "Allocated port NNNNN for remote forward to ...".
    if let Some(port) = line
        .strip_prefix("Allocated port ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|s| s.parse::<u16>().ok())
    {
        return Some(ForwardOutcome::Ready(port));
    }
    // We named the port, so nothing is allocated back to us. Observed against OpenSSH on
    // a real host, a taken port produces BOTH of these, the debug line first:
    //   debug1: remote forward failure for: listen 28123, connect 127.0.0.1:11420
    //   Error: remote port forwarding failed for listen port 28123
    // and a free one produces:
    //   debug1: remote forward success for: listen 28123, connect 127.0.0.1:11420
    // The "Error:"/"Warning:" prefix varies by version, so match on the phrase alone.
    if let Some(port) = requested {
        if line.contains("remote forward success for: listen") {
            return Some(ForwardOutcome::Ready(port));
        }
        if line.contains("remote port forwarding failed")
            || line.contains("remote forward failure for: listen")
        {
            return Some(ForwardOutcome::PortTaken);
        }
    }
    None
}

/// A running tunnel's output, read for as long as it lives: the only place ssh says why it ended
/// ("poll: Invalid argument", past the 1,024 descriptors macOS's ssh can hold).
struct LastWords(tokio::task::JoinHandle<Vec<String>>);

impl LastWords {
    const KEPT: usize = 5;

    fn listen<R>(mut stderr: tokio::io::Lines<R>) -> Self
    where
        R: tokio::io::AsyncBufRead + Unpin + Send + 'static,
    {
        Self(tokio::spawn(async move {
            let mut kept = std::collections::VecDeque::new();
            while let Ok(Some(line)) = stderr.next_line().await {
                let line = line.trim();
                // `-v` narrates every connection the tunnel carries.
                if line.is_empty() || line.starts_with("debug") || line.starts_with("Transferred:") || line.starts_with("Bytes per second:") {
                    continue;
                }
                kept.push_back(line.chars().take(300).collect::<String>());
                if kept.len() > Self::KEPT {
                    kept.pop_front();
                }
            }
            kept.into()
        }))
    }

    /// What it said last. ssh has exited, so its output ends; the deadline is for a pipe some
    /// child of it still holds.
    async fn collect(self) -> Vec<String> {
        match tokio::time::timeout(std::time::Duration::from_secs(5), self.0).await {
            Ok(Ok(lines)) => lines,
            _ => Vec::new(),
        }
    }
}

/// Wait for the reverse forwarding to be reported. Reads both stdout and stderr
/// concurrently — direct connections report on stderr, but ControlMaster-multiplexed
/// connections use stdout. Times out after 15 seconds.
async fn await_forward_result(
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    requested: Option<u16>,
) -> Result<(ForwardOutcome, LastWords), String> {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut stderr_lines = BufReader::new(stderr).lines();

    let try_parse_port = |line: &str| classify_forward_line(line, requested);

    let timeout = tokio::time::Duration::from_secs(15);
    let outcome = match tokio::time::timeout(timeout, async {
        let mut stdout_done = false;
        let mut stderr_done = false;
        loop {
            if stdout_done && stderr_done {
                return Err("SSH process exited without allocating a port".to_string());
            }
            tokio::select! {
                result = stdout_lines.next_line(), if !stdout_done => {
                    match result {
                        Ok(Some(line)) => {
                            log::debug!("SSH tunnel stdout: {}", line);
                            if let Some(outcome) = try_parse_port(&line) {
                                return Ok(outcome);
                            }
                        }
                        Ok(None) => { stdout_done = true; }
                        Err(e) => return Err(format!("Reading stdout: {}", e)),
                    }
                }
                result = stderr_lines.next_line(), if !stderr_done => {
                    match result {
                        Ok(Some(line)) => {
                            log::debug!("SSH tunnel stderr: {}", line);
                            if let Some(outcome) = try_parse_port(&line) {
                                return Ok(outcome);
                            }
                        }
                        Ok(None) => { stderr_done = true; }
                        Err(e) => return Err(format!("Reading stderr: {}", e)),
                    }
                }
            }
        }
    }).await {
        Ok(result) => result,
        Err(_) => Err("Timeout waiting for SSH tunnel port allocation (15s)".to_string()),
    }?;
    Ok((outcome, LastWords::listen(stderr_lines)))
}

/// Check if a tunnel process is alive (used by diagnostics).
pub fn is_tunnel_alive(pid: u32) -> bool {
    is_process_alive(pid)
}

#[cfg(unix)]
fn is_process_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    use std::process::Command;
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid), "/NH"])
        .output()
        .map(|o| !String::from_utf8_lossy(&o.stdout).contains("No tasks"))
        .unwrap_or(false)
}

#[cfg(unix)]
fn kill_process(pid: u32) {
    unsafe { libc::kill(pid as i32, libc::SIGTERM); }
}

#[cfg(windows)]
fn kill_process(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn simultaneous_spellings_share_one_master_and_survive_a_late_exit() {
        let state = Arc::new(AppState::new());
        let starts = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for n in 0..60 {
            let state = state.clone();
            let starts = starts.clone();
            tasks.push(tokio::spawn(async move {
                let args = ["-x -C user@fixture", "user@fixture", "-txC user@fixture"][n % 3];
                let key = bridge_key(args);
                let tab = n.to_string();
                start_or_join(&state, &key, args, &tab, || async {
                    starts.fetch_add(1, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    state.ssh_tunnels.write().insert(key.clone(), crate::state::app_state::SshTunnel {
                        pid: std::process::id(), remote_port: 28711, ssh_args: args.into(),
                        host_key: key.clone(), tab_ids: Default::default(),
                    });
                    Ok(join_tunnel(&state, &key, &tab, false).unwrap())
                }).await.unwrap().remote_port
            }));
        }
        for task in tasks {
            assert_eq!(task.await.unwrap(), 28711);
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert!(take_exited(&state, "user@fixture", std::process::id() + 1).is_none());
        let live = take_exited(&state, "user@fixture", std::process::id()).unwrap();
        assert_eq!(live.tab_ids.len(), 60);
    }

    #[test]
    fn tunnels_that_die_young_wait_longer_each_time() {
        let secs = |s| std::time::Duration::from_secs(s);
        let key = "flap@fixture";
        assert_eq!(flap_wait(key), None);
        let waits: Vec<_> = (0..7).map(|_| note_tunnel_lifetime(key, secs(3)).unwrap().as_secs()).collect();
        assert_eq!(waits, [3, 8, 20, 40, 60, 60, 60]);
        assert!(flap_wait(key).unwrap() > secs(50));
        assert_eq!(flap_wait("other@fixture"), None);
        // One that settled ends the count.
        assert_eq!(note_tunnel_lifetime(key, secs(61)), None);
        assert_eq!(flap_wait(key), None);
        assert_eq!(note_tunnel_lifetime(key, secs(3)), Some(secs(3)));
    }

    #[tokio::test]
    async fn a_burst_after_an_early_death_waits_and_shares_one_login() {
        let state = Arc::new(AppState::new());
        let key = "young@fixture";
        let started = std::time::Instant::now();
        flapping().lock().insert(key.into(), Flapping { in_a_row: 1, until: started + std::time::Duration::from_millis(300) });
        let starts = Arc::new(AtomicUsize::new(0));
        let tasks: Vec<_> = (0..20).map(|n| {
            let (state, starts) = (state.clone(), starts.clone());
            tokio::spawn(async move {
                let tab = n.to_string();
                start_or_join(&state, key, key, &tab, || async {
                    assert!(started.elapsed() >= std::time::Duration::from_millis(300));
                    starts.fetch_add(1, Ordering::SeqCst);
                    install_tunnel(&state, key, key.into(), tab.clone(), std::process::id(), 28711);
                    Ok(join_tunnel(&state, key, &tab, false).unwrap())
                }).await.unwrap();
            })
        }).collect();
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(state.ssh_bridged_tabs.read().len(), 20);
        // A drop takes the tunnel, and not the knowledge of whose agents came over it.
        take_exited(&state, key, std::process::id()).unwrap();
        assert_eq!(state.ssh_bridged_tabs.read().len(), 20);
    }

    #[tokio::test]
    async fn what_ssh_said_last_is_kept() {
        use tokio::io::AsyncBufReadExt;
        let said = "debug1: channel 7: new\r\npoll: Invalid argument\n\nTransferred: sent 1, received 2 bytes, in 3 seconds\ndebug1: Exit status -1\n";
        let words = LastWords::listen(tokio::io::BufReader::new(said.as_bytes()).lines());
        assert_eq!(words.collect().await, ["poll: Invalid argument"]);
        let many: String = (0..9).map(|n| format!("line {n}\n")).collect();
        let words = LastWords::listen(tokio::io::BufReader::new(std::io::Cursor::new(many)).lines());
        assert_eq!(words.collect().await, ["line 4", "line 5", "line 6", "line 7", "line 8"]);
    }

    #[test]
    fn port_move_rejoins_inherited_tabs_only() {
        let state = AppState::new();
        let key = "user@fixture";
        let install = |tab: &str, pid, port| install_tunnel(&state, key, key.into(), tab.into(), pid, port);
        assert!(install("first", 1, 28711).is_empty());
        assert!(install("second", 1, 28711).is_empty());
        assert_eq!(install("second", 2, 28712), ["first"]);
        assert!(take_exited(&state, key, 1).is_none());
        assert!(install("first", 3, 28712).is_empty());
        assert_eq!(take_exited(&state, key, 3).unwrap().tab_ids.len(), 2);
    }

    #[tokio::test]
    async fn a_failed_walk_is_shared_only_until_the_next_retry() {
        let state = AppState::new();
        let starts = AtomicUsize::new(0);
        let key = "fail@fixture";
        let fail = || async {
            starts.fetch_add(1, Ordering::SeqCst);
            Err("no route".to_string())
        };
        for _ in 0..10 {
            assert!(start_or_join(&state, key, key, "tab", fail).await.is_err());
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        *route_gate(&state, key).await = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
        assert!(start_or_join(&state, key, key, "tab", fail).await.is_err());
        assert_eq!(starts.load(Ordering::SeqCst), 2);
        assert_eq!((0..6).map(recovery_delay).collect::<Vec<_>>(), [20, 40, 80, 160, 300, 300]);
    }

    #[test]
    fn target_survives_clustered_options_before_and_after_normalization() {
        for flags in ["-vp2222", "-vp 2222", "-Ben0", "-Pwork", "-i/tmp/keyp", "-o 'Port=22'", "--"] {
            for dest in ["alice@one", "alice@two"] {
                let raw = format!("{flags} {dest}");
                for args in [raw.clone(), bridge_key(&raw)] {
                    assert_eq!(port_book_key(&args), dest, "{args}");
                    assert_eq!(ssh_command_target(&format!("ssh {args}")), dest, "{args}");
                }
            }
        }
    }

    #[test]
    fn bridge_identity_keeps_routes_and_opaque_option_values_distinct() {
        assert_eq!(bridge_key("-xCp2222 -i 'my key' user@host"), "-p 2222 -i 'my key' user@host");
        assert_eq!(bridge_key("-i -C -x user@host"), "-i -C user@host");
        for other in ["root@host", "-p 2222 user@host", "-J jump user@host", "-i key user@host",
            "-F config user@host", "-o HostName=other user@host", "-l root user@host", "-4 user@host"] {
            assert_ne!(bridge_key(other), "user@host");
            assert_eq!(bridge_key(&bridge_key(other)), bridge_key(other));
        }
        assert_ne!(bridge_key("-i a -i b user@host"), bridge_key("-i b -i a user@host"));
    }

    /// 60 tabs on one login connecting at once: one run, the rest join it; a later tab skips
    /// it; after the tunnel drops, the next connect runs it once more.
    #[tokio::test]
    async fn identical_setup_runs_once_per_connection() {
        let host = "-x -C dedupe-test@example";
        let key = (host_key_of(host), "claude".to_string());
        let hash = script_hash("script");
        let runs = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Notify::new());
        let mut joins = Vec::new();
        for _ in 0..60 {
            let (runs, gate, key) = (runs.clone(), gate.clone(), key.clone());
            joins.push(tokio::spawn(async move {
                once_per_connection_run(key, hash, || async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    gate.notified().await;
                    Ok(true)
                })
                .await
            }));
        }
        // Wait until the one run has started, then let it finish.
        while runs.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        gate.notify_one();
        for j in joins {
            assert_eq!(j.await.unwrap(), Ok(true));
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        let run = |hash: u64| {
            let (r, key) = (runs.clone(), key.clone());
            async move {
                once_per_connection_run(key, hash, || async move { r.fetch_add(1, Ordering::SeqCst); Ok(true) })
                    .await
                    .unwrap();
            }
        };
        run(hash).await;
        assert_eq!(runs.load(Ordering::SeqCst), 1, "a later tab skips a clean run");

        forget_setup_runs(host);
        run(hash).await;
        assert_eq!(runs.load(Ordering::SeqCst), 2, "a reconnect sets the host up again");

        // A preference flipped and back (or a sole tab's ~/.aiterm variant in between): the
        // other script rewrote the same files, so returning to the first runs it again.
        run(script_hash("other")).await;
        run(hash).await;
        assert_eq!(runs.load(Ordering::SeqCst), 4, "going back to an earlier script runs it");
        run(hash).await;
        assert_eq!(runs.load(Ordering::SeqCst), 4);

        // Another kind on the same login is its own record.
        let r = runs.clone();
        once_per_connection_run((host_key_of(host), "codex".into()), hash, || async move {
            r.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })
        .await
        .unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 5);
    }

    #[tokio::test]
    async fn codex_replay_repairs_a_port_written_under_another_ssh_spelling() {
        let runs = AtomicUsize::new(0);
        for (host, port) in [
            ("-x -C codex-replay@example", 28636),
            ("codex-replay@example", 28637),
            ("-x -C codex-replay@example", 28636),
            ("-x -C codex-replay@example", 28636),
        ] {
            let script = build_codex_setup_script(port, "test".into(), "tab".into(), true);
            once_per_connection_run((host.into(), "codex".into()), script_hash(&script), || async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }).await.unwrap();
        }
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        forget_setup_runs("-x -C codex-replay@example");
    }

    /// A run ssh itself failed (exit 255) or that errored is not recorded: the next tab retries.
    #[tokio::test]
    async fn failed_setup_is_retried() {
        let key = (host_key_of("ssh fail-test@example"), "claude".to_string());
        let runs = Arc::new(AtomicUsize::new(0));
        for outcome in [Ok(false), Err("boom".to_string()), Ok(true), Ok(true)] {
            let r = runs.clone();
            let _ = once_per_connection_run(key.clone(), script_hash("s"), || async move {
                r.fetch_add(1, Ordering::SeqCst);
                outcome
            })
            .await;
        }
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn host_permits_cap_concurrent_connections_per_login() {
        let host = "-x -C permit-test@example";
        let mut held = Vec::new();
        for _ in 0..HOST_SSH_CONCURRENCY {
            held.push(host_permit(host).await);
        }
        // The login is full (the same login spelled with `ssh `): none left to take.
        let sem = HOST_PERMITS.lock().get(&host_key_of("ssh -x -C permit-test@example")).cloned().unwrap();
        assert_eq!(sem.available_permits(), 0);
        // Another login is unaffected.
        drop(host_permit("other@example").await);
        held.pop();
        assert_eq!(sem.available_permits(), 1);
    }
    use std::io::Write;
    use std::process::{Command, Stdio};

    /// `needle` appears in `hay` as consecutive args.
    fn has_run(hay: &[String], needle: &[&str]) -> bool {
        hay.windows(needle.len()).any(|w| w.iter().map(String::as_str).eq(needle.iter().copied()))
    }

    /// A user's tty switch is kept in the command they retype, but never reaches maiTerm's own
    /// ssh: those pass `-T`, ssh reads options left to right, and a later `-t` would ask for a
    /// tty (`-t -t` forces one) on `cat > path` or `sh -s`. Checked against ssh itself (`-G`
    /// prints the options it resolved, without connecting).
    #[test]
    fn a_users_tty_switch_never_reaches_maiterms_own_ssh() {
        // A tty switch anywhere in a cluster, up to the flag that takes the rest as its argument.
        let is_tty = |a: &String| {
            a.len() > 1 && a.starts_with('-') && !a.starts_with("--") && {
                let flags = &a[1..];
                let head = flags.find(|c| crate::watch::SSH_ARG_FLAGS.contains(c)).map_or(flags, |j| &flags[..j]);
                head.contains('t')
            }
        };
        for (args, own) in [
            ("-t -t nova", None),
            ("-t nova", None),
            ("-tt nova", None),
            ("-x -t -p 22 nova", None),
            ("-xtt nova", Some("-x")),
            ("-Att nova", Some("-A")),
            ("-tp22 nova", Some("-p22")),
        ] {
            let built = [
                ("ssh_argv", ssh_argv(independent_ssh_args(), args, ["true"])),
                ("mux_argv", mux_argv("nova", args, "sh -s")),
            ];
            for (who, argv) in &built {
                assert!(!argv.iter().any(is_tty), "{who} {args}: {argv:?}");
                assert!(own.is_none_or(|o| argv.iter().any(|a| a == o)), "{who} {args} keeps {own:?}: {argv:?}");
                assert!(argv.iter().any(|a| a == "-T"), "{who} {args}: {argv:?}");
                assert!(argv.iter().any(|a| a == "nova"), "{who} {args}: {argv:?}");
                let Ok(out) = Command::new("ssh").arg("-G").arg("-F").arg("/dev/null").args(argv).stdin(Stdio::null()).output() else {
                    continue;
                };
                if out.status.success() {
                    let config = String::from_utf8_lossy(&out.stdout);
                    assert!(config.lines().any(|l| l == "requesttty false"), "{who} {args}: {config}");
                }
            }
        }
        // Only options: an option's argument and the remote command are the user's, and a `t`
        // that is an argument (`-Et` logs to the file `t`) is not a tty switch.
        let argv = ssh_argv(Vec::new(), "-o 'X=-t' -t -Et nova tmux attach -t main", std::iter::empty::<String>());
        assert_eq!(argv, ["-o", "X=-t", "-Et", "nova", "tmux", "attach", "-t", "main"]);
        // The Files helper's own filter reads clusters the same way.
        assert_eq!(crate::filetree::remote::proto::clean_connect_args("-xtt -tp22 nova"), ["-x", "-p22", "nova"]);
    }

    /// A tab's ssh with words a whitespace split mangles, from its argv to the argv of every ssh
    /// maiTerm makes from it. The ssh is stood in for by a shell whose `$0` and args are exactly
    /// an ssh's argv, waiting on its stdin, so its argv is read live and nothing connects.
    #[cfg(unix)]
    #[test]
    fn hard_words_survive_from_argv_capture_to_every_ssh_maiterm_builds() {
        use crate::util::{proc_argv, ssh_words};
        let shell = if std::path::Path::new("/bin/bash").exists() { "/bin/bash" } else { "/bin/sh" };
        let remote = "export MAITERM_TAB_ID=t MAITERM_AUTH=secret; cd '/srv/a b' && exec $SHELL -l";
        for hard in ssh_words::HARD_WORDS.iter().copied().filter(|w| !w.is_empty()) {
            let cert = format!("CertificateFile={hard}");
            let ssh: Vec<&str> = vec!["ssh", "-t", "-o", "ControlMaster=no", "-i", hard, "-o", &cert, "ews@nova", remote];
            let mut child = Command::new(shell)
                .args(["-c", "read _"])
                .args(&ssh)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .expect("spawn the stand-in");
            let argv = proc_argv::argv(child.id());
            let _ = child.stdin.take().map(|mut s| s.write_all(b"\n"));
            let _ = child.wait();
            let argv = argv.expect("argv of our own child");
            assert_eq!(&argv[3..], ssh.as_slice(), "capture keeps every word");

            // What `get_pty_foreground` hands the frontend, and what a tunnel may be keyed by.
            let captured = ssh_words::join(&argv[3..]);
            let args_only = ssh_words::join(&argv[4..]);
            let connect = crate::watch::connect_args(&args_only);
            assert_eq!(
                ssh_words::split(&connect),
                ["-o", "ControlMaster=no", "-i", hard, "-o", cert.as_str(), "ews@nova"],
                "{hard:?}: {connect}"
            );
            let clean = crate::util::ssh_target::without_control_master(&connect);
            assert_eq!(crate::filetree::place::host_of_command(&captured).as_deref(), Some(clean.as_str()));
            // The port book and the §6 account lookup key the host, not a piece of the key path.
            assert_eq!(port_book_key(&clean), "ews@nova", "{hard:?}");
            assert_eq!(port_book_key(&format!("ssh {clean}").trim_start_matches("ssh ")), "ews@nova");

            let want: [&str; 2] = ["-i", hard];
            let wcert: [&str; 2] = ["-o", &cert];
            let every: Vec<(&str, Vec<String>)> = vec![
                // `build_tunnel_args` ends with this same `ssh_argv`; it isn't called here
                // because it prepares a real socket folder under the home directory.
                ("tunnel tail", ssh_argv(vec!["-N".into()], &clean, std::iter::empty::<String>())),
                ("probe", probe_argv(&clean)),
                ("setup", setup_argv(&clean)),
                ("capture", ssh_argv(independent_ssh_args(), &clean, ["true"])),
                ("mux", mux_argv(&clean, &clean, "sh -s")),
                ("files helper", crate::filetree::remote::proto::ssh_args(&clean, &clean, "true")),
            ];
            for (who, built) in &every {
                assert!(has_run(built, &want) && has_run(built, &wcert), "{who} {hard:?}: {built:?}");
                assert!(built.iter().any(|a| a == "ews@nova"), "{who}: {built:?}");
                assert!(!built.iter().any(|a| a.contains("MAITERM_AUTH")), "{who} carries no remote command");
            }
            // The editor's scp/ssh, read straight from the captured line.
            let t = crate::util::ssh_target::SshTarget::parse(&captured).unwrap();
            assert_eq!(t.dest, "ews@nova");
            let idf = format!("IdentityFile={hard}");
            let opts: Vec<String> = t.ssh(5).get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            assert!(has_run(&opts, &["-o", &idf]) && has_run(&opts, &wcert), "{hard:?}: {opts:?}");
        }
    }

    /// Naming the port changes what ssh says on success: there is no "Allocated port"
    /// line to read, because nothing was allocated back to us. Reading the wrong line
    /// would hang every tunnel until the 15s timeout.
    #[test]
    fn a_named_port_is_confirmed_by_the_forward_success_line() {
        let line = "debug1: remote forward success for: listen 28123, connect 127.0.0.1:11420";
        assert!(matches!(
            classify_forward_line(line, Some(28123)),
            Some(ForwardOutcome::Ready(28123))
        ));
        // Same line means nothing when we did not name a port — the dynamic path is
        // still waiting for its allocation.
        assert!(classify_forward_line(line, None).is_none());
    }

    /// Both lines a real collision produces (captured against a live host), plus the
    /// older "Warning:" phrasing. Missing the verdict costs 15s of timeout per candidate.
    #[test]
    fn a_taken_port_is_a_retry_not_a_failure() {
        for line in [
            "debug1: remote forward failure for: listen 28123, connect 127.0.0.1:11420",
            "Error: remote port forwarding failed for listen port 28123",
            "Warning: remote port forwarding failed for listen port 28123",
        ] {
            assert!(
                matches!(
                    classify_forward_line(line, Some(28123)),
                    Some(ForwardOutcome::PortTaken)
                ),
                "not read as a collision: {line}"
            );
        }
    }

    #[test]
    fn the_remote_chosen_port_is_still_read_from_the_allocation_line() {
        let line = "Allocated port 45015 for remote forward to 127.0.0.1:11420";
        assert!(matches!(
            classify_forward_line(line, None),
            Some(ForwardOutcome::Ready(45015))
        ));
    }

    /// The startup sweep kills by command line, so its match has to be exact about two
    /// things: dev and prod run at the same time by design and must never kill each other's
    /// tunnels, and the muxed clients sharing the socket (transcript fetches, scp) are not
    /// tunnels at all.
    #[test]
    fn the_orphan_sweep_matches_only_our_own_tunnels() {
        let prod = "ControlPath=/Users/d/.maiterm/cm/";
        let tunnel = "ssh -N -v -o ControlMaster=yes -o ControlPath=/Users/d/.maiterm/cm/ews@nova.sock -R 28616:127.0.0.1:30375 -x -C ews@nova";
        assert!(is_orphaned_tunnel(tunnel, 1, prod));

        // The dev sibling's tunnel, which prod must leave strictly alone.
        let dev_tunnel = tunnel.replace("/cm/", "/cm-dev/");
        assert!(!is_orphaned_tunnel(&dev_tunnel, 1, prod));
        assert!(is_orphaned_tunnel(&dev_tunnel, 1, "ControlPath=/Users/d/.maiterm/cm-dev/"));

        // A muxed client over the same socket — no forwarding, not ours to kill.
        let mux = "ssh -o ControlMaster=no -o ControlPath=/Users/d/.maiterm/cm/ews@nova.sock -o BatchMode=yes -T ews@nova tail -c +1 /home/ews/.claude/x.jsonl";
        assert!(!is_orphaned_tunnel(mux, 1, prod));
    }

    /// The sweep runs at startup and kills by pattern, so its safety cannot rest on "no other
    /// instance of my flavour is running" — nothing enforces that, and on Linux a second
    /// launch is just a second process. A tunnel owned by a LIVE maiTerm is that process's
    /// child; only a reparented one is genuinely abandoned.
    #[test]
    fn a_live_instances_tunnel_is_not_an_orphan() {
        let prod = "ControlPath=/Users/d/.maiterm/cm/";
        let tunnel = "ssh -N -v -o ControlMaster=yes -o ControlPath=/Users/d/.maiterm/cm/ews@nova.sock -R 28616:127.0.0.1:30375 -x -C ews@nova";
        assert!(is_orphaned_tunnel(tunnel, 1, prod), "reparented: ours to clean up");
        assert!(!is_orphaned_tunnel(tunnel, 80701, prod), "still owned by a running maiTerm");
    }

    /// Verbatim `ps -eo pid=,ppid=,command=` output, captured on macOS 25.5. The padding is
    /// the whole point: both numeric columns are right-aligned in a five-wide field, so a
    /// three-digit pid carries two leading spaces and a ppid of 1 carries four. The last two
    /// rows are real maiTerm tunnels (pid/ppid both five digits, ppid = the live app), edited
    /// only to shorten the ControlPath.
    // No `\`-continuation after the opening quote: it strips the leading whitespace of the
    // line that follows, which would eat the launchd row's own padding — in a fixture whose
    // entire purpose is that padding.
    const REAL_PS_OUTPUT: &str = "    1     0 /sbin/launchd
  134     1 /Applications/Copy 'Em Helper.app/Contents/MacOS/Copy 'Em Helper
  612     1 /usr/libexec/logd
  142 39047 /Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper
33251 32792 ssh -N -v -o ControlMaster=yes -o ControlPersist=no -o ControlPath=/Users/d/.maiterm/cm/-x_-C_root@nova2.sock -R 28701:127.0.0.1:13075 -x -C root@nova2
35452     1 ssh -N -v -o ControlMaster=yes -o ControlPersist=no -o ControlPath=/Users/d/.maiterm/cm/-x_-C_ews@nova.sock -R 28617:127.0.0.1:13075 -x -C ews@nova";

    /// A reconnect that walks off its port strands every agent already running on the host —
    /// they hold the old `MAITERM_PORT` in their process environment and cannot be told the
    /// new one. So the reclaim case must re-ask for the SAME port across the backoff before
    /// any other port is tried, while a first connect must still fail fast.
    #[test]
    fn a_reconnect_re_asks_for_the_port_it_lost_before_walking() {
        let plan = port_attempt_plan(28623, Some(28623));

        let reclaim: Vec<_> = plan
            .iter()
            .take_while(|(port, _)| *port == Some(28623))
            .collect();
        assert_eq!(
            reclaim.len(),
            1 + RECLAIM_BACKOFF_SECS.len(),
            "one immediate attempt then one per backoff step, all on the lost port: {plan:?}"
        );
        assert_eq!(
            reclaim.iter().map(|(_, w)| *w).collect::<Vec<_>>(),
            {
                let mut w = vec![0];
                w.extend_from_slice(RECLAIM_BACKOFF_SECS);
                w
            },
            "the first attempt is immediate; the retries wait for the remote sshd to reap"
        );

        // Only then does it walk, and it still ends at `-R 0:` so a run of collisions can
        // never be the reason the tunnel fails to come up.
        assert_eq!(
            plan[reclaim.len()..]
                .iter()
                .map(|(p, _)| *p)
                .collect::<Vec<_>>(),
            vec![Some(28624), Some(28625), Some(28626), None],
            "the walk is unchanged, just deferred: {plan:?}"
        );
        assert!(
            plan[reclaim.len()..].iter().all(|(_, w)| *w == 0),
            "only the reclaim attempts wait — the walk stays fail-fast"
        );

        // A first connect (or one with no tabs to strand) keeps the original behaviour.
        let cold = port_attempt_plan(28623, None);
        assert_eq!(
            cold.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            vec![Some(28623), Some(28624), Some(28625), Some(28626), None],
            "nothing is riding on the port yet, so there is nothing to wait for"
        );
        assert!(cold.iter().all(|(_, w)| *w == 0), "and it never sleeps");

        // When the book has moved on (another ssh-arg spelling for the same user@host took a
        // newer port), the agents are still pinned to the port we LOST, so that is what gets
        // fought for — and the walk still offers its four distinct candidates plus `-R 0:`.
        let diverged = port_attempt_plan(28700, Some(28623));
        assert_eq!(
            diverged.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            vec![
                Some(28623),
                Some(28623),
                Some(28623),
                Some(28623),
                Some(28700),
                Some(28701),
                Some(28702),
                Some(28703),
                None
            ],
            "reclaim the stranded agents' port first, then walk from the book's: {diverged:?}"
        );
    }

    #[test]
    fn the_remote_holder_is_read_from_real_ps_output() {
        // As nova printed it over the tunnel's socket.
        let h = parse_remote_holder(28632, "864560\nThu Nov 12 16:14:35 2026\n").expect("holder");
        assert_eq!((h.port, h.pid), (28632, 864560));
        assert_eq!(h.started, "Thu Nov 12 16:14:35 2026");
        // A single-digit day is padded with a second space by ps; the script squeezes it too.
        let h = parse_remote_holder(1, "77\nMon Nov  2 09:00:00 2026\n").expect("holder");
        assert_eq!(h.started, "Mon Nov 2 09:00:00 2026");
        // No start time (a ps without lstart), or anything that is not one, is not a holder:
        // the start time is typed back into a remote command.
        assert!(parse_remote_holder(1, "864560\n").is_none());
        assert!(parse_remote_holder(1, "864560\n'; rm -rf ~ #\n").is_none());
        assert!(parse_remote_holder(1, "ps: unknown option\n").is_none());
    }

    #[test]
    fn the_eviction_script_is_valid_shell_and_names_only_its_holder() {
        let holder = RemoteHolder { port: 28630, pid: 4242, started: "Thu Nov 12 16:14:35 2026".into() };
        let script = evict_script(&holder);
        assert!(script.contains("kill 4242 "));
        assert!(script.contains("http://127.0.0.1:28630/"));
        let (ok, err) = pipe_ok("sh", &["-n"], &script);
        assert!(ok, "not valid sh: {err}");
    }

    /// Only an answer settles the eviction for this connect. A check whose own connection died
    /// (no output, or output cut short) leaves the next reclaim attempt free to check again.
    #[test]
    fn an_eviction_check_that_never_answered_is_not_a_verdict() {
        assert_eq!(Eviction::from_verdict("evicted"), Eviction::Freed);
        for settled in ["live", "gone", "denied"] {
            assert_eq!(Eviction::from_verdict(settled), Eviction::Settled, "{settled}");
        }
        for silent in ["", "evic", "ssh: connect to host nova port 22: Operation timed out"] {
            assert_eq!(Eviction::from_verdict(silent), Eviction::NoAnswer, "{silent:?}");
        }
        // Healthy: a connect, two ps, a curl capped at 3 s and a 1 s pause fit the budget,
        // and a stalled check ends early enough for a second inside an MCP client's ~30 s.
        assert!(EVICT_BUDGET_SECS >= u64::from(EVICT_CONNECT_SECS) + 3 + 1 + 1);
        assert!(EVICT_BUDGET_SECS * 2 + 2 < 30);
    }

    #[test]
    fn a_port_we_moved_off_stays_owed_until_we_are_back_on_it() {
        let host = "test-owed@host";
        owe_port(host, 28630);
        owe_port(host, 28631);
        owe_port(host, 28630); // the same port lost twice is owed once
        assert_eq!(owed_besides(host, 28632), vec![28631, 28630]);
        // Back on 28631: it is the tunnel's own port now, not a debt.
        assert_eq!(owed_besides(host, 28631), vec![28630]);
        for p in 0..10 {
            owe_port(host, 28700 + p);
        }
        assert_eq!(owed_besides(host, 1).len(), MAX_OWED_PORTS);
        owed_ports().lock().remove(host);
    }

    /// The signal the reclaim runs on has to be one that still EXISTS when the reconnect
    /// arrives. The first version read the `ssh_tunnels` entry, which the dying tunnel's own
    /// monitor deletes before emitting the event that triggers the reconnect — so it was
    /// always absent and the whole fix was inert. The breadcrumb is what survives that gap.
    #[test]
    fn the_dropped_tunnel_breadcrumb_survives_the_entry_it_replaces() {
        let host = "-x -C ews@nova-breadcrumb-test";
        assert!(peek_dropped_tunnel(host).is_none(), "nothing dropped yet");

        note_tunnel_dropped(host, 28623, 36);
        let dropped =
            peek_dropped_tunnel(host).expect("the drop is readable after the entry is gone");
        assert_eq!((dropped.remote_port, dropped.tab_count), (28623, 36));

        // The bug this shape exists to prevent: an attempt that FAILS must not consume the
        // reclaim, because the frontend retries and the retry is the one that connects — into
        // the reap window, which is precisely when the reclaim is needed.
        assert!(
            peek_dropped_tunnel(host).is_some(),
            "a failed attempt leaves the breadcrumb for the retry that follows it"
        );

        // It is the tunnel actually coming up that resolves the drop.
        clear_dropped_tunnel(host);
        assert!(peek_dropped_tunnel(host).is_none(), "cleared once a tunnel is established");
    }

    /// A breadcrumb nobody ever came back for must not make an unrelated connect days later
    /// wait, nor let the warning claim tabs were stranded when those tabs are long gone.
    #[test]
    fn a_breadcrumb_no_reconnect_claimed_expires() {
        let host = "-x -C ews@nova-breadcrumb-ttl-test";
        assert!(
            !breadcrumb_live(RECLAIM_BREADCRUMB_TTL + std::time::Duration::from_secs(1)),
            "past the TTL, it is not acted on"
        );

        // Just inside the window is still live — the outage it describes can outlast several
        // frontend backoff rounds, and its agents outlive it by hours.
        assert!(
            breadcrumb_live(RECLAIM_BREADCRUMB_TTL - std::time::Duration::from_secs(60)),
            "a long outage still earns its reclaim"
        );

        // And the peek asks it about the breadcrumb's real age.
        note_tunnel_dropped(host, 28623, 5);
        assert!(peek_dropped_tunnel(host).is_some(), "a fresh breadcrumb is acted on");
        clear_dropped_tunnel(host);
    }

    /// The regression that shipped in v2.1.0: the row parse, not the predicate.
    ///
    /// `splitn(3, char::is_whitespace)` broke on each SINGLE space, so every row with a padded
    /// (i.e. short) ppid lost its middle field to the empty string and was discarded — which
    /// is exactly and only the orphans. The sweep could never kill anything, and said nothing
    /// about it. The old tests passed because they called `is_orphaned_tunnel` with fields
    /// already split by hand, so they never touched the parse. This one feeds real output.
    #[test]
    fn the_sweep_reads_real_ps_output() {
        let (pid, ppid, cmd) = parse_ps_row("  134     1 /usr/libexec/logd").expect("padded row");
        assert_eq!((pid, ppid), (134, 1), "right-aligned columns are one field each");
        assert_eq!(cmd, "/usr/libexec/logd");

        // The command keeps its interior spacing — ` -R ` is matched inside it.
        let (_, _, cmd) = parse_ps_row(REAL_PS_OUTPUT.lines().last().unwrap()).unwrap();
        assert!(cmd.contains(" -R "), "command survives verbatim: {cmd}");

        // Rows that are not three fields, or not numeric, are skipped rather than panicking.
        assert!(parse_ps_row("").is_none());
        assert!(parse_ps_row("12345").is_none());
        assert!(parse_ps_row("  pid  ppid command").is_none());

        let prod = "ControlPath=/Users/d/.maiterm/cm/";
        let found = orphaned_tunnel_pids(REAL_PS_OUTPUT, prod);
        assert_eq!(
            found.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            vec![35452],
            "only the reparented tunnel: not launchd, not logd, not the live app's own tunnel"
        );

        // And the isolation still holds through the real-output path.
        assert!(
            orphaned_tunnel_pids(REAL_PS_OUTPUT, "ControlPath=/Users/d/.maiterm/cm-dev/").is_empty(),
            "a prod dump holds nothing for the dev sweep"
        );
    }

    /// The draw must actually vary. `subsec_nanos()` was the first source used here and is a
    /// trap: macOS's realtime clock is microsecond-granular, so it is always a multiple of
    /// 1000 and `% REMOTE_PORT_SPAN` was always ZERO — every install asked for the base port,
    /// making a collision certain between any two instances instead of unlikely.
    #[test]
    fn the_instance_port_is_not_the_same_on_every_install() {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let drawn: std::collections::HashSet<u16> = (0..500)
            .map(|_| REMOTE_PORT_BASE + rng.gen_range(0..REMOTE_PORT_SPAN))
            .collect();
        assert!(drawn.len() > 100, "draw barely varies: {} distinct in 500", drawn.len());
        assert!(drawn
            .iter()
            .all(|p| (REMOTE_PORT_BASE..REMOTE_PORT_BASE + REMOTE_PORT_SPAN).contains(p)));
    }

    /// Candidates must stay inside the range the preferred port was drawn from — walking
    /// off the end would put us in the remote's ephemeral range, where the kernel's own
    /// outbound connections can take the port out from under us.
    #[test]
    fn candidates_wrap_inside_the_range() {
        let last = REMOTE_PORT_BASE + REMOTE_PORT_SPAN - 1;
        assert_eq!(next_port_candidate(last), REMOTE_PORT_BASE);
        assert_eq!(next_port_candidate(REMOTE_PORT_BASE), REMOTE_PORT_BASE + 1);
        // A port from outside the range (an older file, a hand-edit) still lands inside it.
        let stray = next_port_candidate(45015);
        assert!((REMOTE_PORT_BASE..REMOTE_PORT_BASE + REMOTE_PORT_SPAN).contains(&stray));
    }

    /// Pipe `input` to `program -c <stdin-reader>` and return whether it exited 0.
    fn pipe_ok(program: &str, args: &[&str], input: &str) -> (bool, String) {
        let mut child = match Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            // If the validator binary isn't installed on this machine, don't fail CI.
            Err(_) => return (true, format!("{} not available — skipped", program)),
        };
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    /// Run one embedded python snippet against a throwaway HOME and return
    /// (exit_ok, stderr, contents of ~/.codex/<file> afterwards).
    ///
    /// Compile-checking these is not enough: every C4 defect was in what they DO to a real
    /// file, and both were reproduced by executing the shipped snippet, not by reading it.
    fn run_snippet(src: &str, file: &str, before: Option<&str>, stdin: &str, env: &[(&str, &str)])
        -> (bool, String, Option<String>)
    {
        let home = std::env::temp_dir().join(format!("maiterm-c4-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let codex = home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let target = codex.join(file);
        if let Some(b) = before {
            std::fs::write(&target, b).unwrap();
        }
        let mut cmd = Command::new("python3");
        cmd.args(["-c", src]).env("HOME", &home);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = match cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(_) => return (true, "python3 not available — skipped".into(), before.map(String::from)),
        };
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let after = std::fs::read_to_string(&target).ok();
        let _ = std::fs::remove_dir_all(&home);
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned(), after)
    }

    #[test]
    fn toml_merge_replaces_a_commented_header_instead_of_duplicating_it() {
        // The reproduced C4 defect: the header matched literally, so a trailing comment made
        // the old table survive AND the new block get appended — two declarations of one
        // table, which Codex cannot parse.
        let before = "model = \"gpt-6\"\n\n[mcp_servers.maiterm] # installed by maiTerm\nurl = \"http://127.0.0.1:1/mcp\"\n\n[projects.\"/tmp\"]\ntrust_level = \"trusted\"\n";
        let block = "[mcp_servers.maiterm]\nurl = \"http://127.0.0.1:4242/mcp\"\n";
        let (ok, err, after) = run_snippet(CODEX_TOML_MERGE_PY, "config.toml", Some(before), block,
            &[("__codex_name", "maiterm")]);
        assert!(ok, "merge failed: {err}");
        let Some(after) = after else { return }; // python3 unavailable
        assert_eq!(after.matches("[mcp_servers.maiterm]").count(), 1, "exactly one table:\n{after}");
        assert!(after.contains("4242"), "new port applied:\n{after}");
        assert!(!after.contains("127.0.0.1:1/mcp"), "old entry gone:\n{after}");
        // Unrelated user settings survive.
        assert!(after.contains("model = \"gpt-6\""), "user keys preserved:\n{after}");
        assert!(after.contains("trust_level = \"trusted\""), "user tables preserved:\n{after}");
    }

    #[test]
    fn codex_merge_preserves_bom_and_leaves_stdio_alone() {
        let block = "[mcp_servers.maiterm]\nurl=\"http://127.0.0.1:2/mcp\"\n";
        for body in ["command=\"my-tool\"", "url=\"http://127.0.0.1:1/mcp\""] {
            let before = format!("\u{feff}[mcp_servers.maiterm]\n{body}\n");
            let (ok, err, after) = run_snippet(CODEX_TOML_MERGE_PY, "config.toml", Some(&before),
                                              block, &[("__codex_name", "maiterm")]);
            assert!(ok, "{err}");
            let expected = if body.starts_with("command") { before } else { format!("\u{feff}{block}") };
            assert_eq!(after.unwrap(), expected);
        }
    }

    #[test]
    fn toml_merge_matches_a_quoted_table_key_too() {
        let before = "[mcp_servers.\"maiterm-dev\"]\nurl = \"http://127.0.0.1:1/mcp\"\n";
        let block = "[mcp_servers.maiterm-dev]\nurl = \"http://127.0.0.1:9/mcp\"\n";
        let (ok, err, after) = run_snippet(CODEX_TOML_MERGE_PY, "config.toml", Some(before), block,
            &[("__codex_name", "maiterm-dev")]);
        assert!(ok, "merge failed: {err}");
        let Some(after) = after else { return };
        assert!(!after.contains("127.0.0.1:1/mcp"), "quoted form was replaced:\n{after}");
    }

    #[test]
    fn hooks_merge_refuses_an_unparseable_file_instead_of_replacing_it() {
        // Reproduced C4 defect: `except Exception: cur={}` then a whole-file write, so a
        // malformed hooks.json lost every user hook.
        let before = "{ this is not json";
        let ours = "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"__MAITERM_SHIM__ TOK\"}]}]}}";
        let (ok, err, after) = run_snippet(CODEX_HOOKS_MERGE_PY, "hooks.json", Some(before), ours,
            &[("MAITERM_SHIM", "/home/u/.codex/hooks/agent-hook.sh")]);
        if after.is_none() { return }
        assert!(!ok, "must exit non-zero");
        assert!(err.contains("refusing"), "says why: {err}");
        assert_eq!(after.unwrap(), before, "the file is untouched");
    }

    #[test]
    fn hooks_merge_preserves_user_hooks_and_a_missing_file_is_fine() {
        let before = "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"/usr/bin/mine.sh\"}]}]},\"description\":\"mine\"}";
        let ours = "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"__MAITERM_SHIM__ TOK\"}]}]}}";
        let env = [("MAITERM_SHIM", "/home/u/.codex/hooks/agent-hook.sh")];
        let (ok, err, after) = run_snippet(CODEX_HOOKS_MERGE_PY, "hooks.json", Some(before), ours, &env);
        assert!(ok, "merge failed: {err}");
        let Some(after) = after else { return };
        assert!(after.contains("/usr/bin/mine.sh"), "user hook kept:\n{after}");
        assert!(after.contains("agent-hook.sh"), "ours added:\n{after}");
        assert!(after.contains("\"description\""), "other top-level keys kept:\n{after}");

        // No file at all: start fresh, no refusal.
        let (ok2, err2, after2) = run_snippet(CODEX_HOOKS_MERGE_PY, "hooks.json", None, ours, &env);
        assert!(ok2, "absent file is not an error: {err2}");
        assert!(after2.unwrap().contains("agent-hook.sh"));
    }

    #[test]
    fn hooks_strip_removes_only_ours() {
        let before = "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"/usr/bin/mine.sh\"}]},{\"hooks\":[{\"type\":\"command\",\"command\":\"/h/.codex/hooks/agent-hook.sh TOK\"}]}],\"PreToolUse\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"/h/.codex/hooks/agent-hook.sh TOK\"}]}]},\"description\":\"mine\"}";
        let (ok, err, after) = run_snippet(CODEX_HOOKS_STRIP_PY, "hooks.json", Some(before), "", &[]);
        assert!(ok, "strip failed: {err}");
        let Some(after) = after else { return };
        assert!(after.contains("/usr/bin/mine.sh"), "user hook kept:\n{after}");
        assert!(!after.contains("agent-hook.sh"), "ours gone:\n{after}");
        assert!(!after.contains("PreToolUse"), "emptied event key dropped:\n{after}");
        assert!(after.contains("\"description\""), "other top-level keys kept:\n{after}");

        // An unparseable file is left exactly as it is, same rule as the merge.
        let bad = "{ nope";
        let (_, _, after_bad) = run_snippet(CODEX_HOOKS_STRIP_PY, "hooks.json", Some(bad), "", &[]);
        if let Some(a) = after_bad {
            assert_eq!(a, bad, "unparseable file untouched");
        }
    }

    #[test]
    fn codex_remote_hook_recovers_moved_tunnel_and_checks_fallback_owner() {
        let script = build_codex_setup_script(40123, "test-current".into(), "tab".into(), true);
        let dir = std::env::temp_dir().join(format!("codex-port-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let install = &script[script.find("shim_tmp=$(mktemp").unwrap()..script.find("python3 -I - <<").unwrap()];
        assert!(std::process::Command::new("sh").arg("-c").arg(install)
            .env("shim_abs", dir.join("shim")).env("HOME", &dir).status().unwrap().success());
        let shim = std::fs::read_to_string(dir.join("shim")).unwrap();
        assert!(!shim.contains("test-current"));
        std::fs::write(dir.join("hashlib.py"), "").unwrap();
        let run = |shim: &str, auth: &str, fallback_port: Option<u16>| {
            let mut cmd = std::process::Command::new("bash");
            cmd.current_dir(&dir).env_clear().env("HOME", &dir).env("PATH", std::env::var_os("PATH").unwrap());
            if let Some(port) = fallback_port {
                std::fs::write(dir.join(".aiterm"), format!(
                    "export MAITERM_PORT={port} MAITERM_TAB_ID=tab MAITERM_AUTH={auth}\n"
                )).unwrap();
            } else {
                cmd.env("MAITERM_PORT", "40122").env("MAITERM_TAB_ID", "tab").env("MAITERM_AUTH", auth);
            }
            let out = cmd.arg("-c").arg(format!(
                "curl() {{ printf '{{\"url\":\"%s\"}}' \"${{!#}}\"; }}\nexec <<< '{{\"hook_event_name\":\"SessionStart\"}}'\n{shim}"
            )).output().unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap()
        };
        let identified = !shim.contains("bridge_node=''");
        let expected = if identified { ":40123/hooks" } else { ":40122/hooks" };
        assert!(run(&shim, "test-current", None).contains(expected));
        assert!(run(&shim, "test-other", None).contains(":40122/hooks"));
        let verified = format!("MAITERM_CODEX_ROUTE=40122\nMAITERM_CODEX_INSTALLED_PORT=40123\n{shim}");
        assert!(run(&verified, "test-current", None).contains(":40122/hooks"));
        let reconnected = verified.replace("MAITERM_CODEX_INSTALLED_PORT=40123", "MAITERM_CODEX_INSTALLED_PORT=40122");
        assert!(run(&reconnected, "test-current", None).contains(expected));
        for copy in [shim.as_str(), crate::claude_code::lockfile::AGENT_HOOK_SHIM] {
            let unavailable = format!("MAITERM_CODEX_ROUTE=unavailable\n{copy}");
            assert_eq!(run(&unavailable, "test-current", None), "{}");
            assert_eq!(run(&unavailable, "test-current", Some(40123)), "{}");
        }
        let fallback = run(&shim, "test-current", Some(40123));
        if identified {
            assert!(fallback.contains(":40123/hooks"));
        } else {
            assert_eq!(fallback, "{}");
        }
        assert_eq!(run(&shim, "test-other", Some(40123)), "{}");
        assert_eq!(run(&shim, "test-current", Some(40122)), "{}");
        let other_host = shim.replace("bridge_node='", "bridge_node='00");
        assert!(run(&other_host, "test-current", None).contains(":40122/hooks"));
        assert_eq!(run(&other_host, "test-current", Some(40123)), "{}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_remote_launcher_keeps_each_logins_route_when_setup_is_shared() {
        use axum::{extract::Path, http::HeaderMap, routing::get, Router};
        use std::os::unix::fs::PermissionsExt;
        async fn listen(name: &'static str, auth: &'static str) -> u16 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = Router::new().route("/codex-bridge/{nonce}", get(
                move |Path(nonce): Path<String>, headers: HeaderMap| async move {
                    assert!(!headers.contains_key("x-maiterm-authorization"));
                    assert!(!headers.contains_key("authorization"));
                    crate::claude_code::server::codex_bridge_proof(&nonce, name, auth)
                }
            ));
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            port
        }
        let first = listen("maiterm", "owner-token").await;
        let second = listen("maiterm", "owner-token").await;
        let dev = listen("maiterm-dev", "dev-token").await;
        let dir = std::env::temp_dir().join(format!("codex-route-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join(".codex")).unwrap();
        let cli = dir.join("codex");
        std::fs::write(&cli, r#"#!/bin/sh
if [ "$1" = --help ]; then echo "  --no-daemon"; exit 0; fi
if [ "$1 $2" = "-p second" ] && [ "$PWD" -ef "$HOME" ]; then shift 2; fi
if [ "$2 $3 $4 $5" = "mcp_servers.maiterm-dev.enabled=false mcp get maiterm-validation" ]; then
    echo 'invalid transport in `mcp_servers.maiterm-dev`' >&2
    exit 1
fi
if [ "$1 $2" = "mcp get" ] && [ "$4" = --json ]; then
    config=$(cat "$HOME/$3")
    case "$config" in
        timeout) exec sleep 10 ;;
        error) echo 'config error' >&2; exit 1 ;;
        absent) echo "Error: No MCP server named '$3' found." >&2; exit 1 ;;
        stdio) echo "{\"name\":\"$3\",\"transport\":{\"type\":\"stdio\",\"command\":\"my-tool\"}}" ;;
        conflict*) echo "{\"name\":\"$3\",\"transport\":{\"type\":\"streamable_http\",${config#conflict}}}" ;;
        *) echo "{\"name\":\"$3\",\"transport\":{\"type\":\"streamable_http\",\"http_headers\":{\"x-maiterm-authorization\":\"old-token\"}}}" ;;
    esac
    exit 0
fi
printf '%s\n' "$@"
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let launcher = dir.join(".maiterm/codex/launch.sh");
        let run = |port: u16, auth: &str, args: &[&str]| {
            let out = std::process::Command::new("sh")
                .env_clear().env("HOME", &dir)
                .env("PATH", format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()))
                .env("MAITERM_TAB_ID", "test-tab").env("MAITERM_PORT", port.to_string())
                .env("MAITERM_CODEX_VERIFY", "1").env("MAITERM_AUTH", auth)
                .arg(&launcher).args(args).output().unwrap();
            assert!(out.status.success(), "{:?}", out.stderr);
            String::from_utf8(out.stdout).unwrap()
        };
        let config = dir.join("maiterm-dev");
        std::fs::write(dir.join("maiterm"), "http").unwrap();
        std::fs::write(&config, "http").unwrap();
        let script = build_codex_setup_script(second, "owner-token".into(), "tab".into(), false);
        let install = &script[script.find("mkdir -p ~/.maiterm/codex").unwrap()..script.find("login_tmp=").unwrap()];
        assert!(std::process::Command::new("sh").arg("-c").arg(install)
            .env("HOME", &dir).status().unwrap().success());
        assert!(!std::fs::read_to_string(&launcher).unwrap().contains("owner-token"));
        let own = run(first, "owner-token", &["resume", "two words"]);
        assert!(own.contains(&format!("mcp_servers.maiterm.url=\"http://127.0.0.1:{first}/mcp\"")));
        assert!(own.contains("mcp_servers.maiterm-dev.enabled=false"));
        assert!(own.contains("x-maiterm-authorization=\"MAITERM_AUTH\""));
        assert!(own.contains("x-maiterm-tab=\"MAITERM_TAB_ID\""));
        assert!(!own.contains("owner-token"));
        assert!(!own.contains("old-token"));
        assert!(own.contains("resume\ntwo words\n"));
        let literal = run(first, "owner-token", &["--", "-c fake"]);
        assert!(literal.ends_with("--\n-c fake\n"));
        let other = run(dev, "dev-token", &["--no-daemon", "fork", "id"]);
        assert!(other.contains(&format!("mcp_servers.maiterm-dev.url=\"http://127.0.0.1:{dev}/mcp\"")));
        assert!(other.contains("mcp_servers.maiterm.enabled=false"));
        assert_eq!(other.matches("--no-daemon").count(), 1);
        let moved = run(dev, "owner-token", &[]);
        assert!(moved.contains(&format!(":{second}/mcp")));
        let unavailable = run(dev, "neither-token", &[]);
        assert_eq!(unavailable.matches("enabled=false").count(), 2);
        assert!(!unavailable.contains("MAITERM_AUTH"));
        std::fs::write(&config, "absent").unwrap();
        assert!(run(dev, "dev-token", &[]).contains(&format!(":{dev}/mcp")));
        for field in [
            r#""http_headers":{"x-claude-code-ide-authorization":"other"}"#,
            r#""bearer_token_env_var":"OLD_TOKEN""#,
            r#""env_http_headers":{"Authorization":"OLD_TOKEN"}"#,
            r#""http_headers_helper":{"command":"other"}"#,
        ] {
            std::fs::write(&config, format!("conflict{field}")).unwrap();
            let conflicting = run(dev, "dev-token", &[]);
            assert!(conflicting.contains("maiterm-dev.enabled=false"));
            assert!(!conflicting.contains("MAITERM_AUTH"));
            assert!(!conflicting.contains("maiterm-dev.url="));
        }
        std::fs::write(&config, "timeout").unwrap();
        std::fs::write(dir.join("maiterm"), "error").unwrap();
        let unknown = run(first, "owner-token", &["-C", dir.to_str().unwrap(), "-p", "second"]);
        assert_eq!(unknown.matches("enabled=false").count(), 2);
        assert!(!unknown.contains("MAITERM_AUTH"));
        assert!(!unknown.contains("maiterm.url="));
        assert!(unknown.contains("maiterm-dev.url="));
        std::fs::write(dir.join("maiterm"), "http").unwrap();
        std::fs::write(&config, "stdio").unwrap();
        assert!(!run(first, "owner-token", &[]).contains("maiterm-dev"));
        let profile = run(first, "owner-token", &["-C", dir.to_str().unwrap(), "-p", "first", "resume", "-p", "second"]);
        assert!(profile.contains("MAITERM_AUTH"));
        assert!(!profile.contains("maiterm-dev"));
        for args in [&["exec", "help"][..], &["resume", "--remote=ws://example"], &["mcp", "list"]] {
            assert_eq!(run(dev, "dev-token", args), args.join("\n") + "\n");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_recovery_hook_posts_once_on_the_connection_that_proved_ownership() {
        use axum::{
            body::Body,
            extract::{ConnectInfo, Path},
            http::{HeaderMap, Uri},
            response::IntoResponse,
            routing::{get, post},
            Router,
        };
        use std::{net::SocketAddr, sync::mpsc};

        // Observe both requests from outside the hook, including unexpected
        // retries on the same port or a second, equally valid fallback.
        let (tx, rx) = mpsc::channel();
        let listen = |auth: &'static str, close_proof: bool, drop_reply: bool| {
            let proofs = tx.clone();
            let events = tx.clone();
            async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = listener.local_addr().unwrap().port();
                let app = Router::new()
                    .route("/codex-bridge/{nonce}", get(
                        move |ConnectInfo(peer): ConnectInfo<SocketAddr>, Path(nonce): Path<String>, headers: HeaderMap| async move {
                            proofs.send((port, peer, headers, None)).unwrap();
                            let proof = crate::claude_code::server::codex_bridge_proof(&nonce, "maiterm", auth);
                            if close_proof {
                                return ([("connection", "close")], proof).into_response();
                            }
                            proof.into_response()
                        }
                    ))
                    .route("/hooks", post(
                        move |ConnectInfo(peer): ConnectInfo<SocketAddr>, uri: Uri, headers: HeaderMap, body: String| async move {
                            events.send((port, peer, headers, Some((uri, body)))).unwrap();
                            if drop_reply {
                                let broken = futures_util::stream::once(async {
                                    Err::<String, _>(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
                                });
                                return Body::from_stream(broken).into_response();
                            }
                            axum::Json(serde_json::json!({"port": port})).into_response()
                        }
                    ));
                tokio::spawn(async move {
                    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap()
                });
                port
            }
        };
        let first = listen("owner-token", false, false).await;
        let second = listen("owner-token", false, false).await;
        let dev = listen("dev-token", false, false).await;
        let closed = listen("owner-token", true, false).await;
        let lost = listen("owner-token", false, true).await;
        let dir = std::env::temp_dir().join(format!("codex-hook-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let setup = build_codex_setup_script(dev, "dev-token".into(), "tab".into(), true);
        let guard = &setup[setup.find("if [ \"$python_ok\" = 0 ]").unwrap()..setup.find("mkdir -p ~/.maiterm/codex").unwrap()];
        let hook = dir.join("hook");
        let saved = format!("bridge_port='{second}'");
        for (stamp, live, event, expected) in [
            ("", first, "SessionStart", Some(first)),
            ("", dev, "SessionStart", None),
            (saved.as_str(), dev, "SessionStart", Some(second)),
            (&saved, first, "Stop", Some(first)),
            (&saved, closed, "SessionStart", None),
            (&saved, lost, "SessionStart", Some(lost)),
        ] {
            std::fs::write(&hook, stamp).unwrap();
            for _ in 0..2 {
                assert!(std::process::Command::new("sh").arg("-c").arg(guard)
                    .env("shim_abs", &hook).env("python_ok", "0").status().unwrap().success());
            }
            let payload = format!(r#"{{"hook_event_name":"{event}"}}"#);
            let out = std::process::Command::new("bash").env_clear().env("HOME", &dir)
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("MAITERM_PORT", live.to_string()).env("MAITERM_CODEX_ROUTE", live.to_string())
                .env("MAITERM_AUTH", "owner-token").env("MAITERM_TAB_ID", "test-tab")
                .env("http_proxy", format!("http://127.0.0.1:{dev}"))
                .arg("-c").arg(r#". "$1" <<< "$2""#).arg("hook").arg(&hook).arg(&payload).output().unwrap();
            assert!(out.status.success());
            let mut requests = rx.try_iter();
            let mut peer = None;
            for proof_port in [Some(live), expected.filter(|p| *p != live)].into_iter().flatten() {
                let (port, addr, headers, data) = requests.next().unwrap();
                assert_eq!(port, proof_port);
                assert!(!headers.contains_key("authorization"));
                assert!(!headers.contains_key("x-maiterm-authorization"));
                assert!(data.is_none());
                peer = Some(addr);
            }
            let mut reply = serde_json::json!({});
            if let Some(target) = expected {
                let (port, addr, headers, data) = requests.next().unwrap();
                assert_eq!(port, target);
                assert_eq!(Some(addr), peer);
                assert_eq!(headers["authorization"], "Bearer owner-token");
                let (uri, body) = data.unwrap();
                assert_eq!(body, payload);
                let mut url = String::from("/hooks?runtime=codex&tab_id=test-tab");
                if event == "SessionStart" {
                    url.push_str("&prime=1&format=codex");
                    if live != lost {
                        reply = serde_json::json!({"port": port});
                    }
                }
                assert_eq!(uri.to_string(), url);
            }
            assert!(requests.next().is_none(), "unexpected retry after {event} on {live}");
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(), reply);
        }
        // Observe the actual alarm without sleeping or depending on CI load.
        let script = std::fs::read_to_string(&hook).unwrap().replace(
            "import signal\n",
            r#"import signal
signal.signal(signal.SIGALRM, signal.SIG_IGN)
signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGALRM})
def observe(seconds):
    assert signal.getsignal(signal.SIGALRM) == signal.SIG_DFL
    assert signal.SIGALRM not in signal.pthread_sigmask(signal.SIG_BLOCK, set())
    print(seconds)
    raise SystemExit
signal.alarm = observe
"#,
        );
        std::fs::write(&hook, script).unwrap();
        let (_, registered, _) = crate::claude_code::codex::render_codex_remote_artifacts(dev, "dummy");
        let registered: serde_json::Value = serde_json::from_str(&registered).unwrap();
        for (event, groups) in registered["hooks"].as_object().unwrap() {
            let payload = serde_json::json!({"hook_event_name": event}).to_string();
            let out = std::process::Command::new("bash").env_clear().env("HOME", &dir)
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("MAITERM_PORT", "1").env("MAITERM_CODEX_ROUTE", "1")
                .env("MAITERM_AUTH", "dummy").env("MAITERM_TAB_ID", "test-tab")
                .arg("-c").arg(r#". "$1" <<< "$2""#).arg("hook").arg(&hook).arg(payload).output().unwrap();
            assert!(out.status.success());
            let budget = serde_json::from_slice::<u64>(&out.stdout).unwrap();
            assert!(budget > 0);
            assert_eq!(budget + 1, groups[0]["hooks"][0]["timeout"], "{event}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn codex_project_lookup_anchors_relative_and_empty_search_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("codex-path-{}", uuid::Uuid::new_v4()));
        let project = dir.join("target project");
        std::fs::create_dir_all(project.join("my bin")).unwrap();
        std::fs::create_dir_all(project.join("profile data")).unwrap();
        std::fs::create_dir_all(dir.join("profile data")).unwrap();
        let executable = |file: &std::path::Path, body: &str| {
            std::fs::write(file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for prefix in [&project, &project.join("my bin")] {
            for name in ["codex", "timeout", "helper"] {
                executable(&prefix.join(name), r#"echo wrong >> "$HOME/log"; exit 1"#);
            }
        }
        executable(&dir.join("helper"), r#"echo lookup >> "$HOME/log""#);
        executable(&dir.join("codex"), r#"
if [ "$1 $2" = "mcp get" ]; then
    [ "$PWD" -ef "$HOME/target project" ] || exit 1
    [ "$CODEX_HOME" -ef "$HOME/profile data" ] || exit 1
    helper
    printf '{"name":"%s","transport":{"type":"streamable_http"}}\n' "$3"
    exit 0
fi
[ "$CODEX_HOME" = "profile data" ] || exit 1
printf '%s\n' "$PATH" "$@""#);
        let script = build_codex_setup_script(40123, "test-token".into(), "tab".into(), false);
        let install = &script[script.find("mkdir -p ~/.maiterm/codex").unwrap()..script.find("login_tmp=").unwrap()];
        assert!(std::process::Command::new("sh").arg("-c").arg(install)
            .env("HOME", &dir).status().unwrap().success());
        for python in [true, false] {
            if !python {
                executable(&dir.join("python3"), "exit 1");
            }
            for prefix in [":", "my bin:", "my bin::"] {
                let path = format!("{prefix}{}:{}", dir.display(), std::env::var("PATH").unwrap());
                std::fs::write(dir.join("log"), "").unwrap();
                let out = std::process::Command::new("/bin/sh").current_dir(&dir)
                    .env_clear().env("HOME", &dir).env("PATH", &path)
                    .env("CODEX_HOME", "profile data")
                    .env("MAITERM_TAB_ID", "test-tab").env("MAITERM_CODEX_VERIFY", "1")
                    .arg(".maiterm/codex/launch.sh").args(["--no-daemon", "-C", "target project"])
                    .output().unwrap();
                assert!(out.status.success(), "{:?}", out.stderr);
                assert_eq!(std::fs::read_to_string(dir.join("log")).unwrap(), "lookup\nlookup\n");
                let stdout = String::from_utf8(out.stdout).unwrap();
                assert_eq!(stdout.lines().next(), Some(path.as_str()));
                assert_eq!(stdout.matches("enabled=false").count(), 2);
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn codex_without_python_installs_only_guarded_launchers_and_starts_offline() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("codex-no-python-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cli = dir.join("codex");
        std::fs::write(&cli, r#"#!/bin/sh
if [ "$1" = --help ]; then echo "  --no-daemon"; exit 0; fi
if [ "$1 $2" = "-p second" ] && [ "$PWD" -ef "$HOME" ]; then
    shift 2
    if [ "$1 $2 $3 $4" = "mcp get maiterm-dev --json" ]; then
        echo 'warning about PATH' >&2
        printf '{\n  "disabled_tools": ["abc"],\n  "transport": {\n    "type": "stdio",\n    "command": "my-tool"\n  }\n}\n'
        exit 0
    fi
fi
if [ "$3 $4 $5" = "mcp get maiterm-validation" ]; then
    if [ "$2" = mcp_servers.maiterm-dev.enabled=false ]; then exit 124; fi
    printf 'invalid transport\n    in `%s`\n' "${2%.enabled=false}" >&2
    exit 1
fi
if [ "$1 $2 $3" = "mcp get maiterm" ]; then
    exit 124
fi
if [ "$1 $2 $3" = "mcp get maiterm-dev" ]; then
    echo 'warning about PATH' >&2
    echo "Error: No MCP server named '$3' found." >&2
    exit 1
fi
printf '%s\n' "$MAITERM_CODEX_ROUTE" "$@"
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Fail the interpreter check even when setup appends system bins.
        let python = dir.join("python3");
        std::fs::write(&python, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
        let setup = build_codex_setup_script(40123, "test-token".into(), "tab".into(), true);
        let out = std::process::Command::new("sh").arg("-c").arg(&setup)
            .env_clear().env("HOME", &dir).env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("needs Python"));
        assert!(!dir.join(".codex").exists());
        let shim = dir.join(".codex/hooks/agent-hook.sh");
        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        // A different host sharing HOME reconnected on a new port. Its
        // stamp is the only way its running processes can learn the move.
        let moved = build_codex_setup_script(40124, "other-token".into(), "other-tab".into(), true);
        let install = &moved[moved.find("shim_tmp=$(mktemp").unwrap()..moved.find("python3 -I - <<").unwrap()];
        assert!(std::process::Command::new("sh").arg("-c").arg(install)
            .env("shim_abs", &shim).env("HOME", &dir).status().unwrap().success());
        let stamped = std::fs::read_to_string(&shim).unwrap();
        assert!(stamped.contains("bridge_port='40124'"));
        let out = std::process::Command::new("sh").arg("-c").arg(&setup)
            .env_clear().env("HOME", &dir).env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .output().unwrap();
        assert!(!out.status.success());
        assert!(std::fs::read_to_string(&shim).unwrap().contains("bridge_port='40124'"));
        for hooks in [true, false] {
            std::fs::write(&shim, crate::claude_code::lockfile::AGENT_HOOK_SHIM).unwrap();
            let setup = build_codex_setup_script(40123, "test-token".into(), "tab".into(), hooks);
            let out = std::process::Command::new("sh").arg("-c").arg(setup)
                .env_clear().env("HOME", &dir).env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
                .output().unwrap();
            assert!(!out.status.success());
            if hooks {
                std::fs::write(dir.join(".aiterm"),
                    "export MAITERM_TAB_ID=old MAITERM_PORT=40122 MAITERM_AUTH=old-token\n").unwrap();
                for route in [None, Some("unavailable"), Some("40122"), Some("40123")] {
                    let mut cmd = std::process::Command::new("bash");
                    cmd.env_clear().env("HOME", &dir).env("PATH", format!("{}:/usr/bin:/bin", dir.display()));
                    if let Some(route) = route {
                        cmd.env("MAITERM_CODEX_ROUTE", route).env("MAITERM_TAB_ID", "test-tab")
                            .env("MAITERM_PORT", "40123").env("MAITERM_AUTH", "test-token");
                    }
                    let out = cmd.arg("-c").arg(r#"curl() { printf %s "${!#}" > "$HOME/sent"; }
. "$1" <<< '{"hook_event_name":"SessionStart"}'"#).arg("hook").arg(&shim).output().unwrap();
                    assert!(out.status.success());
                    assert_eq!(out.stdout, b"{}");
                    assert!(!dir.join("sent").exists());
                }
            } else {
                assert!(!shim.exists());
            }
        }
        std::fs::remove_file(python).unwrap();
        for args in [&["--no-daemon"][..], &["--no-daemon", "resume", "a b"], &["--no-daemon", "fork", "id"],
                     &["--no-daemon", "--", "-c fake"],
                     &["--no-daemon", "-C", dir.to_str().unwrap(), "-p", "first", "resume", "-p", "second"]] {
            let out = std::process::Command::new("/bin/sh").arg(dir.join(".maiterm/codex/launch.sh"))
                .args(args).env_clear().env("HOME", &dir).env("PATH", &dir)
                .env("MAITERM_TAB_ID", "test-tab").env("MAITERM_PORT", "40123")
                .env("MAITERM_CODEX_VERIFY", "1").env("MAITERM_AUTH", "test-token")
                .output().unwrap();
            assert!(out.status.success(), "{:?}", out.stderr);
            let stdout = String::from_utf8(out.stdout).unwrap();
            let before_prompt = args.split(|arg| *arg == "--").next().unwrap();
            assert!(stdout.starts_with(&format!("unavailable\n{}\n-c\n", before_prompt.join("\n"))));
            if args.contains(&"second") {
                assert!(stdout.contains("maiterm.url="));
                assert!(!stdout.contains("maiterm-dev"));
            } else {
                assert_eq!(stdout.matches("enabled=false").count(), 2);
                assert_eq!(stdout.matches(".url=").count(), 2);
            }
            if args.contains(&"--") {
                assert!(stdout.ends_with("--\n-c fake\n"));
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn codex_config_failure_still_reconciles_hooks() {
        let dir = std::env::temp_dir().join(format!("codex-merge-{}", uuid::Uuid::new_v4()));
        // A directory in place of the config guarantees a write error even as root.
        std::fs::create_dir_all(dir.join(".codex/config.toml")).unwrap();
        for hooks in [true, false] {
            let script = build_codex_setup_script(40123, "test".into(), "tab".into(), hooks);
            let merge = &script[script.find("codex_setup_ok=1").unwrap()..script.rfind("\nfi\n)").unwrap()];
            let out = std::process::Command::new("sh").arg("-c").arg(merge)
                .env("HOME", &dir).env("shim_abs", dir.join("agent-hook.sh")).output().unwrap();
            assert!(!out.status.success());
            let json = std::fs::read_to_string(dir.join(".codex/hooks.json")).unwrap();
            assert_eq!(json.contains("agent-hook.sh"), hooks);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn codex_statusline_ssh_install_respects_home_and_user_edits() {
        use std::fs;
        let script = build_codex_setup_script(40123, "fixture".into(), "tab".into(), false);
        let start = script.find("python3 -I - <<'MAITERM_CODEX_STATUSLINE_EOF'").unwrap();
        let setup = &script[start..script.find("cat > ~/.codex/prompts/").unwrap()];
        for custom in [false, true] {
            let home = std::env::temp_dir().join(format!("codex-footer-{}", uuid::Uuid::new_v4()));
            let root = home.join(if custom { "codex $home" } else { ".codex" });
            let dir = root.join("skills/maiterm-statusline");
            fs::create_dir_all(&root).unwrap();
            let original = "[tui]\nstatus_line = [\"used-tokens\"]\nfullscreen_transcript = false\n";
            fs::write(root.join("config.toml"), original).unwrap();
            let launch = |setup: &str| {
                let mut cmd = Command::new("sh");
                cmd.arg("-c").arg(setup).env("HOME", &home).env_remove("CODEX_HOME");
                if custom {
                    cmd.env("CODEX_HOME", &root);
                }
                assert!(cmd.status().unwrap().success());
            };
            let install = || launch(setup);
            install();
            install();
            for (name, text) in crate::claude_code::codex::statusline_files() {
                assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), text);
            }
            // Simulate an older bundle, then an edit after initial validation.
            let upgrade = setup.replace("current == files[2][1]", "False");
            launch(&upgrade.replace("slot.mkdir()",
                "(folder / 'notes').write_text('mine'); slot.mkdir()"));
            assert_eq!(fs::read(dir.join("notes")).unwrap(), b"mine");
            fs::remove_file(dir.join("notes")).unwrap();
            launch(&upgrade);
            assert_eq!(fs::read_dir(root.join("skills")).unwrap().count(), 1);
            let run = |arg: &str| Command::new("python3").arg("-I").arg(dir.join("setup.py"))
                .args(arg.split_whitespace()).env("HOME", &home).env("CODEX_HOME", &root).output().unwrap();
            let preview = run("");
            assert!(preview.status.success());
            let out = String::from_utf8(preview.stdout).unwrap();
            assert!(out.contains("context-used") && !out.contains("used-tokens"));
            assert!(run("--remove-skill").status.success());
            assert!(!dir.exists());
            install();
            fs::write(dir.join("SKILL.md"), "custom").unwrap();
            install();
            assert!(!run("--remove-skill").status.success());
            assert_eq!(fs::read_to_string(dir.join("SKILL.md")).unwrap(), "custom");
            assert_eq!(fs::read_to_string(root.join("config.toml")).unwrap(), original);
            if custom {
                assert!(!home.join(".codex").exists());
            }
            fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn codex_setup_script_is_valid_bash() {
        let script = build_codex_setup_script(40123, "TESTTOKEN123".to_string(), "tab-abc".to_string(), true);
        // bash -n parses (heredocs, pipes, if/fi, single-quoted python -c, multiline vars)
        // without executing — catches the quoting/heredoc hazards before the live test.
        let (ok, stderr) = pipe_ok("bash", &["-n"], &script);
        assert!(ok, "bash -n rejected the generated script:\n{}\n--- stderr ---\n{}", script, stderr);

        // Spot-check the load-bearing pieces are present and pointed at the tunnel port.
        assert!(script.starts_with("(\n") && script.ends_with("\n)"), "runs in a subshell so interactive PATH is untouched");
        assert!(script.contains("PATH=\"$PATH:$HOME/.local/bin:"), "appends fallback bins after existing PATH");
        assert!(script.contains("$HOME/.npm-global/bin"), "includes npm global bin on non-interactive SSH PATH");
        assert!(script.contains("if command -v codex >/dev/null 2>&1; then"));
        assert!(script.contains("fi"));
        assert!(script.contains("http://127.0.0.1:40123/mcp"), "config url uses tunnel port");
        assert!(script.contains("agent-hook.sh"), "shim written");
        assert!(script.contains("chmod 755"), "shim made executable");
        assert!(script.contains("python3 -c '"), "merges via python3 -c");
    }

    #[test]
    fn cm_socket_path_is_sanitized_and_short() {
        let p = cm_socket_path("ews@nova").expect("home dir");
        let s = p.to_string_lossy();
        assert_eq!(p, cm_socket_path("-x -C ews@nova").unwrap());
        assert!(s.contains("/.maiterm/cm"), "lives in the maiTerm-owned namespace: {s}");
        // Hostile chars can't traverse or break the ssh option value.
        let odd = cm_socket_path("user@host with/slash:port").unwrap();
        let name = odd.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(".sock") && !name.contains('/'));
        assert_ne!(odd, cm_socket_path("user@host_with_slash_port").unwrap());
        // macOS caps sun_path at 104 bytes — a realistic host key must fit.
        assert!(s.len() < 104, "socket path too long for macOS: {} bytes", s.len());
    }

    #[test]
    fn codex_merge_python_snippets_compile() {
        // Compile-check (no execution / side effects) both embedded python merges.
        let check = "import sys; compile(sys.stdin.read(), \"<embedded>\", \"exec\")";
        let (ok1, e1) = pipe_ok("python3", &["-c", check], CODEX_TOML_MERGE_PY);
        assert!(ok1, "config.toml merge python does not compile:\n{}", e1);
        let (ok2, e2) = pipe_ok("python3", &["-c", check], CODEX_HOOKS_MERGE_PY);
        assert!(ok2, "hooks.json merge python does not compile:\n{}", e2);
        let (ok3, e3) = pipe_ok("python3", &["-c", check], CODEX_HOOKS_STRIP_PY);
        assert!(ok3, "hooks.json strip python does not compile:\n{}", e3);
    }

    #[test]
    fn embedded_python_never_contains_a_single_quote() {
        // Every snippet is passed as `python3 -c '<body>'` inside a single-quoted shell word,
        // so one apostrophe anywhere ends the string and the rest becomes shell.
        for (name, src) in [
            ("CODEX_TOML_MERGE_PY", CODEX_TOML_MERGE_PY),
            ("CODEX_HOOKS_MERGE_PY", CODEX_HOOKS_MERGE_PY),
            ("CODEX_HOOKS_STRIP_PY", CODEX_HOOKS_STRIP_PY),
            ("AGY_MCP_CONFIG_MERGE_PY", AGY_MCP_CONFIG_MERGE_PY),
            ("AGY_SETTINGS_ALLOW_MERGE_PY", AGY_SETTINGS_ALLOW_MERGE_PY),
        ] {
            assert!(!src.contains('\''), "{name} contains a single quote");
        }
    }

    #[test]
    fn agy_setup_script_is_valid_bash_and_python_compiles() {
        let on = build_agy_setup_script(true);
        let (ok, stderr) = pipe_ok("bash", &["-n"], &on);
        assert!(ok, "bash -n rejected agy setup script:\n{}\n--- stderr ---\n{}", on, stderr);
        assert!(on.starts_with("(\n") && on.ends_with("\n)"), "runs in a subshell so interactive PATH is untouched");
        assert!(on.contains("if command -v agy >/dev/null 2>&1; then"));
        assert!(on.contains("PATH=\"$PATH:$HOME/.local/bin:"), "appends fallback bins after existing PATH");
        assert!(on.contains("tempfile.mkstemp"), "remote temp file uses mkstemp");
        assert!(on.contains("os.path.realpath"), "remote merge resolves symlinks");
        assert!(on.contains("MAITERM_AGY_SHIM_EOF"));
        assert!(on.contains("MAITERM_AGY_HOOKS_EOF"));
        assert!(on.contains("MAITERM_AGY_BRIDGE_EOF"));
        assert!(on.contains("MAITERM_AGY_SL_SKILL_EOF"));
        assert!(on.contains("MAITERM_AGY_SL_SETUP_EOF"));
        assert!(on.contains("MAITERM_AGY_SL_CMD_EOF"));

        let refresh = build_agy_proxy_refresh_script();
        let (ok_ref, stderr_ref) = pipe_ok("bash", &["-n"], &refresh);
        assert!(ok_ref, "bash -n rejected agy proxy refresh script:\n{}", stderr_ref);
        assert!(refresh.contains("$HOME/.local/bin"));

        let off = build_agy_setup_script(false);
        let (ok_off, stderr_off) = pipe_ok("bash", &["-n"], &off);
        assert!(ok_off, "bash -n rejected agy hooks-off script:\n{}", stderr_off);
        assert!(!off.contains("MAITERM_AGY_SHIM_EOF"));
        assert!(!off.contains("MAITERM_AGY_HOOKS_EOF"));
        assert!(off.contains("rm -f \"$__agy_plugin/hooks.json\""));

        let check = "import sys; compile(sys.stdin.read(), \"<embedded>\", \"exec\")";
        for (name, src) in [
            ("AGY_MCP_CONFIG_MERGE_PY", AGY_MCP_CONFIG_MERGE_PY),
            ("AGY_SETTINGS_ALLOW_MERGE_PY", AGY_SETTINGS_ALLOW_MERGE_PY),
            ("REMOTE_MCP_STDIO_PY", crate::claude_code::agy::REMOTE_MCP_STDIO_PY),
        ] {
            let (ok_py, e) = pipe_ok("python3", &["-c", check], src);
            assert!(ok_py, "{name} does not compile:\n{e}");
        }

        // Verify both merge scripts preserve symlinks + file modes and refuse dangling symlinks.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            let home = std::env::temp_dir().join(format!("maiterm-ssh-agy-sym-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let dotfiles = home.join("dotfiles");
            std::fs::create_dir_all(&dotfiles).unwrap();
            std::fs::create_dir_all(home.join(".gemini/config")).unwrap();
            std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();

            let real_mcp = dotfiles.join("mcp_config.json");
            let real_settings = dotfiles.join("settings.json");
            std::fs::write(&real_mcp, r#"{"mcpServers":{"other":{"command":"x"}}}"#).unwrap();
            std::fs::write(&real_settings, r#"{"agentMode":"auto"}"#).unwrap();
            std::fs::set_permissions(&real_mcp, std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::set_permissions(&real_settings, std::fs::Permissions::from_mode(0o644)).unwrap();

            let mcp_link = home.join(".gemini/config/mcp_config.json");
            let settings_link = home.join(".gemini/antigravity-cli/settings.json");
            symlink(&real_mcp, &mcp_link).unwrap();
            symlink(&real_settings, &settings_link).unwrap();

            for src in [AGY_MCP_CONFIG_MERGE_PY, AGY_SETTINGS_ALLOW_MERGE_PY] {
                let out = Command::new("python3")
                    .args(["-c", src])
                    .env("HOME", &home)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "python merge failed: {}", String::from_utf8_lossy(&out.stderr));
            }
            assert!(std::fs::symlink_metadata(&mcp_link).unwrap().file_type().is_symlink(), "mcp_config symlink clobbered");
            assert!(std::fs::symlink_metadata(&settings_link).unwrap().file_type().is_symlink(), "settings symlink clobbered");
            assert_eq!(std::fs::metadata(&real_mcp).unwrap().permissions().mode() & 0o777, 0o644);
            assert_eq!(std::fs::metadata(&real_settings).unwrap().permissions().mode() & 0o777, 0o644);
            let mcp_v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&real_mcp).unwrap()).unwrap();
            assert!(mcp_v["mcpServers"]["maiterm"].is_object());
            assert!(mcp_v["mcpServers"]["other"].is_object());
            let set_v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&real_settings).unwrap()).unwrap();
            assert_eq!(set_v["agentMode"], "auto");
            assert_eq!(set_v["permissions"]["allow"], serde_json::json!(["mcp(maiterm/*)"]));

            // Dangling symlinks must be refused without replacing or creating targets.
            std::fs::remove_file(&mcp_link).unwrap();
            std::fs::remove_file(&settings_link).unwrap();
            let missing_mcp = dotfiles.join("missing_mcp.json");
            let missing_set = dotfiles.join("missing_set.json");
            symlink(&missing_mcp, &mcp_link).unwrap();
            symlink(&missing_set, &settings_link).unwrap();
            for src in [AGY_MCP_CONFIG_MERGE_PY, AGY_SETTINGS_ALLOW_MERGE_PY] {
                let out = Command::new("python3")
                    .args(["-c", src])
                    .env("HOME", &home)
                    .output()
                    .unwrap();
                assert!(out.status.success());
            }
            assert!(std::fs::symlink_metadata(&mcp_link).unwrap().file_type().is_symlink());
            assert!(std::fs::symlink_metadata(&settings_link).unwrap().file_type().is_symlink());
            assert!(!missing_mcp.exists());
            assert!(!missing_set.exists());

            // Read-only symlink target dir (e.g. Nix Home Manager) must degrade gracefully with
            // exit 0 and a `maiterm:` stderr note instead of crashing SSH setup.
            let ro_dir = home.join("ro-store");
            std::fs::create_dir_all(&ro_dir).unwrap();
            let ro_mcp = ro_dir.join("mcp_config.json");
            let ro_set = ro_dir.join("settings.json");
            std::fs::write(&ro_mcp, r#"{}"#).unwrap();
            std::fs::write(&ro_set, r#"{}"#).unwrap();
            std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            std::fs::remove_file(&mcp_link).unwrap();
            std::fs::remove_file(&settings_link).unwrap();
            symlink(&ro_mcp, &mcp_link).unwrap();
            symlink(&ro_set, &settings_link).unwrap();
            for src in [AGY_MCP_CONFIG_MERGE_PY, AGY_SETTINGS_ALLOW_MERGE_PY] {
                let out = Command::new("python3")
                    .args(["-c", src])
                    .env("HOME", &home)
                    .output()
                    .unwrap();
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(out.status.success(), "read-only symlink target must exit 0: {stderr}");
                assert!(stderr.contains("maiterm:"), "expected maiterm: stderr log, got: {stderr}");
            }
            let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));

            let _ = std::fs::remove_dir_all(&home);
        }
    }

    #[test]
    fn codex_setup_script_installs_hooks_only_when_the_preference_is_on() {
        let on = build_codex_setup_script(1234, "TOK".into(), "tab-1".into(), true);
        assert!(on.contains("MAITERM_CODEX_SHIM_EOF"), "shim written when hooks are on");
        assert!(on.contains("MAITERM_SHIM="), "hooks.json merged when hooks are on");

        // Off: not merely skipped — ours are actively removed, so the toggle takes effect on a
        // remote that was already set up (review C3).
        let off = build_codex_setup_script(1234, "TOK".into(), "tab-1".into(), false);
        assert!(!off.contains("MAITERM_CODEX_SHIM_EOF"), "no shim when hooks are off");
        assert!(!off.contains("MAITERM_SHIM="), "no merge when hooks are off");
        assert!(off.contains("rm -f \"$shim_abs\""), "strips the shim");
        assert!(off.contains("agent-hook.sh"), "strips our hook entries");
        // The MCP entry is independent of hooks and must survive either way.
        assert!(off.contains("__codex_toml="), "config.toml is still written");
    }
}
