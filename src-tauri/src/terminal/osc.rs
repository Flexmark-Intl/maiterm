use super::program_status::{parse_osc_7501, Osc7501, ProgramStatusReport};

/// Events extracted from OSC sequences in raw PTY output.
/// These are maiTerm-specific features that alacritty_terminal doesn't handle natively.
#[derive(Debug, Clone)]
pub enum OscEvent {
    /// OSC 7: CWD report — file://host/path
    Cwd { cwd: String, host: Option<String> },
    /// OSC 133/633: Shell integration (FinalTerm/VS Code)
    ShellIntegration { cmd: char, exit_code: Option<i32> },
    /// OSC 9: Notification request (non-protocol text only)
    Notification { message: String },
    /// OSC 1337: iTerm2 CurrentDir
    CurrentDir { cwd: String },
    /// OSC 1337 `MaitermLineProbe=<pid>`: maiTerm's zsh integration, announcing that this shell
    /// answers a command-line probe (`probe_shell_line`).
    LineProbe { pid: u32 },
    /// OSC 1337 `MaitermLine=<pid>;<len>`: the answer — how many characters are on the shell's
    /// command line right now.
    LineReport { pid: u32, len: u32 },
    /// OSC 1337 `MaitermPromptMarks=<pid>`: maiTerm's bash integration, announcing that this
    /// shell marks the end of each prompt. (The mark itself, `MaitermPromptEnd`, is located by
    /// byte position in the reader, since it has to be tied to where the cursor is then.)
    PromptMarks { pid: u32 },
    /// OSC 1337 `MaitermPromptUnsafe`: the bash integration, before a prompt, saying it can't be
    /// judged — the tty's echo is off (keys typed ahead would sit on the line unseen) or readline
    /// is in vi mode (keys at an empty prompt are commands).
    PromptUnsafe,
    /// OSC 7501 `?`: Program Status Protocol capability probe — reply with supported states/kinds.
    ProgramStatusProbe,
    /// OSC 7501 `key=value:...`: Program Status Protocol status update.
    ProgramStatus(ProgramStatusReport),
}

/// Lightweight state machine that scans raw PTY bytes for OSC sequences.
/// Bytes pass through unchanged — alacritty_terminal still sees everything.
pub struct OscInterceptor {
    /// Accumulates bytes when inside an OSC sequence
    osc_buffer: Vec<u8>,
    /// True when we're between ESC] and ST/BEL
    in_osc: bool,
    /// True when we just saw ESC (waiting for ] or \)
    saw_esc: bool,
}

impl OscInterceptor {
    pub fn new() -> Self {
        Self {
            osc_buffer: Vec::with_capacity(256),
            in_osc: false,
            saw_esc: false,
        }
    }

    /// Scan raw bytes, extract OSC events. Returns structured events.
    pub fn process(&mut self, data: &[u8]) -> Vec<OscEvent> {
        let mut events = Vec::new();

        for &byte in data {
            if self.saw_esc {
                self.saw_esc = false;
                if byte == b']' {
                    // ESC ] — start of OSC sequence
                    self.in_osc = true;
                    self.osc_buffer.clear();
                    continue;
                } else if byte == b'\\' && self.in_osc {
                    // ESC \ — String Terminator (ST), end of OSC
                    self.in_osc = false;
                    if let Some(event) = self.parse_osc() {
                        events.push(event);
                    }
                    continue;
                }
                // Not an OSC-related ESC sequence
                continue;
            }

            if byte == 0x1b {
                // ESC
                self.saw_esc = true;
                continue;
            }

            if self.in_osc {
                if byte == 0x07 {
                    // BEL — also terminates OSC
                    self.in_osc = false;
                    if let Some(event) = self.parse_osc() {
                        events.push(event);
                    }
                } else {
                    self.osc_buffer.push(byte);
                    // Safety: don't accumulate forever on malformed input
                    if self.osc_buffer.len() > 4096 {
                        self.in_osc = false;
                        self.osc_buffer.clear();
                    }
                }
            }
        }

        events
    }

    /// Parse the accumulated OSC buffer into an event.
    fn parse_osc(&mut self) -> Option<OscEvent> {
        let payload = String::from_utf8_lossy(&self.osc_buffer).to_string();

        // Split on first ';' to get OSC code
        let (code_str, data) = match payload.find(';') {
            Some(pos) => (&payload[..pos], &payload[pos + 1..]),
            None => (payload.as_str(), ""),
        };

        let code: u32 = code_str.parse().ok()?;

        match code {
            7 => {
                // OSC 7: file://host/path
                self.parse_osc7(data)
            }
            133 | 633 => {
                // OSC 133/633: Shell integration
                self.parse_osc133(data)
            }
            9 => {
                // OSC 9: Notification
                // Skip payloads that are only digits/semicolons (Claude Code protocol data)
                if data.bytes().all(|b| b.is_ascii_digit() || b == b';') {
                    return None;
                }
                if data.is_empty() {
                    return None;
                }
                Some(OscEvent::Notification {
                    message: data.to_string(),
                })
            }
            1337 => {
                // OSC 1337: iTerm2 extensions — CurrentDir, and maiTerm's own line probe
                if let Some(cwd) = data.strip_prefix("CurrentDir=") {
                    if !cwd.is_empty() {
                        return Some(OscEvent::CurrentDir {
                            cwd: cwd.to_string(),
                        });
                    }
                }
                if data == "MaitermPromptUnsafe" {
                    return Some(OscEvent::PromptUnsafe);
                }
                if let Some(pid) = data.strip_prefix("MaitermPromptMarks=") {
                    return pid.trim().parse().ok().map(|pid| OscEvent::PromptMarks { pid });
                }
                if let Some(pid) = data.strip_prefix("MaitermLineProbe=") {
                    return pid.trim().parse().ok().map(|pid| OscEvent::LineProbe { pid });
                }
                if let Some(rest) = data.strip_prefix("MaitermLine=") {
                    let (pid, len) = rest.split_once(';')?;
                    return Some(OscEvent::LineReport { pid: pid.trim().parse().ok()?, len: len.trim().parse().ok()? });
                }
                None
            }
            7501 => match parse_osc_7501(data)? {
                Osc7501::Probe => Some(OscEvent::ProgramStatusProbe),
                Osc7501::Report(report) => Some(OscEvent::ProgramStatus(report)),
            },
            _ => None,
        }
    }

