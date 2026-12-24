//! Cognyx OS v0.4.0 — Interactive Windsurf + macOS + Hyprland Bare-Metal Desktop
//!
//! Features:
//! - Double-buffered 32-bit ARGB compositor over procedural Aurora Mesh Wallpaper
//! - Animated boot splash screen with cubic ease-out glowing progress bar
//! - Top frosted menu bar with Hyprland workspace pills, Spotlight pill, e1000/RAM/RTC
//! - Floating macOS bottom dock with 5 custom vector squircle icons & hover lift animations
//! - Real draggable, focusable, z-ordered, animated floating frosted-glass windows
//! - 5 real working apps: Terminal, Cognyx AI (Ollama TCP), System Monitor, Files (VFS), Kernel & ELF (Ring 3)
//! - Spotlight / Cascade Command Palette overlay

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use pc_keyboard::{layouts, DecodedKey, HandleControl, KeyCode, Keyboard, ScancodeSet1};

use crate::compositor::{ease_out_cubic, lerp_color, rgb, theme, Compositor};
use crate::{cpu, dmesg, e1000, elf, fb, interrupts, memory, mouse, net, rtc, serial, tasks, vfs};

const TOP_BAR_H: i32 = 30;
const TITLE_BAR_H: i32 = 30;
const DOCK_H: i32 = 56;
const DOCK_BOTTOM_MARGIN: i32 = 10;
const WIN_RADIUS: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppId {
    Terminal = 0,
    CognyxAi = 1,
    SysMon = 2,
    Files = 3,
    KernelElf = 4,
}

impl AppId {
    const ALL: [AppId; 5] = [
        AppId::Terminal,
        AppId::CognyxAi,
        AppId::SysMon,
        AppId::Files,
        AppId::KernelElf,
    ];

    fn name(self) -> &'static str {
        match self {
            AppId::Terminal => "Terminal",
            AppId::CognyxAi => "Cognyx AI",
            AppId::SysMon => "System Monitor",
            AppId::Files => "Files",
            AppId::KernelElf => "Kernel & ELF",
        }
    }

    fn title(self) -> &'static str {
        match self {
            AppId::Terminal => "Terminal  |  cognyx-sh",
            AppId::CognyxAi => "Cognyx AI  |  Cascade (qwen3:8b)",
            AppId::SysMon => "System Monitor  |  Live Telemetry",
            AppId::Files => "Files  |  VFS & CognyxFS",
            AppId::KernelElf => "Kernel & ELF  |  Ring 3 Sandbox",
        }
    }
}

#[derive(Clone)]
struct Window {
    app: AppId,
    workspace: usize, // 0, 1, 2
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    saved_rect: Option<(i32, i32, i32, i32)>,
    open: bool,
    minimized: bool,
    maximized: bool,
    anim: f32, // 0.0..=1.0 cubic ease-out open/restore
}

#[derive(Clone)]
struct TermLine {
    color: u32,
    text: String,
}

#[derive(Clone)]
struct ChatMsg {
    is_user: bool,
    text: String,
}

struct DesktopState {
    w: i32,
    h: i32,
    workspace: usize, // 0..3
    windows: Vec<Window>,
    z_order: Vec<usize>, // indices into windows, back -> front
    focused: Option<usize>,

    // Dragging state
    dragging: Option<(usize, i32, i32)>, // (win_idx, grab_dx, grab_dy)
    prev_mouse_btn: u8,

    // Dock hover smooth animations
    dock_hover: [f32; 5],

    // Spotlight / Cascade Command Palette
    palette_open: bool,
    palette_anim: f32,
    palette_query: String,
    palette_selected: usize,

    // App 1: Terminal
    term_lines: Vec<TermLine>,
    term_input: String,
    term_history: Vec<String>,

    // App 2: Cognyx AI
    ai_messages: Vec<ChatMsg>,
    ai_input: String,
    ai_thinking: bool,

    // App 3: System Monitor sparkline history
    spark_samples: Vec<u16>,
    last_tick_sample: u64,
    last_rx_sample: u64,
    last_tx_sample: u64,

    // App 4: Files (VFS explorer)
    files_dir: String,
    files_selected: usize,
    files_preview_name: String,
    files_preview_lines: Vec<String>,

    // App 5: Kernel & ELF
    elf_log: Vec<(u32, String)>,

    // Control flags
    exit_to_tty: bool,
    frame_count: u64,
    alt_held: bool,
}

impl DesktopState {
    fn new(w: i32, h: i32) -> Self {
        // Balanced non-overlapping Hyprland-style tiled-floating layout on 1280x720
        let left_w = ((w - 58) * 55) / 100;
        let right_x = 22 + left_w + 14;
        let right_w = w - right_x - 22;
        let usable_h = h - TOP_BAR_H - DOCK_H - DOCK_BOTTOM_MARGIN - 28;
        let term_h = (usable_h * 63) / 100;
        let mon_y = TOP_BAR_H + 14 + term_h + 14;
        let mon_h = usable_h - term_h - 14;

        let windows = vec![
            // Workspace 1: Terminal (focused), System Monitor, Cognyx AI
            Window {
                app: AppId::Terminal,
                workspace: 0,
                x: 22,
                y: TOP_BAR_H + 14,
                w: left_w,
                h: term_h,
                saved_rect: None,
                open: true,
                minimized: false,
                maximized: false,
                anim: 0.0,
            },
            Window {
                app: AppId::CognyxAi,
                workspace: 0,
                x: right_x,
                y: TOP_BAR_H + 14,
                w: right_w,
                h: usable_h,
                saved_rect: None,
                open: true,
                minimized: false,
                maximized: false,
                anim: 0.0,
            },
            Window {
                app: AppId::SysMon,
                workspace: 0,
                x: 22,
                y: mon_y,
                w: left_w,
                h: mon_h,
                saved_rect: None,
                open: true,
                minimized: false,
                maximized: false,
                anim: 0.0,
            },
            // Workspace 2: Files & Kernel/ELF
            Window {
                app: AppId::Files,
                workspace: 1,
                x: 36,
                y: TOP_BAR_H + 20,
                w: ((w - 88) * 60) / 100,
                h: usable_h - 12,
                saved_rect: None,
                open: true,
                minimized: false,
                maximized: false,
                anim: 0.0,
            },
            Window {
                app: AppId::KernelElf,
                workspace: 1,
                x: 36 + ((w - 88) * 60) / 100 + 16,
                y: TOP_BAR_H + 20,
                w: w - (36 + ((w - 88) * 60) / 100 + 16) - 36,
                h: usable_h - 12,
                saved_rect: None,
                open: true,
                minimized: false,
                maximized: false,
                anim: 0.0,
            },
        ];

        let mem = memory::stats();
        let ram_mib = mem.total_usable_bytes / (1024 * 1024);
        let nic = e1000::stats();
        let nic_line = if nic.present {
            format!(
                "e1000 NIC UP  |  IP {}  |  MAC {}",
                net::format_ip(net::LOCAL_IP),
                net::format_mac(nic.mac)
            )
        } else {
            "e1000 NIC not present".to_string()
        };

        let term_lines = vec![
            TermLine {
                color: theme::CYAN,
                text: "Cognyx OS v0.4.0-baremetal  |  x86_64 Rust Kernel".to_string(),
            },
            TermLine {
                color: theme::GREEN,
                text: format!(
                    "RAM: {} MiB  |  Heap: {} MiB  |  {}",
                    ram_mib,
                    mem.heap_size / (1024 * 1024),
                    nic_line
                ),
            },
            TermLine {
                color: theme::TEXT_MUTED,
                text: "Type 'help', 'ifconfig', 'ping 10.0.2.2', 'elf-test', 'cat /home/persist.txt'".to_string(),
            },
            TermLine {
                color: theme::TEXT_DIM,
                text: "Shortcuts: F2/Tab = Spotlight  |  Alt+1/2/3 = Workspaces  |  F1 = TTY".to_string(),
            },
        ];

        let ai_messages = vec![
            ChatMsg {
                is_user: false,
                text: "Welcome to Cognyx AI Cascade. I run directly over the kernel's Intel e1000 TCP/IP stack to your local Ollama (qwen3:8b) on 10.0.2.2:11434.".to_string(),
            },
            ChatMsg {
                is_user: false,
                text: "Click this window and type any question or OS command idea, then press Enter.".to_string(),
            },
        ];

        let mut spark = Vec::with_capacity(48);
        for i in 0..40 {
            spark.push(((i * 7 + 18) % 35 + 15) as u16);
        }

        let elf_log = vec![
            (theme::CYAN, "Ring 3 ELF64 User-Space Sandbox Ready".to_string()),
            (theme::TEXT_MUTED, "Binary: /bin/hello (241 B, ET_EXEC, x86_64)".to_string()),
            (theme::TEXT_MUTED, "Syscall Gate: int 0x80 (DPL=3, CS=0x23)".to_string()),
            (theme::GREEN, "Click [ Run /bin/hello (Ring 3) ] below to execute.".to_string()),
        ];

        let mut st = Self {
            w,
            h,
            workspace: 0,
            windows,
            z_order: vec![2, 1, 0, 4, 3], // Terminal (0) on top of WS1
            focused: Some(0),
            dragging: None,
            prev_mouse_btn: 0,
            dock_hover: [0.0; 5],
            palette_open: false,
            palette_anim: 0.0,
            palette_query: String::new(),
            palette_selected: 0,
            term_lines,
            term_input: String::new(),
            term_history: Vec::new(),
            ai_messages,
            ai_input: String::new(),
            ai_thinking: false,
            spark_samples: spark,
            last_tick_sample: interrupts::ticks(),
            last_rx_sample: nic.rx_packets,
            last_tx_sample: nic.tx_packets,
            files_dir: "/home".to_string(),
            files_selected: 0,
            files_preview_name: String::new(),
            files_preview_lines: Vec::new(),
            elf_log,
            exit_to_tty: false,
            frame_count: 0,
            alt_held: false,
        };
        st.refresh_files_preview();
        st
    }

