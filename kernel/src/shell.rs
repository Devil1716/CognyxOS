use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use pc_keyboard::{layouts, DecodedKey, HandleControl, KeyCode, Keyboard, ScancodeSet1};
use x86_64::instructions::port::Port;

use crate::fb::{self, Color};
use crate::{desktop, elf, net, cpu, dmesg, interrupts, ipc, kprint, kprintln, memory, pci, rtc, serial, syscall, tasks, vfs};

pub struct Shell {
    line: String,
    history: Vec<String>,
    history_pos: Option<usize>,
    esc_state: u8, // 0=normal, 1=got ESC, 2=got ESC [
    keyboard: Keyboard<layouts::Us104Key, ScancodeSet1>,
}

impl Shell {
    pub fn new() -> Self {
        Self {
            line: String::with_capacity(160),
            history: Vec::new(),
            history_pos: None,
            esc_state: 0,
            keyboard: Keyboard::new(
                ScancodeSet1::new(),
                layouts::Us104Key,
                HandleControl::Ignore,
            ),
        }
    }

    pub fn print_prompt(&self) {
        let cwd = vfs::pwd();
        crate::serial_print!("cognyx:{}> ", cwd);
        fb::print_colored(Color::ACCENT, &format!("cognyx:{}> ", cwd));
    }

    fn replace_line(&mut self, new_text: &str) {
        while !self.line.is_empty() {
            self.line.pop();
            crate::serial_print!("\x08 \x08");
            fb::backspace();
        }
        for ch in new_text.chars() {
            if self.line.len() < 150 {
                self.line.push(ch);
                kprint!("{}", ch);
            }
        }
    }

    fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_pos {
            None => self.history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_pos = Some(next);
        let text = self.history[next].clone();
        self.replace_line(&text);
    }

    fn history_down(&mut self) {
        let Some(pos) = self.history_pos else {
            return;
        };
        if pos + 1 < self.history.len() {
            let next = pos + 1;
            self.history_pos = Some(next);
            let text = self.history[next].clone();
            self.replace_line(&text);
        } else {
            self.history_pos = None;
            self.replace_line("");
        }
    }

    pub fn poll_once(&mut self) {
        while let Some(scancode) = interrupts::pop_scancode() {
            if let Ok(Some(key_event)) = self.keyboard.add_byte(scancode) {
                if let Some(key) = self.keyboard.process_keyevent(key_event) {
                    match key {
                        DecodedKey::Unicode(ch) => self.handle_char(ch),
                        DecodedKey::RawKey(KeyCode::ArrowUp) => self.history_up(),
                        DecodedKey::RawKey(KeyCode::ArrowDown) => self.history_down(),
                        _ => {}
                    }
                }
            }
        }

        while let Some(byte) = serial::try_read_byte() {
            match self.esc_state {
                1 => {
                    if byte == b'[' {
                        self.esc_state = 2;
                    } else {
                        self.esc_state = 0;
                    }
                    continue;
                }
                2 => {
                    self.esc_state = 0;
                    match byte {
                        b'A' => self.history_up(),
                        b'B' => self.history_down(),
                        _ => {}
                    }
                    continue;
                }
                _ => {}
            }
            if byte == 0x1B {
                self.esc_state = 1;
                continue;
            }
            let ch = match byte {
                b'\r' => '\n',
                0x7F => '\x08',
                b => b as char,
            };
            self.handle_char(ch);
        }
    }

    fn handle_char(&mut self, ch: char) {
        match ch {
            '\n' | '\r' => {
                kprintln!();
                let cmd = String::from(self.line.trim());
                self.line.clear();
                self.history_pos = None;
                if !cmd.is_empty() {
                    if self.history.last().map(|s| s.as_str()) != Some(cmd.as_str()) {
                        if self.history.len() >= 64 {
                            self.history.remove(0);
                        }
                        self.history.push(cmd.clone());
                    }
                    self.execute(&cmd);
                }
                self.print_prompt();
            }
            '\x08' => {
                if !self.line.is_empty() {
                    self.line.pop();
                    crate::serial_print!("\x08 \x08");
                    fb::backspace();
                }
            }
            c if c.is_ascii_graphic() || c == ' ' => {
                if self.line.len() < 150 {
                    self.line.push(c);
                    kprint!("{}", c);
                }
            }
            _ => {}
        }
    }

