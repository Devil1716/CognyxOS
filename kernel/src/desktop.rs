use alloc::format;
use pc_keyboard::{layouts, DecodedKey, HandleControl, Keyboard, ScancodeSet1};

use crate::fb::Color;
use crate::{cpu, diskfs, e1000, fb, interrupts, memory, mouse, net, pci, rtc, serial, syscall, tasks};

fn draw_panel(x: usize, y: usize, w: usize, h: usize, title: &str, accent: Color) {
    let panel_bg = Color { r: 15, g: 23, b: 42 };
    let title_bg = Color { r: 22, g: 34, b: 60 };
    fb::fill_rect_global(x, y, w, h, panel_bg);
    fb::fill_rect_global(x, y, w, 28, title_bg);
    fb::fill_rect_global(x, y, w, 2, accent);
    fb::draw_rect_outline_global(x, y, w, h, Color { r: 51, g: 65, b: 85 });
    fb::draw_text_at(x + 12, y + 10, title, accent, title_bg);
}

fn render_desktop() {
    let (w, h) = fb::resolution();
    if w < 640 || h < 400 {
        return;
    }

    // Background
    fb::fill_rect_global(0, 0, w, h, Color::BG);

    // Top bar
    let top_h = 40;
    fb::fill_rect_global(0, 0, w, top_h, Color::HEADER_BG);
    fb::fill_rect_global(0, top_h, w, 2, Color::ACCENT);
    let top_title = format!(
        "COGNYX OS v0.3.0 DESKTOP   |   x86_64 Bare-Metal   |   {} UTC   |   [ESC / Q] Shell",
        rtc::format_time_short()
    );
    fb::draw_text_at(16, 16, &top_title, Color::ACCENT, Color::HEADER_BG);

    let pad = 16;
    let footer_h = 34;
    let grid_top = top_h + 14;
    let grid_h = h.saturating_sub(grid_top + footer_h + pad);
    let col_w = (w.saturating_sub(pad * 3)) / 2;
    let row_h = (grid_h.saturating_sub(pad)) / 2;

    let x1 = pad;
    let x2 = pad * 2 + col_w;
    let y1 = grid_top;
    let y2 = grid_top + row_h + pad;
    let panel_bg = Color { r: 15, g: 23, b: 42 };

    // Panel 1: System & Memory
    draw_panel(x1, y1, col_w, row_h, "SYSTEM & MEMORY", Color::ACCENT);
    let mem = memory::stats();
    let cpu_info = cpu::info();
    let uptime_s = interrupts::ticks() / 18;
    let ram_mib = mem.total_usable_bytes / (1024 * 1024);
    let heap_pct = if mem.heap_size > 0 {
        (mem.heap_used * 100) / mem.heap_size
    } else {
        0
    };
    fb::draw_text_at(x1 + 14, y1 + 42, &format!("CPU: {}", cpu_info.brand), Color::TEXT, panel_bg);
    fb::draw_text_at(x1 + 14, y1 + 60, &format!("RAM: {} MiB usable ({} frames)", ram_mib, mem.total_usable_frames), Color::TEXT, panel_bg);
    fb::draw_text_at(x1 + 14, y1 + 78, &format!("Heap: {} / {} KiB ({}%)", mem.heap_used / 1024, mem.heap_size / 1024, heap_pct), Color::GREEN, panel_bg);
    // Progress bar for heap
    let bar_w = col_w.saturating_sub(28);
    fb::fill_rect_global(x1 + 14, y1 + 96, bar_w, 12, Color { r: 30, g: 41, b: 59 });
    let fill_w = (bar_w * heap_pct.min(100)) / 100;
    fb::fill_rect_global(x1 + 14, y1 + 96, fill_w.max(4), 12, Color::GREEN);
    fb::draw_text_at(x1 + 14, y1 + 122, &format!("Uptime: {}s  ({} PIT ticks)", uptime_s, interrupts::ticks()), Color::MUTED, panel_bg);
    fb::draw_text_at(
        x1 + 14,
        y1 + 140,
        &format!("Syscalls: {} total  |  Ring 3: {}", syscall::total_syscalls(), syscall::ring3_syscalls()),
        Color::PURPLE,
        panel_bg,
    );
    fb::draw_text_at(
        x1 + 14,
        y1 + 158,
        &format!("PCI Devices: {}  |  PS/2 Mouse: {}", pci::devices().len(), if mouse::is_ready() { "Active" } else { "Off" }),
        Color::MUTED,
        panel_bg,
    );

    // Panel 2: Scheduler & Tasks
    draw_panel(x2, y1, col_w, row_h, "SCHEDULER & TASKS", Color::GREEN);
    fb::draw_text_at(x2 + 14, y1 + 40, "PID   NAME           STATE      TICKS", Color::MUTED, panel_bg);
    let task_list = tasks::list();
    for (idx, t) in task_list.iter().take(9).enumerate() {
        let line = format!("{:<5} {:<14} {:<10} {}", t.pid, t.name, t.state.as_str(), t.ticks);
        let col = if t.pid == 2 { Color::ACCENT } else { Color::TEXT };
        fb::draw_text_at(x2 + 14, y1 + 58 + idx * 16, &line, col, panel_bg);
    }

    // Panel 3: Network (Intel e1000)
    draw_panel(x1, y2, col_w, row_h, "NETWORK (INTEL e1000)", Color::AMBER);
    let nic = e1000::stats();
    if nic.present {
        let link = if nic.link_up { "UP (1000 Mbps)" } else { "DOWN" };
        fb::draw_text_at(x1 + 14, y2 + 42, &format!("NIC: Intel 82540EM  [{}]", link), Color::GREEN, panel_bg);
        fb::draw_text_at(x1 + 14, y2 + 62, &format!("MAC: {}", net::format_mac(nic.mac)), Color::TEXT, panel_bg);
        fb::draw_text_at(x1 + 14, y2 + 82, &format!("IPv4: {}/24   GW: {}", net::format_ip(net::LOCAL_IP), net::format_ip(net::GATEWAY_IP)), Color::TEXT, panel_bg);
        fb::draw_text_at(x1 + 14, y2 + 104, &format!("RX: {} pkts  ({} bytes)", nic.rx_packets, nic.rx_bytes), Color::ACCENT, panel_bg);
        fb::draw_text_at(x1 + 14, y2 + 124, &format!("TX: {} pkts  ({} bytes)", nic.tx_packets, nic.tx_bytes), Color::ACCENT, panel_bg);
        fb::draw_text_at(x1 + 14, y2 + 150, "AI Bridge: TCP -> 10.0.2.2:11434 (Ollama qwen3:8b)", Color::PURPLE, panel_bg);
    } else {
        fb::draw_text_at(x1 + 14, y2 + 42, "No Intel e1000 NIC detected on PCI bus.", Color::RED, panel_bg);
    }

    // Panel 4: Storage & Userspace
    draw_panel(x2, y2, col_w, row_h, "STORAGE & RING-3 USERSPACE", Color::PURPLE);
    let fs_info = diskfs::stats();
    if fs_info.mounted {
        fb::draw_text_at(x2 + 14, y2 + 42, &format!("Disk: CognyxFS mounted at /home ({})", fs_info.drive_model), Color::GREEN, panel_bg);
        fb::draw_text_at(x2 + 14, y2 + 62, &format!("Capacity: {} KiB  |  Files: {}", (fs_info.total_sectors as usize * 512) / 1024, fs_info.used_entries), Color::TEXT, panel_bg);
    } else {
        fb::draw_text_at(x2 + 14, y2 + 42, "Disk: /home on tmpfs (no ATA0 Slave)", Color::AMBER, panel_bg);
    }
    fb::draw_text_at(x2 + 14, y2 + 92, "ELF64 Loader: Active (PT_LOAD + USER_ACCESSIBLE)", Color::TEXT, panel_bg);
    fb::draw_text_at(x2 + 14, y2 + 112, "Userspace Binaries: /bin/hello (Ring 3 CPL=3)", Color::ACCENT, panel_bg);
    let cs = syscall::last_ring3_cs();
    let r3_status = if cs != 0 {
        format!("Last Ring-3 CS: {:#x} (CPL={})", cs, cs & 3)
    } else {
        "Run 'elf-test' in shell to execute /bin/hello".into()
    };
    fb::draw_text_at(x2 + 14, y2 + 132, &r3_status, Color::GREEN, panel_bg);

    // Bottom status bar + live mouse position
    let (mx, my, mbtn) = mouse::position();
    let fy = h.saturating_sub(footer_h);
    fb::fill_rect_global(0, fy, w, footer_h, Color::HEADER_BG);
    fb::fill_rect_global(0, fy, w, 1, Color::ACCENT);
    let footer = format!(
        "  Cognyx OS v0.3.0  |  Mouse: ({}, {}) btn={:#x}  |  Press ESC or Q to return to cognyx> shell",
        mx, my, mbtn
    );
    fb::draw_text_at(12, fy + 12, &footer, Color::TEXT, Color::HEADER_BG);

    // Draw crisp arrow cursor at (mx, my)
    fb::draw_cursor(mx as usize, my as usize);
}