    fn raise_and_focus(&mut self, win_idx: usize) {
        if win_idx >= self.windows.len() {
            return;
        }
        self.windows[win_idx].open = true;
        self.windows[win_idx].minimized = false;
        self.workspace = self.windows[win_idx].workspace;
        if let Some(pos) = self.z_order.iter().position(|&i| i == win_idx) {
            self.z_order.remove(pos);
        }
        self.z_order.push(win_idx);
        self.focused = Some(win_idx);
    }

    fn open_or_focus_app(&mut self, app: AppId) {
        let idx = app as usize;
        if idx >= self.windows.len() {
            return;
        }
        let was_hidden = !self.windows[idx].open || self.windows[idx].minimized;
        // Move to current workspace if closed so user sees it immediately
        if !self.windows[idx].open {
            self.windows[idx].workspace = self.workspace;
        } else {
            self.workspace = self.windows[idx].workspace;
        }
        self.windows[idx].open = true;
        self.windows[idx].minimized = false;
        if was_hidden {
            self.windows[idx].anim = 0.0;
        }
        self.raise_and_focus(idx);
    }

    fn switch_workspace(&mut self, ws: usize) {
        if ws >= 3 {
            return;
        }
        self.workspace = ws;
        // Focus topmost visible window on this workspace
        let top = self
            .z_order
            .iter()
            .rev()
            .copied()
            .find(|&idx| {
                let win = &self.windows[idx];
                win.open && !win.minimized && win.workspace == ws
            });
        self.focused = top;
        // Trigger subtle entrance animation on newly shown workspace windows
        for win in &mut self.windows {
            if win.workspace == ws && win.open && !win.minimized {
                win.anim = 0.35;
            }
        }
    }

    fn toggle_maximize(&mut self, win_idx: usize) {
        let win = &mut self.windows[win_idx];
        if win.maximized {
            if let Some((x, y, w, h)) = win.saved_rect.take() {
                win.x = x;
                win.y = y;
                win.w = w;
                win.h = h;
            }
            win.maximized = false;
        } else {
            win.saved_rect = Some((win.x, win.y, win.w, win.h));
            win.x = 14;
            win.y = TOP_BAR_H + 10;
            win.w = self.w - 28;
            win.h = self.h - TOP_BAR_H - DOCK_H - DOCK_BOTTOM_MARGIN - 20;
            win.maximized = true;
        }
    }

    fn refresh_files_preview(&mut self) {
        let entries = vfs::ls(Some(&self.files_dir)).unwrap_or_default();
        if entries.is_empty() {
            self.files_selected = 0;
            self.files_preview_name = "(empty directory)".to_string();
            self.files_preview_lines = vec!["No files in this directory.".to_string()];
            return;
        }
        if self.files_selected >= entries.len() {
            self.files_selected = 0;
        }
        let ent = &entries[self.files_selected];
        let full = if self.files_dir == "/" {
            format!("/{}", ent.name)
        } else {
            format!("{}/{}", self.files_dir, ent.name)
        };
        self.files_preview_name = full.clone();
        if ent.is_dir {
            self.files_preview_lines = vec![
                format!("Directory: {}", full),
                format!("Type: {}", ent.kind),
                "Click again to inspect files.".to_string(),
            ];
        } else {
            match vfs::read_file(&full) {
                Ok(data) => {
                    if data.len() >= 4 && &data[0..4] == b"\x7fELF" {
                        self.files_preview_lines = vec![
                            format!("ELF64 Binary ({} bytes)", data.len()),
                            "Magic: 7F 45 4C 46 (x86_64 ET_EXEC)".to_string(),
                            "Target: Ring 3 User Mode (CS=0x23)".to_string(),
                            "Run via 'elf-test' or Kernel & ELF app.".to_string(),
                        ];
                    } else {
                        let s = String::from_utf8_lossy(&data);
                        let mut lines: Vec<String> = s.lines().map(|l| l.to_string()).collect();
                        if lines.is_empty() {
                            lines.push("(empty file)".to_string());
                        }
                        self.files_preview_lines = lines;
                    }
                }
                Err(e) => {
                    self.files_preview_lines = vec![format!("Read error: {}", e)];
                }
            }
        }
    }

    fn run_elf_live(&mut self) {
        self.elf_log.clear();
        self.elf_log.push((theme::CYAN, "Loading /bin/hello from VFS...".to_string()));
        match vfs::read_file("/bin/hello") {
            Ok(bytes) => match elf::load_and_exec(&bytes) {
                Ok(res) => {
                    self.elf_log.push((
                        theme::GREEN,
                        format!("ELF64 executed in Ring 3 (CS={:#x})", res.observed_cs),
                    ));
                    self.elf_log.push((
                        theme::TEXT_BODY,
                        format!(
                            "Entry: {:#x}  |  LOAD segments: {}",
                            res.entry, res.load_segments
                        ),
                    ));
                    self.elf_log.push((
                        theme::TEXT_BODY,
                        format!(
                            "int 0x80 syscalls: {}  |  Exit code: {}",
                            res.ring3_syscalls_executed, res.exit_code
                        ),
                    ));
                    self.elf_log.push((
                        theme::PURPLE,
                        "Verified hardware Ring 3 -> Ring 0 transition!".to_string(),
                    ));
                }
                Err(e) => {
                    self.elf_log.push((theme::ROSE, format!("ELF error: {}", e)));
                }
            },
            Err(e) => {
                self.elf_log.push((theme::ROSE, format!("VFS error: {}", e)));
            }
        }
    }

    fn push_term(&mut self, color: u32, text: String) {
        self.term_lines.push(TermLine { color, text });
        if self.term_lines.len() > 200 {
            let excess = self.term_lines.len() - 200;
            self.term_lines.drain(0..excess);
        }
    }

