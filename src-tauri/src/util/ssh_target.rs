//! Where an editor tab's remote file lives, as both `ssh` and `scp` must be told.
//!
//! The editor's remote I/O used to reduce an ssh command to its `user@host` and run
//! `scp -o BatchMode=yes user@host:path`. Everything else that says where to connect was lost:
//! a port (`-p 2222`), an identity (`-i`), a jump host (`-J`), any `-o`. So a host that Files (or
//! a terminal) reaches only through those listed fine and failed every file open, and so did one
//! reached only through the tab's MCP bridge: a password-only host's one logged-in connection is
//! the bridge tunnel's ControlMaster, which a bare BatchMode scp never used.
//!
//! Here the connect options are kept, written the one way both programs read them (`-o Key=v`:
//! scp spells the port `-P`, and its `-l` is a bandwidth limit), and the bridge tunnel to the
//! same host, if any, is muxed over (`ControlMaster=no`: a missing socket is a direct
//! BatchMode connection, never a new master).

use std::process::Command;

/// One remote destination with the options that reach it.
#[derive(Debug, Clone, PartialEq)]
pub struct SshTarget {
    /// Options for `ssh` and `scp` alike, in `-o Key=value` (or `-F file`) form.
    pub opts: Vec<String>,
    /// The destination (`user@host`, `host`).
    pub dest: String,
    /// The bridge tunnel's ControlMaster socket to this host, when there is one.
    pub control_path: Option<String>,
}

/// ssh's options that take an argument (OpenSSH's getopt string, as in `watch.rs`).
const SSH_ARG_FLAGS: &str = "bceilmopBDEFIJLOPQRSwW";

/// The `-o` form of a flag with an argument, None for one that has nothing to do with
/// reaching the host (forwards, logging, escape char, mux control).
fn option_for(flag: char, arg: &str) -> Option<Vec<String>> {
    let o = |k: &str| Some(vec!["-o".to_string(), format!("{k}={arg}")]);
    match flag {
        'p' => o("Port"),
        'l' => o("User"),
        'i' => o("IdentityFile"),
        'J' => o("ProxyJump"),
        'c' => o("Ciphers"),
        'm' => o("MACs"),
        'b' => o("BindAddress"),
        'B' => o("BindInterface"),
        'I' => o("PKCS11Provider"),
        'S' => o("ControlPath"),
        'F' => Some(vec!["-F".to_string(), arg.to_string()]),
        'o' => {
            let key = arg.split('=').next().unwrap_or("").to_ascii_lowercase();
            // Never a master or a persisted one of our own (the ControlPersist leak history),
            // and never the config's remote command or a terminal: we pass our own command.
            if matches!(key.as_str(), "controlmaster" | "controlpersist" | "remotecommand" | "requesttty") {
                None
            } else {
                Some(vec!["-o".to_string(), arg.to_string()])
            }
        }
        _ => None,
    }
}

/// The `-o` form of a flag without an argument that changes how the host is reached.
fn switch_for(flag: char) -> Option<&'static str> {
    match flag {
        '4' => Some("AddressFamily=inet"),
        '6' => Some("AddressFamily=inet6"),
        'C' => Some("Compression=yes"),
        'K' => Some("GSSAPIAuthentication=yes"),
        _ => None,
    }
}