pub fn run() {
    crate::serial_println!("[DESKTOP] Entered Cognyx OS v0.3.0 Desktop Mode (press ESC or Q to exit)");
    render_desktop();

    let mut keyboard: Keyboard<layouts::Us104Key, ScancodeSet1> = Keyboard::new(
        ScancodeSet1::new(),
        layouts::Us104Key,
        HandleControl::Ignore,
    );
    let mut last_render = interrupts::ticks();
    let mut last_mouse = mouse::position();

    loop {
        tasks::tick_run();
        net::poll_background();

        // Check serial input
        while let Some(b) = serial::try_read_byte() {
            if b == 0x1B || b == b'q' || b == b'Q' {
                fb::clear();
                crate::serial_println!("[DESKTOP] Returned to shell");
                return;
            }
        }

        // Check PS/2 keyboard input
        while let Some(sc) = interrupts::pop_scancode() {
            if let Ok(Some(key_event)) = keyboard.add_byte(sc) {
                if let Some(DecodedKey::Unicode(ch)) = keyboard.process_keyevent(key_event) {
                    if ch == '\x1b' || ch == 'q' || ch == 'Q' {
                        fb::clear();
                        crate::serial_println!("[DESKTOP] Returned to shell");
                        return;
                    }
                }
            }
        }

        let now = interrupts::ticks();
        let cur_mouse = mouse::position();
        if now.saturating_sub(last_render) >= 18 || cur_mouse != last_mouse {
            render_desktop();
            last_render = now;
            last_mouse = cur_mouse;
        }

        x86_64::instructions::hlt();
    }
}