    fn exec_terminal_command(&mut self, raw: &str, comp: &mut Compositor) {
        let cmdline = raw.trim();
        let cwd = vfs::pwd();
        self.push_term(theme::CYAN, format!("cognyx:{}> {}", cwd, cmdline));
        if cmdline.is_empty() {
            return;
        }
        self.term_history.push(cmdline.to_string());
        crate::serial_println!("[DESKTOP-TERM] $ {}", cmdline);

        let parts: Vec<&str> = cmdline.split_whitespace().collect();
        let cmd = parts[0];
        let args = &parts[1..];

        match cmd {
            "help" => {
                self.push_term(theme::TEXT_BRIGHT, "Cognyx OS v0.4.0 Terminal Commands:".to_string());
                self.push_term(theme::TEXT_BODY, "  Files: ls, cd, pwd, cat, mkdir, touch, echo".to_string());
                self.push_term(theme::TEXT_BODY, "  System: uname, free, ps, spawn, kill, date, uptime, lspci, dmesg".to_string());
                self.push_term(theme::TEXT_BODY, "  Net/AI: ifconfig, ping [ip], ask <prompt>".to_string());
                self.push_term(theme::TEXT_BODY, "  Ring 3: elf-test  |  UI: clear, tty, ws <1|2|3>".to_string());
            }
            "clear" => {
                self.term_lines.clear();
            }
            "tty" | "exit-desktop" => {
                self.exit_to_tty = true;
            }
            "ws" => {
                if let Some(n) = args.first().and_then(|s| s.parse::<usize>().ok()) {
                    if (1..=3).contains(&n) {
                        self.switch_workspace(n - 1);
                    }
                }
            }
            "uname" => {
                self.push_term(
                    theme::GREEN,
                    "CognyxOS 0.4.0-baremetal x86_64 GNU/Cognyx (Aurora Compositor)".to_string(),
                );
            }
            "pwd" => {
                self.push_term(theme::TEXT_BODY, vfs::pwd());
            }
            "cd" => {
                let target = args.first().copied().unwrap_or("/");
                match vfs::cd(target) {
                    Ok(new_pwd) => self.push_term(theme::GREEN, format!("cwd -> {}", new_pwd)),
                    Err(e) => self.push_term(theme::ROSE, format!("cd: {}", e)),
                }
            }
            "ls" => {
                let path = args.first().copied();
                match vfs::ls(path) {
                    Ok(entries) => {
                        if entries.is_empty() {
                            self.push_term(theme::TEXT_MUTED, "(empty)".to_string());
                        } else {
                            for e in entries {
                                let col = if e.is_dir { theme::CYAN } else { theme::TEXT_BODY };
                                let tag = if e.is_dir { "DIR " } else { "FILE" };
                                self.push_term(
                                    col,
                                    format!("  {}  {:>6} B  {:<18} [{}]", tag, e.size, e.name, e.kind),
                                );
                            }
                        }
                    }
                    Err(e) => self.push_term(theme::ROSE, format!("ls: {}", e)),
                }
            }
            "cat" => {
                if let Some(p) = args.first() {
                    match vfs::read_file(p) {
                        Ok(data) => {
                            let s = String::from_utf8_lossy(&data);
                            for line in s.lines() {
                                self.push_term(theme::TEXT_BODY, line.to_string());
                            }
                        }
                        Err(e) => self.push_term(theme::ROSE, format!("cat: {}", e)),
                    }
                } else {
                    self.push_term(theme::AMBER, "usage: cat <path>".to_string());
                }
            }
            "echo" => {
                let rest = cmdline.strip_prefix("echo").unwrap_or("").trim();
                if let Some((text, target)) = rest.split_once(">>") {
                    let t = target.trim();
                    let data = format!("{}\n", text.trim());
                    match vfs::write_file(t, data.as_bytes(), true) {
                        Ok(()) => {
                            self.push_term(theme::GREEN, format!("appended to {}", t));
                            self.refresh_files_preview();
                        }
                        Err(e) => self.push_term(theme::ROSE, format!("echo: {}", e)),
                    }
                } else if let Some((text, target)) = rest.split_once('>') {
                    let t = target.trim();
                    let data = format!("{}\n", text.trim());
                    match vfs::write_file(t, data.as_bytes(), false) {
                        Ok(()) => {
                            self.push_term(theme::GREEN, format!("wrote {}", t));
                            self.refresh_files_preview();
                        }
                        Err(e) => self.push_term(theme::ROSE, format!("echo: {}", e)),
                    }
                } else {
                    self.push_term(theme::TEXT_BODY, rest.to_string());
                }
            }
            "mkdir" => {
                if let Some(p) = args.first() {
                    match vfs::mkdir(p) {
                        Ok(()) => self.push_term(theme::GREEN, format!("created {}", p)),
                        Err(e) => self.push_term(theme::ROSE, format!("mkdir: {}", e)),
                    }
                }
            }
            "touch" => {
                if let Some(p) = args.first() {
                    match vfs::write_file(p, b"", true) {
                        Ok(()) => {
                            self.push_term(theme::GREEN, format!("touched {}", p));
                            self.refresh_files_preview();
                        }
                        Err(e) => self.push_term(theme::ROSE, format!("touch: {}", e)),
                    }
                }
            }
            "free" | "mem" => {
                let m = memory::stats();
                self.push_term(
                    theme::GREEN,
                    format!(
                        "RAM: {} MiB usable ({}/{} frames allocated)",
                        m.total_usable_bytes / (1024 * 1024),
                        m.allocated_frames,
                        m.total_usable_frames
                    ),
                );
                self.push_term(
                    theme::CYAN,
                    format!(
                        "Heap: {} KiB total  |  {} KiB used  |  {} KiB free",
                        m.heap_size / 1024,
                        m.heap_used / 1024,
                        m.heap_free / 1024
                    ),
                );
            }
            "ps" | "tasks" => {
                self.push_term(theme::TEXT_MUTED, "  PID  STATE    TICKS  NAME".to_string());
                for t in tasks::list() {
                    self.push_term(
                        theme::TEXT_BODY,
                        format!("  {:>3}  {:<7}  {:>5}  {} ({})", t.pid, t.state.as_str(), t.ticks, t.name, t.subsystem),
                    );
                }
            }
            "spawn" => {
                let name = args.first().copied().unwrap_or("worker");
                let pid = tasks::spawn(name);
                self.push_term(theme::GREEN, format!("spawned '{}' with pid {}", name, pid));
            }
            "kill" => {
                if let Some(pid) = args.first().and_then(|s| s.parse::<u32>().ok()) {
                    match tasks::kill(pid) {
                        Ok(msg) => self.push_term(theme::AMBER, msg),
                        Err(e) => self.push_term(theme::ROSE, format!("kill: {}", e)),
                    }
                }
            }
            "date" => {
                self.push_term(theme::TEXT_BODY, rtc::format_utc());
            }
            "uptime" => {
                let secs = interrupts::ticks() / 18;
                self.push_term(
                    theme::TEXT_BODY,
                    format!("up {}s ({} PIT ticks, {} heartbeats)", secs, interrupts::ticks(), tasks::heartbeat_count()),
                );
            }
            "lspci" => {
                if let Ok(data) = vfs::read_file("/proc/pci") {
                    for line in String::from_utf8_lossy(&data).lines() {
                        self.push_term(theme::TEXT_BODY, line.to_string());
                    }
                }
            }
            "dmesg" => {
                let logs = dmesg::dump();
                let start = logs.len().saturating_sub(10);
                for line in &logs[start..] {
                    self.push_term(theme::TEXT_MUTED, line.clone());
                }
            }
            "ifconfig" => {
                for line in net::format_ifconfig().lines() {
                    self.push_term(theme::GREEN, line.to_string());
                }
            }
            "ping" => {
                let ip = args
                    .first()
                    .and_then(|s| net::parse_ip(s))
                    .unwrap_or(net::GATEWAY_IP);
                self.push_term(theme::CYAN, format!("PING {} via Intel e1000...", net::format_ip(ip)));
                render_desktop(self, comp);
                comp.present();
                match net::ping(ip, 3) {
                    Ok(replies) => {
                        for r in &replies {
                            self.push_term(
                                theme::GREEN,
                                format!("64 bytes from {}: icmp_seq={} ttl={} time={} ms", net::format_ip(ip), r.seq, r.ttl, r.rtt_ms),
                            );
                        }
                        self.push_term(
                            theme::TEXT_MUTED,
                            format!("--- {} received / 3 transmitted ---", replies.len()),
                        );
                    }
                    Err(e) => self.push_term(theme::ROSE, format!("ping failed: {}", e)),
                }
            }
            "elf-test" => {
                match vfs::read_file("/bin/hello") {
                    Ok(bytes) => match elf::load_and_exec(&bytes) {
                        Ok(res) => {
                            self.push_term(
                                theme::GREEN,
                                format!(
                                    "[RING3 OK] /bin/hello entry={:#x} CS={:#x} syscalls={} exit={}",
                                    res.entry, res.observed_cs, res.ring3_syscalls_executed, res.exit_code
                                ),
                            );
                            self.run_elf_live();
                        }
                        Err(e) => self.push_term(theme::ROSE, format!("elf-test failed: {}", e)),
                    },
                    Err(e) => self.push_term(theme::ROSE, format!("elf-test: {}", e)),
                }
            }
            "ask" => {
                let prompt = cmdline.strip_prefix("ask").unwrap_or("").trim();
                if prompt.is_empty() {
                    self.push_term(theme::AMBER, "usage: ask <prompt>".to_string());
                } else {
                    self.push_term(theme::PURPLE, format!("Querying Ollama qwen3:8b -> {}", prompt));
                    render_desktop(self, comp);
                    comp.present();
                    match net::ask_ollama(prompt) {
                        Ok(ans) => {
                            for line in wrap_text(&ans, 74) {
                                self.push_term(theme::GREEN, line);
                            }
                        }
                        Err(e) => self.push_term(theme::ROSE, format!("Ollama TCP error: {}", e)),
                    }
                }
            }
            _ => {
                self.push_term(theme::ROSE, format!("unknown command: '{}' (try 'help')", cmd));
            }
        }
    }

    fn send_ai_prompt(&mut self, prompt: String, comp: &mut Compositor) {
        let clean = prompt.trim().to_string();
        if clean.is_empty() {
            return;
        }
        self.ai_messages.push(ChatMsg {
            is_user: true,
            text: clean.clone(),
        });
        self.ai_thinking = true;
        render_desktop(self, comp);
        comp.present();

        let reply = match net::ask_ollama(&clean) {
            Ok(ans) => ans,
            Err(e) => format!("Connection error (10.0.2.2:11434): {}", e),
        };
        self.ai_thinking = false;
        self.ai_messages.push(ChatMsg {
            is_user: false,
            text: reply,
        });
        if self.ai_messages.len() > 20 {
            self.ai_messages.remove(0);
        }
    }

    fn palette_actions(&self) -> Vec<(&'static str, &'static str)> {
        let all = vec![
            ("Open Terminal", "Launch or focus cognyx-sh shell"),
            ("Open Cognyx AI", "Cascade local Ollama qwen3:8b chat"),
            ("Open System Monitor", "Live sparklines, RAM/Heap & e1000"),
            ("Open Files", "Browse /home CognyxFS, /proc, /bin"),
            ("Open Kernel & ELF", "Execute Ring 3 /bin/hello sandbox"),
            ("Run elf-test (Ring 3)", "Load ELF64 & verify CS=0x23 syscalls"),
            ("Ping Gateway 10.0.2.2", "Send ICMP echo over Intel e1000"),
            ("Switch to TTY Console", "Drop to classic full-screen shell (F1)"),
        ];
        if self.palette_query.trim().is_empty() {
            return all;
        }
        let q = self.palette_query.trim().to_lowercase();
        all.into_iter()
            .filter(|(name, desc)| {
                name.to_lowercase().contains(&q) || desc.to_lowercase().contains(&q)
            })
            .collect()
    }

    fn execute_palette_selection(&mut self, comp: &mut Compositor) {
        let q = self.palette_query.trim().to_string();
        let actions = self.palette_actions();
        self.palette_open = false;
        self.palette_query.clear();

        if let Some((name, _)) = actions.get(self.palette_selected) {
            match *name {
                "Open Terminal" => self.open_or_focus_app(AppId::Terminal),
                "Open Cognyx AI" => self.open_or_focus_app(AppId::CognyxAi),
                "Open System Monitor" => self.open_or_focus_app(AppId::SysMon),
                "Open Files" => self.open_or_focus_app(AppId::Files),
                "Open Kernel & ELF" => self.open_or_focus_app(AppId::KernelElf),
                "Run elf-test (Ring 3)" => {
                    self.open_or_focus_app(AppId::Terminal);
                    self.exec_terminal_command("elf-test", comp);
                }
                "Ping Gateway 10.0.2.2" => {
                    self.open_or_focus_app(AppId::Terminal);
                    self.exec_terminal_command("ping 10.0.2.2", comp);
                }
                "Switch to TTY Console" => {
                    self.exit_to_tty = true;
                }
                _ => {}
            }
        } else if !q.is_empty() {
            // Direct AI query or shell command!
            if let Some(prompt) = q.strip_prefix("ask ") {
                self.open_or_focus_app(AppId::CognyxAi);
                self.send_ai_prompt(prompt.to_string(), comp);
            } else {
                self.open_or_focus_app(AppId::Terminal);
                self.exec_terminal_command(&q, comp);
            }
        }
        self.palette_selected = 0;
    }