impl SshTarget {
    /// Read an ssh command as stored or typed: `ssh …`, an ssh by another name (`/usr/bin/ssh`,
    /// `autossh -M 0 …`), or the bare args (`-p 2222 ews@nova`). A remote command after the
    /// destination is ignored. `ssh_command` is shell words (`util::ssh_words`).
    pub fn parse(ssh_command: &str) -> Result<SshTarget, String> {
        let owned = super::ssh_words::split(ssh_command);
        let mut words: Vec<&str> = owned.iter().map(String::as_str).collect();
        let autossh = match words.first() {
            Some(w) => {
                let base = w.rsplit('/').next().unwrap_or(w);
                let program = base == "ssh" || base == "autossh";
                if program {
                    words.remove(0);
                }
                base == "autossh"
            }
            None => false,
        };
        let mut opts: Vec<String> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let w = words[i];
            if w == "--" {
                let dest = words.get(i + 1).ok_or("Cannot extract host from SSH command")?;
                return Ok(SshTarget { opts, dest: dest.to_string(), control_path: None });
            }
            let Some(flags) = w.strip_prefix('-').filter(|f| !f.is_empty()) else {
                return Ok(SshTarget { opts, dest: w.to_string(), control_path: None });
            };
            // autossh's own: `-M port` (monitoring) and `-f` (background).
            if autossh && (flags == "f" || flags.starts_with('M')) {
                i += if flags == "M" { 2 } else { 1 };
                continue;
            }
            for (j, ch) in flags.char_indices() {
                if SSH_ARG_FLAGS.contains(ch) {
                    let rest = &flags[j + ch.len_utf8()..];
                    let arg = if rest.is_empty() {
                        i += 1;
                        words.get(i).copied().unwrap_or("")
                    } else {
                        rest
                    };
                    if let Some(o) = option_for(ch, arg) {
                        opts.extend(o);
                    }
                    break;
                }
                if let Some(s) = switch_for(ch) {
                    opts.push("-o".into());
                    opts.push(s.into());
                }
            }
            i += 1;
        }
        Err("Cannot extract host from SSH command".to_string())
    }

    /// `parse`, riding the bridge tunnel to the same host when there is one.
    pub fn for_command(ssh_command: &str, state: &crate::state::AppState) -> Result<SshTarget, String> {
        let mut t = SshTarget::parse(ssh_command)?;
        t.control_path = tunnel_socket(ssh_command, state);
        Ok(t)
    }

    /// Groups watched files by connection (the poller's one ssh per host).
    pub fn key(&self) -> String {
        super::ssh_words::join(self.opts.iter().chain([&self.dest]))
    }

    fn base(&self, cmd: &mut Command, connect_timeout: u32) {
        cmd.arg("-o").arg("BatchMode=yes").arg("-o").arg(format!("ConnectTimeout={connect_timeout}"));
        if let Some(sock) = &self.control_path {
            cmd.arg("-o").arg("ControlMaster=no").arg("-o").arg(format!("ControlPath={sock}"));
        }
        cmd.args(&self.opts);
    }

    /// `ssh <options> <dest>`, to which the caller adds the remote command.
    pub fn ssh(&self, connect_timeout: u32) -> Command {
        let mut c = Command::new(crate::util::proc::program("ssh"));
        self.base(&mut c, connect_timeout);
        // A config's RemoteCommand would refuse ours; a forced terminal would mangle output.
        c.arg("-o").arg("RemoteCommand=none").arg("-T");
        c.arg(&self.dest);
        c
    }

    /// The same as `ssh` for tokio.
    pub fn ssh_async(&self, connect_timeout: u32) -> tokio::process::Command {
        tokio::process::Command::from(self.ssh(connect_timeout))
    }

    /// `scp <options>`, to which the caller adds the source and target (`remote(path)`).
    pub fn scp(&self, connect_timeout: u32) -> Command {
        let mut c = Command::new(crate::util::proc::program("scp"));
        self.base(&mut c, connect_timeout);
        c
    }

    /// `dest:path`, scp's spelling of a file on the host.
    pub fn remote(&self, path: &str) -> String {
        format!("{}:{}", self.dest, path)
    }
}

/// The ControlMaster socket of a bridge tunnel to the host `ssh_command` reaches (compared by
/// connect args, as the transcript mirror and Files find it), if that socket exists.
fn tunnel_socket(ssh_command: &str, state: &crate::state::AppState) -> Option<String> {
    let tunnels: Vec<String> = state.ssh_tunnels.read().values().map(|t| t.host_key.clone()).collect();
    let key = matching_tunnel(ssh_command, &tunnels)?;
    // Tunnels are ControlMasters only where ssh has unix sockets: on Windows there is no
    // socket to ride, and the caller connects on its own.
    #[cfg(unix)]
    {
        let sock = crate::commands::ssh_tunnel::cm_socket_path(key)?;
        sock.exists().then(|| sock.to_string_lossy().into_owned())
    }
    #[cfg(not(unix))]
    {
        let _ = key;
        None
    }
}

/// The tunnel key among `keys` that reaches the same host as `ssh_command`.
///
/// Both sides are compared without `ControlMaster`: an ssh maiTerm started itself (a split, a
/// clone, a restore, Open Terminal Here) shows `-o ControlMaster=no` in the process table the
/// editor's command is read from, while its tunnel was keyed by the stored, cleaned command.
/// The option says how that session was started, not where it goes.
fn matching_tunnel<'a>(ssh_command: &str, keys: &'a [String]) -> Option<&'a String> {
    let connect = |c: &str| super::ssh_words::bridge_key(&crate::watch::connect_args(&without_control_master(&without_program(c))));
    let want = connect(ssh_command);
    if want.is_empty() {
        return None;
    }
    keys.iter().find(|k| connect(k) == want)
}