    fn parse_osc7(&self, data: &str) -> Option<OscEvent> {
        // Parse file://host/path format
        if let Some(rest) = data.strip_prefix("file://") {
            let (host, path) = if let Some(slash_pos) = rest.find('/') {
                let h = &rest[..slash_pos];
                let p = &rest[slash_pos..];
                (
                    if h.is_empty() { None } else { Some(h.to_string()) },
                    percent_decode(p),
                )
            } else {
                (None, String::new())
            };
            if !path.is_empty() {
                return Some(OscEvent::Cwd { cwd: path, host });
            }
        }
        None
    }

    fn parse_osc133(&self, data: &str) -> Option<OscEvent> {
        let parts: Vec<&str> = data.split(';').collect();
        let cmd_str = parts.first()?;
        let cmd = cmd_str.chars().next()?;

        match cmd {
            'A' | 'B' | 'C' => Some(OscEvent::ShellIntegration {
                cmd,
                exit_code: None,
            }),
            'D' => {
                let exit_code = parts.get(1).and_then(|s| s.parse().ok());
                Some(OscEvent::ShellIntegration { cmd, exit_code })
            }
            _ => None,
        }
    }
}

/// Percent-decoding for file:// URLs.
///
/// Decodes into BYTES and only then reads them as UTF-8: a folder named `café` arrives as
/// `caf%C3%A9`, and pushing each decoded byte as its own `char` turned it into `cafÃ©`.
/// Malformed escapes (`%`, `%4`, `%zz`) pass through as written.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(h), Some(l)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            ) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod osc7_tests {
    use super::*;

    fn cwd_of(seq: &[u8]) -> Option<(String, Option<String>)> {
        match OscInterceptor::new().process(seq).into_iter().next()? {
            OscEvent::Cwd { cwd, host } => Some((cwd, host)),
            _ => None,
        }
    }

    #[test]
    fn a_percent_encoded_utf8_folder_decodes_as_utf8() {
        let (cwd, host) = cwd_of(b"\x1b]7;file://mac.local/Users/d/caf%C3%A9/%E6%97%A5%E6%9C%AC%20x\x07").unwrap();
        assert_eq!(cwd, "/Users/d/café/日本 x");
        assert_eq!(host.as_deref(), Some("mac.local"));
    }

    #[test]
    fn unencoded_utf8_in_the_url_is_kept() {
        let (cwd, _) = cwd_of("\x1b]7;file:///tmp/café\x07".as_bytes()).unwrap();
        assert_eq!(cwd, "/tmp/café");
    }

    #[test]
    fn malformed_escapes_pass_through_whole() {
        assert_eq!(percent_decode("/a%zzb"), "/a%zzb");
        assert_eq!(percent_decode("/100%"), "/100%");
        assert_eq!(percent_decode("/a%4"), "/a%4");
        assert_eq!(percent_decode("/a%2fb"), "/a/b");
    }
}

#[cfg(test)]
mod line_probe_tests {
    use super::*;

    #[test]
    fn the_zsh_line_probe_announcement_and_answer_parse() {
        let mut i = OscInterceptor::new();
        let ev = i.process(b"\x1b]1337;MaitermLineProbe=4242\x07\x1b]1337;MaitermLine=4242;18\x07");
        assert!(matches!(ev[0], OscEvent::LineProbe { pid: 4242 }));
        assert!(matches!(ev[1], OscEvent::LineReport { pid: 4242, len: 18 }));
        // Malformed answers are not answers — never read as an empty line.
        assert!(i.process(b"\x1b]1337;MaitermLine=4242\x07").is_empty());
        assert!(i.process(b"\x1b]1337;MaitermLine=x;0\x07").is_empty());
    }
}

#[cfg(test)]
mod osc7501_tests {
    use super::*;
    use crate::terminal::program_status::{BlockedKind, ProgramState};

    #[test]
    fn parses_probe_and_status_across_chunks_with_st_and_bel() {
        let mut i = OscInterceptor::new();
        // Probe followed by DA1 sentinel in the same chunk.
        let ev = i.process(b"\x1b]7501;?\x1b\\\x1b[c");
        assert_eq!(ev.len(), 1);
        assert!(matches!(ev[0], OscEvent::ProgramStatusProbe));

        // Status split across two reads, terminated by BEL.
        assert!(i.process(b"\x1b]7501;state=blocked:kind=per").is_empty());
        let ev2 = i.process(b"mission:app=terraform:msg=QXBwbHk/\x07");
        assert_eq!(ev2.len(), 1);
        match &ev2[0] {
            OscEvent::ProgramStatus(r) => {
                assert_eq!(r.state, ProgramState::Blocked);
                assert_eq!(r.kind, Some(BlockedKind::Permission));
                assert_eq!(r.app.as_deref(), Some("terraform"));
                assert_eq!(r.msg.as_deref(), Some("Apply?"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