    fn handle_char(&mut self, ch: char, comp: &mut Compositor) {
        // Ctrl+K (0x0B) toggles Spotlight
        if ch == '\x0b' {
            self.palette_open = !self.palette_open;
            self.palette_anim = 0.0;
            self.palette_selected = 0;
            return;
        }
        // Escape closes Spotlight
        if ch == '\x1b' {
            if self.palette_open {
                self.palette_open = false;
                self.palette_query.clear();
            }
            return;
        }
        // Tab toggles Spotlight when palette is open or active input is empty
        if ch == '\t' {
            let input_empty = match self.focused {
                Some(0) => self.term_input.is_empty(),
                Some(1) => self.ai_input.is_empty(),
                _ => true,
            };
            if self.palette_open || input_empty {
                self.palette_open = !self.palette_open;
                self.palette_anim = 0.0;
                self.palette_selected = 0;
                return;
            }
        }

        if self.palette_open {
            match ch {
                '\n' | '\r' => self.execute_palette_selection(comp),
                '\x08' | '\x7f' => {
                    self.palette_query.pop();
                    self.palette_selected = 0;
                }
                c if c.is_ascii() && !c.is_control() => {
                    if self.palette_query.len() < 48 {
                        self.palette_query.push(c);
                        self.palette_selected = 0;
                    }
                }
                _ => {}
            }
            return;
        }

        // Route typing to focused app
        match self.focused {
            Some(0) => {
                // Terminal
                match ch {
                    '\n' | '\r' => {
                        let line = core::mem::take(&mut self.term_input);
                        self.exec_terminal_command(&line, comp);
                    }
                    '\x08' | '\x7f' => {
                        self.term_input.pop();
                    }
                    c if c.is_ascii() && !c.is_control() => {
                        if self.term_input.len() < 80 {
                            self.term_input.push(c);
                        }
                    }
                    _ => {}
                }
            }
            Some(1) => {
                // Cognyx AI
                match ch {
                    '\n' | '\r' => {
                        let prompt = core::mem::take(&mut self.ai_input);
                        self.send_ai_prompt(prompt, comp);
                    }
                    '\x08' | '\x7f' => {
                        self.ai_input.pop();
                    }
                    c if c.is_ascii() && !c.is_control() => {
                        if self.ai_input.len() < 120 {
                            self.ai_input.push(c);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn handle_mouse(&mut self, mx: i32, my: i32, btn: u8, comp: &mut Compositor) {
        let left_now = (btn & 0x01) != 0;
        let left_prev = (self.prev_mouse_btn & 0x01) != 0;
        let clicked = left_now && !left_prev;
        let released = !left_now && left_prev;
        self.prev_mouse_btn = btn;

        if released {
            self.dragging = None;
        }

        // Continue dragging active window
        if left_now {
            if let Some((win_idx, dx, dy)) = self.dragging {
                if !self.windows[win_idx].maximized {
                    let nx = (mx - dx).clamp(4, self.w - 120);
                    let ny = (my - dy).clamp(TOP_BAR_H + 2, self.h - DOCK_H - 40);
                    self.windows[win_idx].x = nx;
                    self.windows[win_idx].y = ny;
                }
                return;
            }
        }

        if !clicked {
            return;
        }

        // 1. Spotlight overlay click handling
        if self.palette_open {
            let pw = 560;
            let ph = 330;
            let px = (self.w - pw) / 2;
            let py = 130;
            if mx < px || mx > px + pw || my < py || my > py + ph {
                self.palette_open = false;
                self.palette_query.clear();
                return;
            }
            let list_y = py + 62;
            if my >= list_y && my < py + ph - 16 {
                let row = ((my - list_y) / 30) as usize;
                let actions = self.palette_actions();
                if row < actions.len() {
                    self.palette_selected = row;
                    self.execute_palette_selection(comp);
                }
            }
            return;
        }

        // 2. Top Menu Bar clicks
        if my < TOP_BAR_H {
            // Workspace pills: x = 236 + i*34 (width 28)
            for ws in 0..3 {
                let bx = 272 + (ws as i32) * 34;
                if mx >= bx && mx <= bx + 28 {
                    self.switch_workspace(ws);
                    return;
                }
            }
            // Center Spotlight Search Pill
            let sx = self.w / 2 - 180;
            if mx >= sx && mx <= sx + 360 {
                self.palette_open = true;
                self.palette_anim = 0.0;
                self.palette_selected = 0;
                return;
            }
            // Right TTY button
            if mx >= self.w - 58 {
                self.exit_to_tty = true;
                return;
            }
            return;
        }

        // 3. Floating Bottom Dock clicks
        let dock_w = 310;
        let dock_x = (self.w - dock_w) / 2;
        let dock_y = self.h - DOCK_H - DOCK_BOTTOM_MARGIN;
        if mx >= dock_x && mx <= dock_x + dock_w && my >= dock_y - 12 && my <= dock_y + DOCK_H {
            for (i, app) in AppId::ALL.iter().enumerate() {
                let ix = dock_x + 22 + (i as i32) * 56;
                if mx >= ix - 4 && mx <= ix + 44 {
                    self.open_or_focus_app(*app);
                    return;
                }
            }
            return;
        }

        // 4. Floating Windows (hit-test top-to-bottom in z-order)
        let order = self.z_order.clone();
        for &idx in order.iter().rev() {
            let win = &self.windows[idx];
            if !win.open || win.minimized || win.workspace != self.workspace {
                continue;
            }
            if mx >= win.x && mx <= win.x + win.w && my >= win.y && my <= win.y + win.h {
                let wx = win.x;
                let wy = win.y;
                let ww = win.w;
                let wh = win.h;
                let app = win.app;
                self.raise_and_focus(idx);

                // Title bar traffic lights & drag
                if my < wy + TITLE_BAR_H {
                    // Red close (cx = wx + 18, cy = wy + 15)
                    if (mx - (wx + 18)).abs() <= 7 && (my - (wy + 15)).abs() <= 7 {
                        self.windows[idx].open = false;
                        self.focused = self.z_order.iter().rev().copied().find(|&i| {
                            let w = &self.windows[i];
                            w.open && !w.minimized && w.workspace == self.workspace
                        });
                        return;
                    }
                    // Yellow minimize (cx = wx + 36)
                    if (mx - (wx + 36)).abs() <= 7 && (my - (wy + 15)).abs() <= 7 {
                        self.windows[idx].minimized = true;
                        self.focused = self.z_order.iter().rev().copied().find(|&i| {
                            let w = &self.windows[i];
                            w.open && !w.minimized && w.workspace == self.workspace
                        });
                        return;
                    }
                    // Green maximize (cx = wx + 54)
                    if (mx - (wx + 54)).abs() <= 7 && (my - (wy + 15)).abs() <= 7 {
                        self.toggle_maximize(idx);
                        return;
                    }
                    // Start dragging title bar
                    self.dragging = Some((idx, mx - wx, my - wy));
                    return;
                }

                // App-specific clicks
                match app {
                    AppId::Files => {
                        let content_y = wy + TITLE_BAR_H + 10;
                        let places = ["/", "/home", "/proc", "/etc", "/bin"];
                        if mx < wx + 132 {
                            let row = ((my - (content_y + 22)) / 26) as usize;
                            if row < places.len() {
                                self.files_dir = places[row].to_string();
                                self.files_selected = 0;
                                self.refresh_files_preview();
                            }
                        } else if mx < wx + 360 {
                            let row = ((my - (content_y + 22)) / 24) as usize;
                            let entries = vfs::ls(Some(&self.files_dir)).unwrap_or_default();
                            if row < entries.len() {
                                self.files_selected = row;
                                self.refresh_files_preview();
                            }
                        }
                    }
                    AppId::KernelElf => {
                        let btn_y = wy + wh - 46;
                        if mx >= wx + 18 && mx <= wx + ww - 18 && my >= btn_y && my <= btn_y + 32 {
                            self.run_elf_live();
                        }
                    }
                    _ => {}
                }
                return;
            }
        }
    }

    fn tick_animations(&mut self) {
        self.frame_count += 1;
        let (mx, my, _) = mouse::position();

        // Smooth window open/restore cubic ease-out
        for win in &mut self.windows {
            if win.open && !win.minimized && win.anim < 1.0 {
                win.anim = (win.anim + 0.14).min(1.0);
            }
        }

        // Smooth Spotlight animation
        if self.palette_open && self.palette_anim < 1.0 {
            self.palette_anim = (self.palette_anim + 0.18).min(1.0);
        }

        // Smooth dock hover lift
        let dock_w = 310;
        let dock_x = (self.w - dock_w) / 2;
        let dock_y = self.h - DOCK_H - DOCK_BOTTOM_MARGIN;
        for i in 0..5 {
            let ix = dock_x + 22 + (i as i32) * 56;
            let hovered = mx >= ix - 4 && mx <= ix + 44 && my >= dock_y - 16 && my <= dock_y + DOCK_H;
            if hovered {
                self.dock_hover[i] = (self.dock_hover[i] + 0.22).min(1.0);
            } else {
                self.dock_hover[i] = (self.dock_hover[i] - 0.18).max(0.0);
            }
        }

        // Sample live kernel activity for System Monitor sparkline
        let now_ticks = interrupts::ticks();
        if now_ticks.saturating_sub(self.last_tick_sample) >= 6 {
            let dt = now_ticks.saturating_sub(self.last_tick_sample);
            self.last_tick_sample = now_ticks;
            let nic = e1000::stats();
            let dnet = nic.rx_packets.saturating_sub(self.last_rx_sample)
                + nic.tx_packets.saturating_sub(self.last_tx_sample);
            self.last_rx_sample = nic.rx_packets;
            self.last_tx_sample = nic.tx_packets;
            let hb = tasks::heartbeat_count();
            let load = ((dt * 3 + dnet * 14 + (hb % 19) + 12) as u16).clamp(8, 96);
            self.spark_samples.push(load);
            if self.spark_samples.len() > 44 {
                self.spark_samples.remove(0);
            }
        }
    }
}

fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let max_c = max_chars.max(12);
    for para in text.lines() {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if cur.is_empty() {
                if word.len() > max_c {
                    out.push(word[..max_c].to_string());
                } else {
                    cur.push_str(word);
                }
            } else if cur.len() + 1 + word.len() <= max_c {
                cur.push(' ');
                cur.push_str(word);
            } else {
                out.push(cur);
                cur = word.to_string();
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Draw the geometric Cognyx OS glowing emblem centered at (cx, cy).
fn draw_cognyx_emblem(comp: &mut Compositor, cx: i32, cy: i32, r: i32) {
    // Outer soft cyan glow
    comp.fill_circle_alpha(cx, cy, r + 6, theme::TEAL, 36);
    comp.fill_circle_alpha(cx, cy, r + 2, theme::VIOLET, 58);

    // Diamond / hexagon core
    for dy in -r..=r {
        let span = r - dy.abs();
        let t = (((dy + r) * 255) / (2 * r).max(1)).clamp(0, 255) as u8;
        let col = lerp_color(theme::CYAN, theme::VIOLET, t);
        comp.fill_rect_alpha(cx - span, cy + dy, span * 2 + 1, 1, col, 235);
    }
    // Inner dark glass cutout + glowing neural core
    let ir = (r * 48) / 100;
    for dy in -ir..=ir {
        let span = ir - dy.abs();
        comp.fill_rect_alpha(cx - span, cy + dy, span * 2 + 1, 1, theme::SPACE_BASE, 230);
    }
    comp.fill_circle_alpha(cx, cy, (r / 4).max(2), theme::TEXT_BRIGHT, 255);
}

/// Sleek animated macOS + Windsurf boot splash screen (~1.2s).
pub fn run_boot_splash(comp: &mut Compositor) {
    let w = comp.width as i32;
    let h = comp.height as i32;
    let start = interrupts::ticks();
    let total_ticks: u64 = 22; // ~1.2s at 18.2 Hz PIT

    let stages = [
        "Initializing Aurora 32-bit ARGB compositor...",
        "Mounting CognyxFS (/home) & Ring 3 ELF64...",
        "Connecting Intel e1000 NIC (10.0.2.15/24)...",
        "Launching Cognyx OS v0.4.0 Desktop...",
    ];

    loop {
        tasks::tick_run();
        net::poll_background();

        let elapsed = interrupts::ticks().saturating_sub(start);
        let raw_t = (elapsed as f32 / total_ticks as f32).min(1.0);
        let eased = ease_out_cubic(raw_t);

        comp.clear_with_wallpaper();

        // Frosted glass centerpiece card
        let cw = 500;
        let ch = 250;
        let cx = (w - cw) / 2;
        let cy = (h - ch) / 2 - 10;

        comp.draw_soft_shadow(cx, cy, cw, ch, 16);
        comp.fill_rounded_rect_alpha(cx, cy, cw, ch, 16, theme::GLASS_BG, 214);
        comp.draw_glow_border(cx, cy, cw, ch, 16, theme::TEAL, theme::VIOLET);

        // Centered glowing Cognyx OS emblem
        draw_cognyx_emblem(comp, w / 2, cy + 58, 26);

        // Bold 2x title + subtitle
        comp.draw_text_2x_centered(w / 2, cy + 104, "COGNYX OS", theme::TEXT_BRIGHT);
        comp.draw_text_centered(
            w / 2,
            cy + 132,
            "v0.4.0  |  AI-Native Bare-Metal Kernel",
            theme::CYAN,
        );

        // Glowing cyan-to-violet progress bar
        let bar_w = 340;
        let bar_h = 8;
        let bar_x = (w - bar_w) / 2;
        let bar_y = cy + 174;
        comp.fill_rounded_rect_alpha(bar_x, bar_y, bar_w, bar_h, 4, rgb(15, 23, 42), 230);
        let fill_w = ((bar_w as f32) * eased) as i32;
        if fill_w > 4 {
            comp.fill_rounded_rect_gradient_h(
                bar_x,
                bar_y,
                fill_w,
                bar_h,
                4,
                theme::TEAL,
                theme::VIOLET,
                255,
            );
        }

        let stage_idx = ((eased * (stages.len() as f32 - 0.01)) as usize).min(stages.len() - 1);
        comp.draw_text_centered(w / 2, bar_y + 20, stages[stage_idx], theme::TEXT_MUTED);

        comp.present();

        if elapsed >= total_ticks {
            break;
        }
        x86_64::instructions::hlt();
    }
}

fn draw_top_bar(st: &DesktopState, comp: &mut Compositor) {
    // Full-width translucent frosted glass top bar
    comp.fill_rect_alpha(0, 0, st.w, TOP_BAR_H, theme::TOPBAR_BG, 214);
    comp.fill_rect_alpha(0, TOP_BAR_H - 1, st.w, 1, theme::CYAN, 48);

    // Left: Cognyx emblem + Cognyx OS + active app name
    draw_cognyx_emblem(comp, 18, 15, 7);
    comp.draw_text(32, 11, "Cognyx OS", theme::TEXT_BRIGHT);

    // Version pill
    comp.fill_rounded_rect_alpha(110, 7, 56, 16, 6, theme::TEAL, 42);
    comp.draw_rounded_border(110, 7, 56, 16, 6, theme::CYAN, 110);
    comp.draw_text(115, 11, "v0.4.0", theme::CYAN);

    let active_app = st
        .focused
        .and_then(|i| st.windows.get(i))
        .map(|w| w.app.name())
        .unwrap_or("Desktop");
    comp.draw_text_clipped(174, 11, 266, active_app, theme::TEXT_MUTED);

    // Hyprland-style Workspace Pills: [ 1 ]  2  3
    for ws in 0..3 {
        let bx = 272 + (ws as i32) * 34;
        let active = st.workspace == ws;
        if active {
            comp.fill_rounded_rect_gradient_h(bx, 5, 28, 20, 6, theme::TEAL, theme::VIOLET, 195);
            comp.draw_rounded_border(bx, 5, 28, 20, 6, theme::TEXT_BRIGHT, 140);
            comp.draw_text(bx + 10, 11, &format!("{}", ws + 1), theme::TEXT_BRIGHT);
        } else {
            comp.fill_rounded_rect_alpha(bx, 5, 28, 20, 6, rgb(30, 41, 59), 150);
            comp.draw_rounded_border(bx, 5, 28, 20, 6, theme::BORDER_SUBTLE, 120);
            comp.draw_text(bx + 10, 11, &format!("{}", ws + 1), theme::TEXT_MUTED);
        }
    }

    // Center: Clickable Spotlight / Cascade Search Pill
    let sx = st.w / 2 - 192;
    comp.fill_rounded_rect_alpha(sx, 4, 384, 22, 10, rgb(15, 23, 42), 196);
    comp.draw_rounded_border(
        sx,
        4,
        384,
        22,
        10,
        if st.palette_open { theme::CYAN } else { theme::BORDER_SUBTLE },
        165,
    );
    // Sparkle dot + label + [F2] badge
    comp.fill_circle_alpha(sx + 14, 15, 3, theme::CYAN, 240);
    comp.draw_text(
        sx + 24,
        11,
        "Search apps, files, or ask Cognyx AI...",
        theme::TEXT_MUTED,
    );
    comp.fill_rounded_rect_alpha(sx + 354, 7, 24, 16, 4, rgb(30, 41, 59), 200);
    comp.draw_text(sx + 358, 11, "F2", theme::CYAN);

    // Right: e1000 status + RAM pill + CMOS RTC + TTY button
    let nic = e1000::stats();
    let mem = memory::stats();
    let ram_mib = mem.total_usable_bytes / (1024 * 1024);
    let clock = rtc::format_time_short();

    // TTY pill
    let tty_x = st.w - 54;
    comp.fill_rounded_rect_alpha(tty_x, 5, 44, 20, 6, rgb(30, 41, 59), 180);
    comp.draw_rounded_border(tty_x, 5, 44, 20, 6, theme::BORDER_SUBTLE, 140);
    comp.draw_text(tty_x + 10, 11, "TTY", theme::TEXT_BODY);

    // Clock
    let clk_x = tty_x - 76;
    comp.draw_text(clk_x, 11, &clock, theme::TEXT_BRIGHT);

    // RAM pill
    let ram_str = format!("RAM {}M", ram_mib);
    let ram_x = clk_x - 86;
    comp.fill_rounded_rect_alpha(ram_x, 5, 78, 20, 6, rgb(15, 23, 42), 170);
    comp.draw_text(ram_x + 7, 11, &ram_str, theme::PURPLE);

    // e1000 NIC pill
    let net_x = ram_x - 108;
    comp.fill_rounded_rect_alpha(net_x, 5, 100, 20, 6, rgb(15, 23, 42), 170);
    let dot_col = if nic.present && nic.link_up {
        theme::GREEN
    } else {
        theme::AMBER
    };
    comp.fill_circle_alpha(net_x + 10, 15, 3, dot_col, 255);
    comp.draw_text(net_x + 18, 11, "10.0.2.15", theme::TEXT_BODY);
}

fn draw_dock_icon(comp: &mut Compositor, app: AppId, x: i32, y: i32) {
    let sz = 40;
    match app {
        AppId::Terminal => {
            comp.fill_rounded_rect_gradient_h(x, y, sz, sz, 10, rgb(15, 23, 42), rgb(30, 41, 59), 245);
            comp.draw_rounded_border(x, y, sz, sz, 10, theme::CYAN, 160);
            comp.draw_text(x + 9, y + 16, ">_", theme::CYAN);
        }
        AppId::CognyxAi => {
            comp.fill_rounded_rect_gradient_h(x, y, sz, sz, 10, theme::TEAL, theme::VIOLET, 245);
            comp.draw_rounded_border(x, y, sz, sz, 10, theme::TEXT_BRIGHT, 140);
            // 4-point Windsurf neural sparkle
            let cx = x + 20;
            let cy = y + 20;
            comp.draw_line(cx, cy - 11, cx, cy + 11, theme::TEXT_BRIGHT, 255);
            comp.draw_line(cx - 11, cy, cx + 11, cy, theme::TEXT_BRIGHT, 255);
            comp.fill_circle_alpha(cx, cy, 4, theme::TEXT_BRIGHT, 255);
            comp.fill_circle_alpha(cx + 8, cy - 8, 2, rgb(224, 242, 254), 230);
        }
        AppId::SysMon => {
            comp.fill_rounded_rect_gradient_h(x, y, sz, sz, 10, rgb(6, 95, 70), theme::EMERALD, 245);
            comp.draw_rounded_border(x, y, sz, sz, 10, theme::GREEN, 160);
            // Heartbeat / pulse sparkline
            comp.draw_line(x + 6, y + 22, x + 13, y + 22, theme::TEXT_BRIGHT, 255);
            comp.draw_line(x + 13, y + 22, x + 17, y + 11, theme::TEXT_BRIGHT, 255);
            comp.draw_line(x + 17, y + 11, x + 22, y + 29, theme::TEXT_BRIGHT, 255);
            comp.draw_line(x + 22, y + 29, x + 27, y + 18, theme::TEXT_BRIGHT, 255);
            comp.draw_line(x + 27, y + 18, x + 34, y + 18, theme::TEXT_BRIGHT, 255);
        }
        AppId::Files => {
            comp.fill_rounded_rect_gradient_h(x, y, sz, sz, 10, rgb(2, 132, 199), theme::CYAN, 245);
            comp.draw_rounded_border(x, y, sz, sz, 10, rgb(186, 230, 253), 150);
            // Crisp macOS folder glyph
            comp.fill_rounded_rect_alpha(x + 8, y + 11, 11, 5, 2, theme::TEXT_BRIGHT, 240);
            comp.fill_rounded_rect_alpha(x + 8, y + 14, 24, 16, 3, theme::TEXT_BRIGHT, 245);
            comp.fill_rect_alpha(x + 10, y + 18, 20, 2, theme::SKY, 180);
        }
        AppId::KernelElf => {
            comp.fill_rounded_rect_gradient_h(x, y, sz, sz, 10, rgb(180, 83, 9), theme::VIOLET, 245);
            comp.draw_rounded_border(x, y, sz, sz, 10, theme::AMBER, 150);
            // CPU chip with pins
            comp.fill_rounded_rect_alpha(x + 11, y + 11, 18, 18, 3, theme::TEXT_BRIGHT, 240);
            comp.fill_rounded_rect_alpha(x + 15, y + 15, 10, 10, 2, theme::VIOLET, 235);
            for p in [14, 20, 26] {
                comp.fill_rect_alpha(x + p, y + 7, 2, 4, theme::AMBER, 240);
                comp.fill_rect_alpha(x + p, y + 29, 2, 4, theme::AMBER, 240);
                comp.fill_rect_alpha(x + 7, y + p, 4, 2, theme::AMBER, 240);
                comp.fill_rect_alpha(x + 29, y + p, 4, 2, theme::AMBER, 240);
            }
        }
    }
}

fn draw_dock(st: &DesktopState, comp: &mut Compositor) {
    let dock_w = 310;
    let dock_x = (st.w - dock_w) / 2;
    let dock_y = st.h - DOCK_H - DOCK_BOTTOM_MARGIN;

    comp.draw_soft_shadow(dock_x, dock_y, dock_w, DOCK_H, 16);
    comp.fill_rounded_rect_alpha(dock_x, dock_y, dock_w, DOCK_H, 16, theme::DOCK_BG, 210);
    comp.draw_rounded_border(dock_x, dock_y, dock_w, DOCK_H, 16, theme::BORDER_LIGHT, 76);

    for (i, &app) in AppId::ALL.iter().enumerate() {
        let lift = (ease_out_cubic(st.dock_hover[i]) * 10.0) as i32;
        let ix = dock_x + 22 + (i as i32) * 56;
        let iy = dock_y + 6 - lift;

        if lift > 0 {
            comp.draw_soft_shadow(ix, iy, 40, 40, 10);
        }
        draw_dock_icon(comp, app, ix, iy);

        // Glowing active dot underneath open apps
        let win = &st.windows[i];
        if win.open {
            let dot_col = if st.focused == Some(i) && !win.minimized {
                theme::CYAN
            } else {
                theme::TEXT_MUTED
            };
            comp.fill_circle_alpha(ix + 20, dock_y + DOCK_H - 5, 2, dot_col, 245);
        }

        // Floating tooltip pill above hovered dock icon
        if st.dock_hover[i] > 0.35 {
            let label = app.name();
            let tw = (label.len() as i32) * 8 + 18;
            let tx = (ix + 20 - tw / 2).clamp(8, st.w - tw - 8);
            let ty = iy - 26;
            comp.fill_rounded_rect_alpha(tx, ty, tw, 20, 6, theme::GLASS_ELEVATED, 235);
            comp.draw_rounded_border(tx, ty, tw, 20, 6, theme::CYAN, 130);
            comp.draw_text(tx + 9, ty + 6, label, theme::TEXT_BRIGHT);
        }
    }
}

fn draw_window_frame(
    win: &Window,
    is_focused: bool,
    comp: &mut Compositor,
) -> (i32, i32, i32, i32) {
    let eased = ease_out_cubic(win.anim);
    let y_off = ((1.0 - eased) * 20.0) as i32;
    let x = win.x;
    let y = win.y + y_off;
    let w = win.w;
    let h = win.h;

    // Soft drop shadow
    comp.draw_soft_shadow(x, y, w, h, WIN_RADIUS);

    // Frosted dark glass body
    comp.fill_rounded_rect_alpha(x, y, w, h, WIN_RADIUS, theme::GLASS_BG, 222);

    // Elevated frosted title bar
    comp.fill_rounded_rect_alpha(x, y, w, TITLE_BAR_H, WIN_RADIUS, theme::GLASS_ELEVATED, 236);
    comp.fill_rect_alpha(x, y + TITLE_BAR_H - 8, w, 8, theme::GLASS_ELEVATED, 236);
    comp.fill_rect_alpha(x + 1, y + TITLE_BAR_H, w - 2, 1, theme::BORDER_SUBTLE, 140);

    // macOS traffic-light buttons (red close, yellow minimize, green maximize)
    comp.fill_circle_alpha(x + 18, y + 15, 5, theme::TRAFFIC_RED, 245);
    comp.fill_circle_alpha(x + 36, y + 15, 5, theme::TRAFFIC_YELLOW, 245);
    comp.fill_circle_alpha(x + 54, y + 15, 5, theme::TRAFFIC_GREEN, 245);

    // Centered crisp window title
    comp.draw_text_centered(
        x + w / 2,
        y + 11,
        win.app.title(),
        if is_focused { theme::TEXT_BRIGHT } else { theme::TEXT_MUTED },
    );

    // Active Hyprland/Windsurf glowing cyan-to-violet border vs muted inactive border
    if is_focused {
        comp.draw_glow_border(x, y, w, h, WIN_RADIUS, theme::TEAL, theme::VIOLET);
    } else {
        comp.draw_rounded_border(x, y, w, h, WIN_RADIUS, theme::BORDER_SUBTLE, 150);
    }

    (x, y + TITLE_BAR_H + 1, w, h - TITLE_BAR_H - 1)
}

fn draw_terminal_content(
    st: &DesktopState,
    comp: &mut Compositor,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    is_focused: bool,
) {
    let pad = 12;
    let line_h = 14;
    let input_bar_h = 30;
    let avail_h = (ch - input_bar_h - pad).max(0);
    let max_lines = (avail_h / line_h) as usize;
    let start = st.term_lines.len().saturating_sub(max_lines);

    let mut y = cy + 10;
    for line in &st.term_lines[start..] {
        comp.draw_text_clipped(cx + pad, y, cx + cw - pad, &line.text, line.color);
        y += line_h;
    }

    // Bottom prompt bar inside terminal
    let iy = cy + ch - input_bar_h;
    comp.fill_rect_alpha(cx + 8, iy, cw - 16, 1, theme::BORDER_SUBTLE, 110);
    let prompt = format!("cognyx:{}> ", vfs::pwd());
    comp.draw_text(cx + pad, iy + 10, &prompt, theme::CYAN);
    let px = cx + pad + (prompt.len() as i32) * 8;
    comp.draw_text_clipped(px, iy + 10, cx + cw - pad - 10, &st.term_input, theme::TEXT_BRIGHT);

    // Blinking cursor
    if is_focused && (st.frame_count / 10) % 2 == 0 {
        let cur_x = (px + (st.term_input.len() as i32) * 8).min(cx + cw - pad - 8);
        comp.fill_rect_alpha(cur_x, iy + 9, 7, 11, theme::CYAN, 220);
    }
}

fn draw_ai_content(
    st: &DesktopState,
    comp: &mut Compositor,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    is_focused: bool,
) {
    let pad = 14;
    // Top model status banner
    comp.fill_rounded_rect_alpha(cx + pad, cy + 10, cw - pad * 2, 26, 8, rgb(15, 23, 42), 210);
    comp.draw_rounded_border(cx + pad, cy + 10, cw - pad * 2, 26, 8, theme::TEAL, 100);
    comp.fill_circle_alpha(cx + pad + 12, cy + 23, 3, theme::GREEN, 255);
    comp.draw_text_clipped(
        cx + pad + 22,
        cy + 19,
        cx + cw - pad - 8,
        "Ollama qwen3:8b  |  e1000 TCP -> 10.0.2.2:11434",
        theme::CYAN,
    );

    // Chat bubbles
    let mut y = cy + 48;
    let max_y = cy + ch - 56;
    let max_chars = ((cw - pad * 2 - 28) / 8).max(20) as usize;

    let start_msg = st.ai_messages.len().saturating_sub(6);
    for msg in &st.ai_messages[start_msg..] {
        let lines = wrap_text(&msg.text, max_chars);
        let bh = (lines.len() as i32) * 14 + 22;
        if y + bh > max_y {
            break;
        }
        let (bg, border, label, label_col) = if msg.is_user {
            (rgb(20, 42, 68), theme::CYAN, "YOU", theme::CYAN)
        } else {
            (rgb(18, 26, 48), theme::VIOLET, "COGNYX CASCADE", theme::PURPLE)
        };
        comp.fill_rounded_rect_alpha(cx + pad, y, cw - pad * 2, bh, 8, bg, 215);
        comp.draw_rounded_border(cx + pad, y, cw - pad * 2, bh, 8, border, 115);
        comp.draw_text(cx + pad + 10, y + 6, label, label_col);
        for (li, line) in lines.iter().enumerate() {
            comp.draw_text_clipped(
                cx + pad + 10,
                y + 20 + (li as i32) * 14,
                cx + cw - pad - 10,
                line,
                theme::TEXT_BRIGHT,
            );
        }
        y += bh + 8;
    }

    if st.ai_thinking && y + 28 <= max_y {
        let dots = match (st.frame_count / 4) % 4 {
            0 => "Thinking.",
            1 => "Thinking..",
            2 => "Thinking...",
            _ => "Thinking",
        };
        comp.fill_rounded_rect_alpha(cx + pad, y, 160, 26, 8, theme::VIOLET, 70);
        comp.draw_text(cx + pad + 12, y + 9, dots, theme::PURPLE);
    }

    // Bottom Windsurf-style glowing prompt input box
    let iy = cy + ch - 44;
    comp.fill_rounded_rect_alpha(cx + pad, iy, cw - pad * 2, 32, 8, rgb(15, 23, 42), 230);
    comp.draw_rounded_border(
        cx + pad,
        iy,
        cw - pad * 2,
        32,
        8,
        if is_focused { theme::CYAN } else { theme::BORDER_SUBTLE },
        180,
    );
    if st.ai_input.is_empty() {
        comp.draw_text_clipped(
            cx + pad + 12,
            iy + 12,
            cx + cw - pad - 12,
            "Ask Cognyx AI anything (Enter to send)...",
            theme::TEXT_DIM,
        );
    } else {
        comp.draw_text_clipped(
            cx + pad + 12,
            iy + 12,
            cx + cw - pad - 18,
            &st.ai_input,
            theme::TEXT_BRIGHT,
        );
    }
    if is_focused && (st.frame_count / 10) % 2 == 0 {
        let cur_x = (cx + pad + 12 + (st.ai_input.len() as i32) * 8).min(cx + cw - pad - 14);
        comp.fill_rect_alpha(cur_x, iy + 11, 7, 11, theme::CYAN, 230);
    }
}

fn draw_sysmon_content(
    st: &DesktopState,
    comp: &mut Compositor,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
) {
    let pad = 12;
    let mem = memory::stats();
    let nic = e1000::stats();
    let task_list = tasks::list();

    // Left column: Sparkline + RAM/Heap gradient bars
    let left_w = (cw - pad * 3) / 2;
    let chart_h = 62;
    let chart_x = cx + pad;
    let chart_y = cy + 10;

    comp.fill_rounded_rect_alpha(chart_x, chart_y, left_w, chart_h, 8, rgb(10, 17, 32), 215);
    comp.draw_rounded_border(chart_x, chart_y, left_w, chart_h, 8, theme::BORDER_SUBTLE, 130);
    comp.draw_text(chart_x + 8, chart_y + 6, "KERNEL ACTIVITY SPARKLINE", theme::EMERALD);

    // Draw live sparkline
    if st.spark_samples.len() >= 2 {
        let n = st.spark_samples.len();
        let gx0 = chart_x + 8;
        let gy_bot = chart_y + chart_h - 8;
        let gw = (left_w - 16).max(10);
        let gh = (chart_h - 24).max(10);
        for i in 1..n {
            let x0 = gx0 + ((i - 1) as i32 * gw) / (n - 1) as i32;
            let x1 = gx0 + (i as i32 * gw) / (n - 1) as i32;
            let y0 = gy_bot - ((st.spark_samples[i - 1] as i32 * gh) / 100);
            let y1 = gy_bot - ((st.spark_samples[i] as i32 * gh) / 100);
            comp.draw_line(x0, y0, x1, y1, theme::GREEN, 255);
            comp.draw_line(x0, y0 + 1, x1, y1 + 1, theme::TEAL, 140);
        }
    }

    // Heap & RAM animated gradient progress bars
    let bar_y = chart_y + chart_h + 10;
    let heap_pct = ((mem.heap_used * 100) / mem.heap_size.max(1)).min(100) as i32;
    let heap_lbl = format!(
        "Heap: {}/{} MiB ({}%)",
        mem.heap_used / (1024 * 1024),
        mem.heap_size / (1024 * 1024),
        heap_pct
    );
    comp.draw_text_clipped(chart_x, bar_y, chart_x + left_w, &heap_lbl, theme::TEXT_BODY);
    comp.fill_rounded_rect_alpha(chart_x, bar_y + 12, left_w, 8, 4, rgb(15, 23, 42), 230);
    let hfill = ((left_w * heap_pct) / 100).max(8);
    comp.fill_rounded_rect_gradient_h(chart_x, bar_y + 12, hfill, 8, 4, theme::TEAL, theme::VIOLET, 255);

    let ram_pct = ((mem.allocated_frames * 100) / mem.total_usable_frames.max(1)).min(100) as i32;
    let ram_lbl = format!(
        "RAM: {} MiB ({} frames)",
        mem.total_usable_bytes / (1024 * 1024),
        mem.allocated_frames
    );
    comp.draw_text_clipped(chart_x, bar_y + 28, chart_x + left_w, &ram_lbl, theme::TEXT_BODY);
    comp.fill_rounded_rect_alpha(chart_x, bar_y + 40, left_w, 8, 4, rgb(15, 23, 42), 230);
    let rfill = ((left_w * ram_pct) / 100).max(8);
    comp.fill_rounded_rect_gradient_h(chart_x, bar_y + 40, rfill, 8, 4, theme::EMERALD, theme::CYAN, 255);

    // Right column: Live scheduler ps table + e1000 counters
    let rx = chart_x + left_w + pad;
    let rw = cw - left_w - pad * 3;
    comp.fill_rounded_rect_alpha(rx, chart_y, rw, ch - 20, 8, rgb(10, 17, 32), 215);
    comp.draw_rounded_border(rx, chart_y, rw, ch - 20, 8, theme::BORDER_SUBTLE, 130);
    comp.draw_text(rx + 8, chart_y + 6, "SCHEDULER & e1000 NIC", theme::CYAN);

    let mut ty = chart_y + 22;
    for t in task_list.iter().take(6) {
        if ty + 14 > cy + ch - 36 {
            break;
        }
        let line = format!("{:>2} {:<11} {:<5} {:>4}t", t.pid, t.name, t.state.as_str(), t.ticks);
        comp.draw_text_clipped(rx + 8, ty, rx + rw - 8, &line, theme::TEXT_BODY);
        ty += 14;
    }

    let net_y = cy + ch - 30;
    let net_str = format!("e1000 RX:{} TX:{} pkts", nic.rx_packets, nic.tx_packets);
    comp.draw_text_clipped(rx + 8, net_y, rx + rw - 8, &net_str, theme::GREEN);
}

fn draw_files_content(
    st: &DesktopState,
    comp: &mut Compositor,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
) {
    let pad = 10;
    let side_w = 122;
    let list_w = 228;

    // Sidebar: Places
    comp.fill_rounded_rect_alpha(cx + pad, cy + pad, side_w, ch - pad * 2, 8, rgb(10, 17, 32), 215);
    comp.draw_text(cx + pad + 10, cy + pad + 8, "PLACES", theme::TEXT_DIM);

    let places = [
        ("/", "/  Root"),
        ("/home", "/home Disk"),
        ("/proc", "/proc Live"),
        ("/etc", "/etc  Conf"),
        ("/bin", "/bin  ELFs"),
    ];
    for (i, (dir, label)) in places.iter().enumerate() {
        let py = cy + pad + 24 + (i as i32) * 26;
        let active = st.files_dir == *dir;
        if active {
            comp.fill_rounded_rect_alpha(cx + pad + 6, py, side_w - 12, 22, 6, theme::TEAL, 65);
            comp.draw_rounded_border(cx + pad + 6, py, side_w - 12, 22, 6, theme::CYAN, 150);
        }
        comp.draw_text(
            cx + pad + 12,
            py + 7,
            label,
            if active { theme::TEXT_BRIGHT } else { theme::TEXT_MUTED },
        );
    }

    // Middle pane: Directory listing
    let lx = cx + pad + side_w + 8;
    comp.fill_rounded_rect_alpha(lx, cy + pad, list_w, ch - pad * 2, 8, rgb(10, 17, 32), 215);
    comp.draw_text(lx + 10, cy + pad + 8, &format!("DIR: {}", st.files_dir), theme::CYAN);

    let entries = vfs::ls(Some(&st.files_dir)).unwrap_or_default();
    for (i, ent) in entries.iter().enumerate().take(16) {
        let ry = cy + pad + 24 + (i as i32) * 24;
        if ry + 20 > cy + ch - pad {
            break;
        }
        if i == st.files_selected {
            comp.fill_rounded_rect_alpha(lx + 6, ry, list_w - 12, 20, 5, theme::VIOLET, 80);
            comp.draw_rounded_border(lx + 6, ry, list_w - 12, 20, 5, theme::PURPLE, 140);
        }
        let icon = if ent.is_dir { "[D]" } else { "[F]" };
        let col = if ent.is_dir { theme::CYAN } else { theme::TEXT_BODY };
        let row_txt = format!("{} {} ({}B)", icon, ent.name, ent.size);
        comp.draw_text_clipped(lx + 10, ry + 6, lx + list_w - 8, &row_txt, col);
    }

    // Right pane: Live file preview
    let px = lx + list_w + 8;
    let pw = (cx + cw - pad) - px;
    if pw > 80 {
        comp.fill_rounded_rect_alpha(px, cy + pad, pw, ch - pad * 2, 8, rgb(10, 17, 32), 215);
        comp.draw_text_clipped(px + 10, cy + pad + 8, px + pw - 8, &st.files_preview_name, theme::GREEN);
        comp.fill_rect_alpha(px + 8, cy + pad + 22, pw - 16, 1, theme::BORDER_SUBTLE, 110);
        for (i, line) in st.files_preview_lines.iter().enumerate().take(24) {
            let py = cy + pad + 30 + (i as i32) * 14;
            if py + 12 > cy + ch - pad {
                break;
            }
            comp.draw_text_clipped(px + 10, py, px + pw - 8, line, theme::TEXT_BODY);
        }
    }
}

fn draw_kernel_elf_content(
    st: &DesktopState,
    comp: &mut Compositor,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
) {
    let pad = 14;
    let ci = cpu::info();
    let nic = e1000::stats();

    comp.draw_text(cx + pad, cy + 12, "HARDWARE & KERNEL SUBSYSTEMS", theme::CYAN);
    comp.draw_text_clipped(cx + pad, cy + 30, cx + cw - pad, &format!("CPU: {}", ci.brand), theme::TEXT_BODY);
    comp.draw_text_clipped(cx + pad, cy + 46, cx + cw - pad, &format!("Vendor: {}  |  Arch: x86_64", ci.vendor), theme::TEXT_MUTED);
    comp.draw_text_clipped(
        cx + pad,
        cy + 62,
        cx + cw - pad,
        &format!("NIC: Intel e1000 ({})", net::format_mac(nic.mac)),
        theme::GREEN,
    );
    comp.draw_text_clipped(cx + pad, cy + 78, cx + cw - pad, "Disk: CognyxFS Persistent ATA0 (/home)", theme::AMBER);

    // Ring 3 ELF log card
    let ly = cy + 104;
    let lh = (ch - 166).max(80);
    comp.fill_rounded_rect_alpha(cx + pad, ly, cw - pad * 2, lh, 8, rgb(10, 17, 32), 215);
    comp.draw_rounded_border(cx + pad, ly, cw - pad * 2, lh, 8, theme::VIOLET, 130);
    for (i, (col, line)) in st.elf_log.iter().enumerate() {
        let ty = ly + 12 + (i as i32) * 16;
        if ty + 14 > ly + lh {
            break;
        }
        comp.draw_text_clipped(cx + pad + 10, ty, cx + cw - pad - 10, line, *col);
    }

    // Glowing action button
    let by = cy + ch - 46;
    comp.fill_rounded_rect_gradient_h(cx + pad, by, cw - pad * 2, 32, 8, theme::TEAL, theme::VIOLET, 240);
    comp.draw_rounded_border(cx + pad, by, cw - pad * 2, 32, 8, theme::TEXT_BRIGHT, 140);
    comp.draw_text_centered(cx + cw / 2, by + 12, "Run /bin/hello (Ring 3 ELF64)", theme::TEXT_BRIGHT);
}

fn draw_spotlight_palette(st: &DesktopState, comp: &mut Compositor) {
    if !st.palette_open {
        return;
    }
    // Subtle backdrop dim
    comp.fill_rect_alpha(0, TOP_BAR_H, st.w, st.h - TOP_BAR_H, rgb(2, 6, 14), 120);

    let eased = ease_out_cubic(st.palette_anim);
    let pw = 560;
    let ph = 330;
    let px = (st.w - pw) / 2;
    let py = 130 + ((1.0 - eased) * 18.0) as i32;

    comp.draw_soft_shadow(px, py, pw, ph, 14);
    comp.fill_rounded_rect_alpha(px, py, pw, ph, 14, theme::GLASS_ELEVATED, 242);
    comp.draw_glow_border(px, py, pw, ph, 14, theme::CYAN, theme::VIOLET);

    // Search input box
    comp.fill_rounded_rect_alpha(px + 14, py + 14, pw - 28, 36, 8, rgb(8, 13, 25), 235);
    comp.draw_rounded_border(px + 14, py + 14, pw - 28, 36, 8, theme::CYAN, 160);
    comp.fill_circle_alpha(px + 30, py + 32, 4, theme::CYAN, 255);
    if st.palette_query.is_empty() {
        comp.draw_text(
            px + 44,
            py + 28,
            "Type app name, command, or 'ask <question>'...",
            theme::TEXT_DIM,
        );
    } else {
        comp.draw_text(px + 44, py + 28, &st.palette_query, theme::TEXT_BRIGHT);
    }

    // Filtered actions list
    let actions = st.palette_actions();
    let list_y = py + 62;
    if actions.is_empty() {
        comp.draw_text(
            px + 24,
            list_y + 16,
            "Press Enter to run in Terminal (or prefix with 'ask ' for Cognyx AI)",
            theme::PURPLE,
        );
    } else {
        for (i, (name, desc)) in actions.iter().enumerate().take(8) {
            let ry = list_y + (i as i32) * 30;
            let sel = i == st.palette_selected;
            if sel {
                comp.fill_rounded_rect_gradient_h(
                    px + 14,
                    ry,
                    pw - 28,
                    26,
                    6,
                    rgb(14, 116, 144),
                    rgb(91, 33, 182),
                    200,
                );
            }
            comp.draw_text(
                px + 24,
                ry + 9,
                name,
                if sel { theme::TEXT_BRIGHT } else { theme::TEXT_BODY },
            );
            comp.draw_text_clipped(
                px + 224,
                ry + 9,
                px + pw - 20,
                desc,
                if sel { rgb(224, 242, 254) } else { theme::TEXT_MUTED },
            );
        }
    }

    // Footer hint
    comp.draw_text(
        px + 20,
        py + ph - 20,
        "Enter: Execute  |  Up/Down: Navigate  |  Esc: Close",
        theme::TEXT_DIM,
    );
}

fn render_desktop(st: &DesktopState, comp: &mut Compositor) {
    // 1. Fast memcpy of pre-rendered Aurora Mesh Wallpaper
    comp.clear_with_wallpaper();

    // 2. Top frosted menu bar
    draw_top_bar(st, comp);

    // 3. Floating windows on active workspace in z-order (back -> front)
    for &idx in &st.z_order {
        let win = &st.windows[idx];
        if !win.open || win.minimized || win.workspace != st.workspace {
            continue;
        }
        let is_focused = st.focused == Some(idx) && !st.palette_open;
        let (cx, cy, cw, ch) = draw_window_frame(win, is_focused, comp);
        match win.app {
            AppId::Terminal => draw_terminal_content(st, comp, cx, cy, cw, ch, is_focused),
            AppId::CognyxAi => draw_ai_content(st, comp, cx, cy, cw, ch, is_focused),
            AppId::SysMon => draw_sysmon_content(st, comp, cx, cy, cw, ch),
            AppId::Files => draw_files_content(st, comp, cx, cy, cw, ch),
            AppId::KernelElf => draw_kernel_elf_content(st, comp, cx, cy, cw, ch),
        }
    }

    // 4. Floating bottom macOS dock
    draw_dock(st, comp);

    // 5. Spotlight / Cascade Command Palette overlay (if open)
    draw_spotlight_palette(st, comp);

    // 6. Crisp anti-aliased arrow mouse cursor
    let (mx, my, _) = mouse::position();
    comp.draw_cursor(mx, my);
}

/// Boot into the animated splash screen and then the interactive Cognyx OS v0.4.0 Desktop.
pub fn run_with_splash() {
    run_internal(true);
}

/// Enter the interactive Cognyx OS v0.4.0 Desktop directly (from TTY 'desktop' command).
pub fn run() {
    run_internal(false);
}

fn run_internal(show_splash: bool) {
    let (w, h) = fb::resolution();
    if w == 0 || h == 0 {
        crate::serial_println!("[DESKTOP] No framebuffer available; staying on serial shell");
        return;
    }

    crate::serial_println!(
        "[DESKTOP] Initializing Cognyx OS v0.4.0 Aurora Compositor ({}x{})",
        w,
        h
    );
    let mut comp = Compositor::new(w, h);

    if show_splash {
        run_boot_splash(&mut comp);
    }

    let mut st = DesktopState::new(w as i32, h as i32);
    crate::serial_println!(
        "[DESKTOP] Cognyx OS v0.4.0 Desktop ready (F2/Tab=Spotlight, Alt+1/2/3=Workspaces, F1=TTY)"
    );

    let mut keyboard: Keyboard<layouts::Us104Key, ScancodeSet1> = Keyboard::new(
        ScancodeSet1::new(),
        layouts::Us104Key,
        HandleControl::MapLettersToUnicode,
    );

    let mut last_tick = interrupts::ticks();
    render_desktop(&st, &mut comp);
    comp.present();

    loop {
        tasks::tick_run();
        net::poll_background();

        let mut dirty = false;

        // 1. Poll COM1 serial input (lets serial users type into Terminal/AI/Spotlight seamlessly)
        while let Some(b) = serial::try_read_byte() {
            st.handle_char(b as char, &mut comp);
            dirty = true;
        }

        // 2. Poll PS/2 keyboard input
        while let Some(sc) = interrupts::pop_scancode() {
            if let Ok(Some(key_event)) = keyboard.add_byte(sc) {
                let is_down = key_event.state == pc_keyboard::KeyState::Down;
                match key_event.code {
                    KeyCode::LAlt | KeyCode::RAlt2 => {
                        st.alt_held = is_down;
                    }
                    KeyCode::F1 if is_down => {
                        st.exit_to_tty = true;
                    }
                    KeyCode::F2 if is_down => {
                        st.palette_open = !st.palette_open;
                        st.palette_anim = 0.0;
                        st.palette_selected = 0;
                        dirty = true;
                    }
                    KeyCode::F3 if is_down => {
                        st.switch_workspace(0);
                        dirty = true;
                    }
                    KeyCode::F4 if is_down => {
                        st.switch_workspace(1);
                        dirty = true;
                    }
                    KeyCode::F5 if is_down => {
                        st.switch_workspace(2);
                        dirty = true;
                    }
                    KeyCode::ArrowUp if is_down && st.palette_open => {
                        st.palette_selected = st.palette_selected.saturating_sub(1);
                        dirty = true;
                    }
                    KeyCode::ArrowDown if is_down && st.palette_open => {
                        let max_i = st.palette_actions().len().saturating_sub(1);
                        st.palette_selected = (st.palette_selected + 1).min(max_i);
                        dirty = true;
                    }
                    _ => {
                        if let Some(DecodedKey::Unicode(ch)) = keyboard.process_keyevent(key_event) {
                            if st.alt_held && (ch == '1' || ch == '2' || ch == '3') {
                                st.switch_workspace((ch as u8 - b'1') as usize);
                            } else {
                                st.handle_char(ch, &mut comp);
                            }
                            dirty = true;
                        }
                    }
                }
            }
        }

        // 3. Poll PS/2 mouse
        let (mx, my, mbtn) = mouse::position();
        st.handle_mouse(mx, my, mbtn, &mut comp);

        if st.exit_to_tty {
            fb::clear();
            crate::serial_println!("[DESKTOP] Switched to TTY console (type 'desktop' to return)");
            return;
        }

        // 4. Advance animations & re-render smoothly (~18 FPS on PIT ticks or immediately on input)
        let now = interrupts::ticks();
        if dirty || now != last_tick {
            last_tick = now;
            st.tick_animations();
            render_desktop(&st, &mut comp);
            comp.present();
        }

        x86_64::instructions::hlt();
    }
}