/// ssh args without any `ControlMaster` option (`-o ControlMaster=x` or `-oControlMaster=x`,
/// any case), as the frontend's `cleanSshCommand` stores them.
pub fn without_control_master(args: &str) -> String {
    let is_cm = |o: &str| o.to_ascii_lowercase().starts_with("controlmaster=");
    let words = super::ssh_words::split(args);
    let mut out: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if w == "-o" && words.get(i + 1).is_some_and(|o| is_cm(o)) {
            i += 2;
            continue;
        }
        if w.strip_prefix("-o").is_some_and(is_cm) {
            i += 1;
            continue;
        }
        out.push(w);
        i += 1;
    }
    super::ssh_words::join(out)
}

/// The args of an ssh command, without a leading ssh program (and autossh's own options).
pub(crate) fn without_program(cmd: &str) -> String {
    let all = super::ssh_words::split(cmd);
    let mut words = all.iter().map(String::as_str).peekable();
    let Some(first) = words.peek().copied() else { return String::new() };
    let base = first.rsplit('/').next().unwrap_or(first);
    if base != "ssh" && base != "autossh" {
        return cmd.trim().to_string();
    }
    words.next();
    let autossh = base == "autossh";
    let mut out: Vec<&str> = Vec::new();
    while let Some(w) = words.next() {
        if autossh && w == "-M" {
            words.next();
        } else if !(autossh && (w == "-f" || w.starts_with("-M"))) {
            out.push(w);
        }
    }
    super::ssh_words::join(out)
}