    fn tokenize(input: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        let mut cur = String::new();
        let mut in_quote: Option<char> = None;
        let mut chars = input.chars().peekable();

        while let Some(c) = chars.next() {
            if let Some(q) = in_quote {
                if c == q {
                    in_quote = None;
                } else {
                    cur.push(c);
                }
            } else {
                match c {
                    '"' | '\'' => in_quote = Some(c),
                    ' ' | '\t' => {
                        if !cur.is_empty() {
                            tokens.push(core::mem::take(&mut cur));
                        }
                    }
                    '>' => {
                        if !cur.is_empty() {
                            tokens.push(core::mem::take(&mut cur));
                        }
                        if chars.peek() == Some(&'>') {
                            chars.next();
                            tokens.push(String::from(">>"));
                        } else {
                            tokens.push(String::from(">"));
                        }
                    }
                    _ => cur.push(c),
                }
            }
        }
        if !cur.is_empty() {
            tokens.push(cur);
        }
        tokens
    }

    fn execute(&mut self, input: &str) {
        let tokens = Self::tokenize(input);
        if tokens.is_empty() {
            return;
        }
        let cmd = tokens[0].as_str();
        let args = &tokens[1..];

        match cmd {
            "help" => {
                fb::print_colored(Color::ACCENT, "Cognyx OS v0.3.0 Unix-Style Shell Commands:\n");
                crate::serial_println!("Cognyx OS v0.3.0 Unix-Style Shell Commands:");
                kprintln!("  System  : uname [-a], date, uptime, dmesg, lspci, free/mem, df");
                kprintln!("  Tasks   : ps/tasks, spawn <name>, kill <pid>, syscall-test, ipc-test");
                kprintln!("  Files   : pwd, cd [dir], ls [dir], cat <file>, mkdir <dir>, touch <file>");
                kprintln!("            rm <path>, cp <src> <dst>, mv <src> <dst>, write <file> <text>");
                kprintln!("            echo <text> [> file | >> file]");
                kprintln!("  Shell   : history, clear, reboot, halt");
            }
            "uname" | "about" => {
                let c = cpu::info();
                if args.first().map(|s| s.as_str()) == Some("-a") || cmd == "about" {
                    kprintln!(
                        "Cognyx cognyx 0.3.0-baremetal #1 x86_64 {} CognyxOS",
                        c.brand
                    );
                } else {
                    kprintln!("Cognyx");
                }
            }
            "pwd" => {
                kprintln!("{}", vfs::pwd());
            }
            "cd" => {
                let target = args.first().map(|s| s.as_str()).unwrap_or("/home");
                if let Err(e) = vfs::cd(target) {
                    kprintln!("cd: {}: {}", target, e);
                }
            }
            "ls" => {
                let mut long_fmt = false;
                let mut target: Option<&str> = None;
                for a in args {
                    if a == "-l" || a == "-la" || a == "-al" {
                        long_fmt = true;
                    } else {
                        target = Some(a.as_str());
                    }
                }
                match vfs::ls(target) {
                    Ok(entries) => {
                        if entries.is_empty() {
                            kprintln!("(empty)");
                        } else if long_fmt {
                            for e in entries {
                                let kind_ch = if e.is_dir { 'd' } else { '-' };
                                kprintln!("{} {:<8} {:>8}  {}", kind_ch, e.kind, e.size, e.name);
                            }
                        } else {
                            let mut line = String::new();
                            for e in entries {
                                if !line.is_empty() {
                                    line.push_str("  ");
                                }
                                line.push_str(&e.name);
                                if e.is_dir {
                                    line.push('/');
                                }
                            }
                            kprintln!("{}", line);
                        }
                    }
                    Err(e) => kprintln!("ls: {}", e),
                }
            }
            "cat" => {
                let Some(path) = args.first() else {
                    kprintln!("Usage: cat <file>");
                    return;
                };
                match vfs::read_file(path) {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes);
                        kprint!("{}", text);
                        if !text.ends_with('\n') {
                            kprintln!();
                        }
                    }
                    Err(e) => kprintln!("cat: {}: {}", path, e),
                }
            }
            "mkdir" => {
                let Some(path) = args.first() else {
                    kprintln!("Usage: mkdir <dir>");
                    return;
                };
                if let Err(e) = vfs::mkdir(path) {
                    kprintln!("mkdir: {}: {}", path, e);
                }
            }
            "touch" => {
                let Some(path) = args.first() else {
                    kprintln!("Usage: touch <file>");
                    return;
                };
                if vfs::read_file(path).is_err() {
                    if let Err(e) = vfs::write_file(path, b"", false) {
                        kprintln!("touch: {}: {}", path, e);
                    }
                }
            }
            "rm" => {
                let Some(path) = args.first() else {
                    kprintln!("Usage: rm <path>");
                    return;
                };
                if let Err(e) = vfs::remove(path) {
                    kprintln!("rm: {}: {}", path, e);
                }
            }
            "write" => {
                if args.len() < 2 {
                    kprintln!("Usage: write <file> <text...>");
                    return;
                }
                let path = &args[0];
                let mut content = args[1..].join(" ");
                content.push('\n');
                if let Err(e) = vfs::write_file(path, content.as_bytes(), false) {
                    kprintln!("write: {}: {}", path, e);
                }
            }
            "echo" => {
                // Check for > or >> redirection
                if let Some(pos) = args.iter().position(|t| t == ">" || t == ">>") {
                    let append = args[pos] == ">>";
                    let Some(target) = args.get(pos + 1) else {
                        kprintln!("echo: missing redirect target");
                        return;
                    };
                    let mut text = args[..pos].join(" ");
                    text.push('\n');
                    if let Err(e) = vfs::write_file(target, text.as_bytes(), append) {
                        kprintln!("echo: {}: {}", target, e);
                    }
                } else {
                    kprintln!("{}", args.join(" "));
                }
            }
            "cp" => {
                if args.len() < 2 {
                    kprintln!("Usage: cp <src> <dst>");
                    return;
                }
                if let Err(e) = vfs::copy(&args[0], &args[1]) {
                    kprintln!("cp: {}", e);
                }
            }
            "mv" => {
                if args.len() < 2 {
                    kprintln!("Usage: mv <src> <dst>");
                    return;
                }
                if let Err(e) = vfs::rename(&args[0], &args[1]) {
                    kprintln!("mv: {}", e);
                }
            }
            "free" | "mem" => {
                let st = memory::stats();
                let total_mib = st.total_usable_bytes / (1024 * 1024);
                let total_kib = st.total_usable_bytes / 1024;
                kprintln!("=== Cognyx OS Memory Report ===");
                kprintln!(
                    "Usable Physical RAM : {} MiB ({} KiB, {} x 4 KiB frames)",
                    total_mib,
                    total_kib,
                    st.total_usable_frames
                );
                kprintln!(
                    "Memory Map Regions  : {} total ({} usable)",
                    st.total_regions,
                    st.usable_regions
                );
                kprintln!(
                    "Allocated Frames    : {} frames ({} KiB)",
                    st.allocated_frames,
                    st.allocated_frames * 4
                );
                kprintln!(
                    "Kernel Heap         : base={:#x}, size={} KiB, used={} B, free={} B",
                    st.heap_start,
                    st.heap_size / 1024,
                    st.heap_used,
                    st.heap_free
                );
            }
            "df" => {
                kprint!("{}", vfs::format_df());
            }
            "ps" | "tasks" => {
                kprintln!("PID  STATE       PRIO  TICKS     RUNS      SUBSYSTEM       NAME");
                kprintln!("---  ----------  ----  --------  --------  --------------  ----------------");
                for t in tasks::list() {
                    kprintln!(
                        "{:<4} {:<11} {:<5} {:<9} {:<9} {:<15} {}",
                        t.pid,
                        t.state.as_str(),
                        t.priority,
                        t.ticks,
                        t.runs,
                        t.subsystem,
                        t.name
                    );
                }
            }
            "spawn" => {
                let name = args.first().map(|s| s.as_str()).unwrap_or("worker");
                let pid = tasks::spawn(name);
                // Run a scheduler step immediately so the new task begins ticking
                tasks::yield_now();
                kprintln!("Spawned kernel task '{}' with PID {}", name, pid);
            }
            "kill" => {
                let Some(pid_str) = args.first() else {
                    kprintln!("Usage: kill <pid>");
                    return;
                };
                match pid_str.parse::<u32>() {
                    Ok(pid) => match tasks::kill(pid) {
                        Ok(name) => kprintln!("Terminated PID {} ({})", pid, name),
                        Err(e) => kprintln!("kill: {}", e),
                    },
                    Err(_) => kprintln!("kill: invalid pid '{}'", pid_str),
                }
            }
            "lspci" => {
                let out = pci::format_lspci();
                if out.is_empty() {
                    kprintln!("(no PCI devices found)");
                } else {
                    kprint!("{}", out);
                }
            }
            "date" => {
                kprintln!("{}", rtc::format_utc());
            }
            "dmesg" => {
                for line in dmesg::dump() {
                    kprintln!("{}", line);
                }
            }
            "uptime" => {
                let t = interrupts::ticks();
                let ms = t.saturating_mul(55);
                kprintln!(
                    "Uptime: {}.{:03}s ({} ticks, heartbeats={})",
                    ms / 1000,
                    ms % 1000,
                    t,
                    tasks::heartbeat_count()
                );
            }
            "history" => {
                for (i, h) in self.history.iter().enumerate() {
                    kprintln!("{:>4}  {}", i + 1, h);
                }
            }
            "syscall-test" | "ipc-test" => {
                kprintln!("=== int 0x80 Syscall & IPC Self-Test ===");
                let pid = syscall::sys_getpid();
                let up = syscall::sys_uptime();
                let mem_kib = syscall::sys_meminfo_kib();
                let y = syscall::sys_yield();
                let w = syscall::sys_write("[int 0x80 SYS_WRITE] Hello from software interrupt 0x80!\n");
                let chan = ipc::create_channel();
                let msg = b"cognyx-ipc-payload-v0.2";
                let sent = syscall::sys_ipc_send(chan, msg);
                let mut buf = [0u8; 64];
                let recvd = syscall::sys_ipc_recv(chan, &mut buf);
                let recv_str = if recvd > 0 {
                    String::from_utf8_lossy(&buf[..recvd as usize]).into_owned()
                } else {
                    String::from("<empty>")
                };
                kprintln!("  SYS_GETPID   -> pid={}", pid);
                kprintln!("  SYS_UPTIME   -> ticks={}", up);
                kprintln!("  SYS_MEMINFO  -> {} KiB usable RAM", mem_kib);
                kprintln!("  SYS_YIELD    -> {}", y);
                kprintln!("  SYS_WRITE    -> {} bytes", w);
                kprintln!(
                    "  SYS_IPC_SEND -> chan={} sent={} B",
                    chan, sent
                );
                kprintln!(
                    "  SYS_IPC_RECV -> chan={} recv={} B payload='{}'",
                    chan, recvd, recv_str
                );
                kprintln!(
                    "  Total int 0x80 syscalls handled: {}",
                    syscall::total_syscalls()
                );
            }
            "ifconfig" | "ip" => {
                kprint!("{}", net::format_ifconfig());
            }
            "ping" => {
                let target_str = args.first().map(|s| s.as_str()).unwrap_or("10.0.2.2");
                match net::parse_ip(target_str) {
                    Some(ip) => {
                        kprintln!("PING {} (32 data bytes) via Intel e1000:", net::format_ip(ip));
                        match net::ping(ip, 3) {
                            Ok(replies) => {
                                for r in &replies {
                                    kprintln!(
                                        "  {} bytes from {}: icmp_seq={} ttl={} time={} ms",
                                        r.bytes,
                                        net::format_ip(ip),
                                        r.seq,
                                        r.ttl,
                                        r.rtt_ms
                                    );
                                }
                                kprintln!(
                                    "--- {} ping statistics: 3 transmitted, {} received ---",
                                    net::format_ip(ip),
                                    replies.len()
                                );
                            }
                            Err(e) => kprintln!("ping: {}", e),
                        }
                    }
                    None => kprintln!("ping: invalid IPv4 address '{}'", target_str),
                }
            }
            "ask" => {
                if args.is_empty() {
                    kprintln!("Usage: ask <prompt for local Ollama qwen3:8b>");
                } else {
                    let prompt = args.join(" ");
                    kprintln!("[AI] Connecting via TCP to 10.0.2.2:11434 (Ollama qwen3:8b)...");
                    match net::ask_ollama(&prompt) {
                        Ok(answer) => {
                            fb::print_colored(Color::ACCENT, "[AI] ");
                            crate::serial_print!("[AI] ");
                            kprintln!("{}", answer);
                        }
                        Err(e) => kprintln!("[AI] error: {}", e),
                    }
                }
            }
            "elf-test" | "exec" => {
                let path = args.first().map(|s| s.as_str()).unwrap_or("/bin/hello");
                kprintln!("=== ELF64 Loader & Ring 3 Userspace Execution ===");
                match vfs::read_file(path) {
                    Ok(bytes) => {
                        kprintln!("  Loaded '{}' ({} bytes) from VFS", path, bytes.len());
                        match elf::load_and_exec(&bytes) {
                            Ok(res) => {
                                kprintln!(
                                    "  ELF64 entry={:#x}, PT_LOAD segments={}",
                                    res.entry, res.load_segments
                                );
                                kprintln!(
                                    "  Verified Ring 3 execution: CS={:#x} (CPL={}), ring3_syscalls={}, exit_code={}",
                                    res.observed_cs,
                                    res.observed_cs & 3,
                                    res.ring3_syscalls_executed,
                                    res.exit_code
                                );
                            }
                            Err(e) => kprintln!("  elf-test error: {}", e),
                        }
                    }
                    Err(e) => kprintln!("exec: {}: {}", path, e),
                }
            }
            "desktop" | "gui" => {
                desktop::run();
                self.print_prompt();
                return;
            }
            "clear" => {
                fb::clear();
            }
            "reboot" => {
                kprintln!("Rebooting Cognyx OS...");
                unsafe {
                    let mut port: Port<u8> = Port::new(0x64);
                    port.write(0xFE);
                }
                loop {
                    x86_64::instructions::hlt();
                }
            }
            "halt" | "shutdown" => {
                kprintln!("Halting Cognyx OS...");
                unsafe {
                    let mut acpi: Port<u16> = Port::new(0x604);
                    acpi.write(0x2000);
                }
                x86_64::instructions::interrupts::disable();
                loop {
                    x86_64::instructions::hlt();
                }
            }
            _ => {
                fb::print_colored(Color::AMBER, "Unknown command: ");
                crate::serial_print!("Unknown command: ");
                kprintln!("'{}' (type 'help' for commands)", cmd);
            }
        }
    }
}