/// Shrink a stored ssh command that an earlier build let grow behind a shell alias
/// (`alias ssh='ssh -x -C'`, `alias ssh='ssh -t'`), preserving every kept word's original
/// quoting and leaving non-grown commands completely untouched.
///
/// Rust twin of `withoutAliasedCopies` in `src/lib/tauri/commands.ts`: for each
/// `-o ControlMaster=no` among the options (before the remote command, and after at least one
/// preceding word — the alias's options or maiTerm's `-t`), drops `-t -o ControlMaster=no` (or
/// `-o ControlMaster=no`), and when the words before it repeat right after it, drops the
/// duplicate leading copy too. Repeats until none remain.
///
/// Handles both bare stored args (`-x -C -t -o ControlMaster=no -x -C host`) and commands that
/// kept a non-plain ssh program in front (`/usr/bin/ssh …`, `autossh -M 0 …`).
pub fn shrink_grown_ssh_command(cmd: &str) -> String {
    if !cmd.contains("ControlMaster=no") {
        return cmd.to_string();
    }
    let all = super::ssh_words::split_spans(cmd);
    if all.is_empty() {
        return cmd.to_string();
    }

    // Preserve a kept non-plain ssh program (full-path ssh or autossh + its `-M`/`-f` flags).
    let first = all[0].value.as_str();
    let base = first.rsplit('/').next().unwrap_or(first);
    let mut prefix_len = 0usize;
    if (base == "ssh" && first != "ssh") || base == "autossh" {
        prefix_len = 1;
        if base == "autossh" {
            while prefix_len < all.len() {
                let w = all[prefix_len].value.as_str();
                if w == "-M" {
                    prefix_len = (prefix_len + 2).min(all.len());
                } else if w == "-f" || w.starts_with("-M") {
                    prefix_len += 1;
                } else {
                    break;
                }
            }
        }
    }

    let prefix = &all[..prefix_len];
    let mut words: Vec<super::ssh_words::WordSpan> = all[prefix_len..].to_vec();
    if !words.first().is_some_and(|w| w.value.starts_with('-')) {
        return cmd.to_string();
    }

    let orig_len = words.len();
    loop {
        let values: Vec<&str> = words.iter().map(|w| w.value.as_str()).collect();
        let end = crate::watch::remote_command_index_words(&values);
        let mut at: Option<usize> = None;
        for k in 1..end.saturating_sub(1) {
            if values[k] == "-o" && values[k + 1] == "ControlMaster=no" {
                at = Some(k);
                break;
            }
        }
        let Some(at) = at else {
            break;
        };
        let lead = if values[at - 1] == "-t" { at - 1 } else { at };
        let aliased = at + 2 + lead <= values.len()
            && values[..lead] == values[at + 2..at + 2 + lead];
        if aliased {
            words = words.split_off(at + 2);
        } else {
            let tail = words.split_off(at + 2);
            words.truncate(lead);
            words.extend(tail);
        }
    }

    if words.len() == orig_len {
        return cmd.to_string();
    }
    prefix
        .iter()
        .chain(words.iter())
        .map(|w| &cmd[w.start..w.end])
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(c: &Command) -> Vec<String> {
        c.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn connect_options_reach_both_programs() {
        let t = SshTarget::parse("ssh -p 2222 -i ~/.ssh/k -J bastion -o StrictHostKeyChecking=no ews@nova").unwrap();
        assert_eq!(t.dest, "ews@nova");
        assert_eq!(t.opts, ["-o", "Port=2222", "-o", "IdentityFile=~/.ssh/k", "-o", "ProxyJump=bastion", "-o", "StrictHostKeyChecking=no"]);
        let scp = argv(&t.scp(10));
        assert!(scp.windows(2).any(|w| w == ["-o", "Port=2222"]), "{scp:?}");
        assert!(!scp.iter().any(|a| a == "-p" || a == "-l"), "scp reads -p and -l otherwise: {scp:?}");
        let ssh = argv(&t.ssh(5));
        assert_eq!(ssh.last().map(String::as_str), Some("ews@nova"));
        assert!(ssh.windows(2).any(|w| w == ["-o", "ProxyJump=bastion"]));
    }

    #[test]
    fn every_spelling_of_a_command_reads_the_same() {
        let bare = SshTarget::parse("-p 2222 ews@nova").unwrap();
        assert_eq!(SshTarget::parse("ssh -t -p2222 ews@nova 'cd /x && exec $SHELL -l'").unwrap(), bare);
        assert_eq!(SshTarget::parse("/usr/bin/ssh -p 2222 ews@nova").unwrap(), bare);
        assert_eq!(SshTarget::parse("autossh -M 0 -f -p 2222 ews@nova").unwrap(), bare);
        // A cluster: switches, then a flag whose argument is the rest of the word.
        let c = SshTarget::parse("-xCp2222 -l ews nova").unwrap();
        assert_eq!((c.dest.as_str(), c.opts.join(" ")), ("nova", "-o Compression=yes -o Port=2222 -o User=ews".to_string()));
        // Forwards, terminals and masters say nothing about where.
        let f = SshTarget::parse("ssh -L 8080:x:80 -R 9:y:1 -N -o ControlMaster=auto -o ControlPersist=60 -A ews@nova").unwrap();
        assert!(f.opts.is_empty(), "{:?}", f.opts);
        assert!(SshTarget::parse("ssh -p 2222").is_err());
    }

    #[test]
    fn a_bridge_tunnel_is_muxed_over() {
        let mut t = SshTarget::parse("ews@nova").unwrap();
        t.control_path = Some("/tmp/cm/ews@nova.sock".into());
        let scp = argv(&t.scp(10));
        assert!(scp.windows(2).any(|w| w == ["-o", "ControlMaster=no"]));
        assert!(scp.windows(2).any(|w| w == ["-o", "ControlPath=/tmp/cm/ews@nova.sock"]));
        assert_eq!(without_program("autossh -M 0 -x ews@nova"), "-x ews@nova");
    }

    #[test]
    fn a_session_maiterm_started_finds_its_hosts_tunnel() {
        // The editor's command is the ps line of a split/restored tab (program dropped by
        // `sshArgsOf`); the tunnel was keyed by the stored, cleaned command.
        let keys = vec!["other@host".to_string(), "ews@nova".to_string()];
        let ps = "-t -o ControlMaster=no ews@nova export MAITERM_TAB_ID=x; cd /a && exec $SHELL -l";
        assert_eq!(matching_tunnel("ssh -x -C ews@nova", &keys).map(String::as_str), Some("ews@nova"));
        assert_eq!(matching_tunnel(ps, &keys).map(String::as_str), Some("ews@nova"));
        assert_eq!(matching_tunnel("ssh -oControlMaster=no ews@nova", &keys).map(String::as_str), Some("ews@nova"));
        // And the other way round: a tunnel started from a raw ps line, a hand-typed command.
        let raw = vec!["-t -o ControlMaster=no -p 2222 ews@nova".to_string()];
        assert_eq!(matching_tunnel("ssh -p 2222 ews@nova", &raw), Some(&raw[0]));
        // Still a different host when anything that says where differs.
        assert_eq!(matching_tunnel("-o ControlMaster=no -p 2222 ews@nova", &keys), None);
        assert_eq!(without_control_master("-o ControlMaster=no -oControlMaster=auto -t ews@nova"), "-t ews@nova");
    }

    #[test]
    fn a_path_with_a_space_is_one_word_in_every_spelling() {
        let keys = vec!["-i '/Users/me/My Keys/id' ews@nova".to_string()];
        // The captured line of a session maiTerm started (argv joined as shell words)...
        let captured = "-t -o ControlMaster=no -i '/Users/me/My Keys/id' ews@nova 'export MAITERM_TAB_ID=x; cd /a && exec $SHELL -l'";
        assert_eq!(matching_tunnel(captured, &keys), Some(&keys[0]));
        // ...and what a human typed, quoted their own way.
        assert_eq!(matching_tunnel(r#"ssh -i "/Users/me/My Keys/id" ews@nova"#, &keys), Some(&keys[0]));
        assert_eq!(matching_tunnel(r"ssh -i /Users/me/My\ Keys/id ews@nova", &keys), Some(&keys[0]));
        let t = SshTarget::parse(captured).unwrap();
        assert_eq!((t.dest.as_str(), t.opts.as_slice()), ("ews@nova", ["-o".to_string(), "IdentityFile=/Users/me/My Keys/id".to_string()].as_slice()));
        assert_eq!(without_program("'/opt/my ssh/ssh' -p 2 h"), "-p 2 h");
        assert_eq!(t.key(), "-o 'IdentityFile=/Users/me/My Keys/id' ews@nova");
    }

    #[test]
    fn shrinks_grown_stored_ssh_commands_and_leaves_everything_else_alone() {
        // Repeated alias copies (`alias ssh='ssh -x -C'`).
        let grown = "-x -C -t -o ControlMaster=no -x -C -t -o ControlMaster=no -x -C -t -o ControlMaster=no -x -C me@host";
        assert_eq!(shrink_grown_ssh_command(grown), "-x -C me@host");

        // Alias adding only `-t`.
        assert_eq!(
            shrink_grown_ssh_command("-t -o ControlMaster=no -t -o ControlMaster=no me@host"),
            "me@host"
        );

        // Tunnel-style spelling (no `-t`) and extra options preserved.
        assert_eq!(
            shrink_grown_ssh_command("-x -C -o ControlMaster=no -x -C -p 2222 me@host"),
            "-x -C -p 2222 me@host"
        );

        // Non-repeated options before `-t -o ControlMaster=no` stay.
        assert_eq!(
            shrink_grown_ssh_command("-p 2222 -t -o ControlMaster=no -x me@host"),
            "-p 2222 -x me@host"
        );

        // Preserves user quoting on kept words.
        assert_eq!(
            shrink_grown_ssh_command(r#"-x -C -t -o ControlMaster=no -x -C -i "/Users/me/My Keys/id" me@host"#),
            r#"-x -C -i "/Users/me/My Keys/id" me@host"#
        );

        // Kept non-plain ssh programs (`autossh`, full-path `ssh`).
        assert_eq!(
            shrink_grown_ssh_command("/usr/bin/ssh -x -C -t -o ControlMaster=no -x -C me@host"),
            "/usr/bin/ssh -x -C me@host"
        );
        assert_eq!(
            shrink_grown_ssh_command("autossh -M 0 -t -o ControlMaster=no -t -o ControlMaster=no me@host"),
            "autossh -M 0 me@host"
        );

        // Never touches remote commands, non-`ControlMaster=no`, or quoted option values.
        assert_eq!(
            shrink_grown_ssh_command("me@host ssh -t -o ControlMaster=no inner"),
            "me@host ssh -t -o ControlMaster=no inner"
        );
        assert_eq!(
            shrink_grown_ssh_command("-x -o ControlMaster=auto -x me@host"),
            "-x -o ControlMaster=auto -x me@host"
        );
        assert_eq!(
            shrink_grown_ssh_command("-i '/a -t b' -o 'SetEnv=X=-o ControlMaster=no' h"),
            "-i '/a -t b' -o 'SetEnv=X=-o ControlMaster=no' h"
        );

        // Degenerate truncated input does not panic.
        assert_eq!(
            shrink_grown_ssh_command("-x -C -t -o ControlMaster=no"),
            "-x -C"
        );
    }
}
