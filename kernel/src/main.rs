#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]

extern crate alloc;

mod ata;
mod compositor;
mod cpu;
mod desktop;
mod diskfs;
mod dmesg;
mod e1000;
mod elf;
mod fb;
mod gdt;
mod interrupts;
mod ipc;
mod memory;
mod mouse;
mod net;
mod pci;
mod rtc;
mod serial;
mod shell;
mod syscall;
mod tasks;
mod vfs;

use alloc::format;
use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::{entry_point, BootInfo};
use core::panic::PanicInfo;
use x86_64::VirtAddr;

use crate::fb::Color;

pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

fn log_ok(msg: &str) {
    dmesg::log("OK", msg);
    serial_print!("[ OK ] ");
    fb::print_colored(Color::GREEN, "[ OK ] ");
    kprintln!("{}", msg);
}

fn log_info(msg: &str) {
    dmesg::log("INFO", msg);
    serial_print!("[INFO] ");
    fb::print_colored(Color::ACCENT, "[INFO] ");
    kprintln!("{}", msg);
}

fn log_warn(msg: &str) {
    dmesg::log("WARN", msg);
    serial_print!("[WARN] ");
    fb::print_colored(Color::AMBER, "[WARN] ");
    kprintln!("{}", msg);
}

fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // 1. Early serial console (COM1)
    serial::init();
    serial_println!("");
    serial_println!("============================================================");
    serial_println!("  COGNYX OS v0.4.0-baremetal (x86_64-unknown-none)");
    serial_println!("  Booting standalone Unix-inspired Rust kernel...");
    serial_println!("============================================================");

    // 2. Native linear framebuffer
    let fb_res = if let Some(fb) = boot_info.framebuffer.as_mut() {
        Some(fb::init(fb))
    } else {
        None
    };

    let banner = r#"   ______ ____   ______ _   ____  __ _  __    ____  _____
  / ____// __ \ / ____// | / /\ \/ /| |/ /   / __ \/ ___/
 / /    / / / // / __ /  |/ /  \  / |   /   / / / /\__ \
/ /___ / /_/ // /_/ // /|  /   / / /   |   / /_/ /___/ /
\____/ \____/ \____//_/ |_/   /_/ /_/|_|   \____//____/
"#;
    fb::print_colored(Color::ACCENT, banner);
    kprintln!("Cognyx OS v0.4.0-baremetal | Standalone x86_64 Kernel");

    if let Some((w, h)) = fb_res {
        dmesg::log("OK", "Framebuffer initialized");
        serial_println!("[ OK ] Framebuffer initialized ({}x{})", w, h);
        fb::print_colored(Color::GREEN, "[ OK ] ");
        fb::_print(format_args!("Framebuffer initialized ({}x{})\n", w, h));
    } else {
        log_info("No framebuffer provided; running on COM1 serial console");
    }

    // 3. GDT & TSS (with Ring 3 user segments & Ring 0 privilege stack)
    gdt::init();
    log_ok("GDT and TSS loaded (Ring 0/3 segments + double-fault IST)");

    // 4. IDT (including DPL=3 int 0x80 syscall gate & IRQ12 mouse) & 8259 PIC
    interrupts::init_idt();
    interrupts::init_pics();
    log_ok("IDT (Ring 3 int 0x80 gate + IRQ12) and 8259 PIC initialized");

    // 5. Memory management: FrameAllocator + OffsetPageTable + 2 MiB Heap + Global Manager
    let phys_offset = VirtAddr::new(
        boot_info
            .physical_memory_offset
            .into_option()
            .expect("bootloader must map physical memory"),
    );
    let mut mapper = unsafe { memory::init_offset_page_table(phys_offset) };
    let mut frame_allocator =
        unsafe { memory::BootInfoFrameAllocator::init(&boot_info.memory_regions) };
    memory::init_heap(&mut mapper, &mut frame_allocator).expect("kernel heap initialization failed");
    memory::install_global_manager(mapper, frame_allocator, phys_offset);

    let st = memory::stats();
    let ram_mib = st.total_usable_bytes / (1024 * 1024);
    log_ok(&format!(
        "Memory ready: {} MiB usable RAM ({} frames), {} KiB heap",
        ram_mib,
        st.total_usable_frames,
        st.heap_size / 1024
    ));

    // 6. Hardware drivers: CPUID, CMOS RTC, PS/2 Mouse, PCI bus, Intel e1000 NIC, ATA PIO
    let cpu_info = cpu::info();
    log_ok(&format!("CPU: {} ({})", cpu_info.brand, cpu_info.vendor));

    let rtc_now = rtc::format_utc();
    log_ok(&format!("CMOS RTC: {}", rtc_now));

    let (sw, sh) = fb_res.unwrap_or((1280, 720));
    mouse::init(sw, sh);
    log_ok("PS/2 Mouse initialized (IRQ12)");

    let pci_count = pci::enumerate();
    log_ok(&format!("PCI bus enumerated: {} devices found", pci_count));

    match e1000::init() {
        Ok(mac) => {
            log_ok(&format!(
                "Intel e1000 NIC ready: MAC={} IP={}/24 GW={}",
                net::format_mac(mac),
                net::format_ip(net::LOCAL_IP),
                net::format_ip(net::GATEWAY_IP)
            ));
        }
        Err(e) => {
            log_warn(&format!("Intel e1000 NIC unavailable: {}", e));
        }
    }

    if let Some(master) = ata::identify(false) {
        log_info(&format!(
            "ATA0 Master (boot): {} ({} sectors)",
            master.model, master.sectors
        ));
    }
    match diskfs::init() {
        Ok((formatted, model, sectors)) => {
            let kib = (sectors as usize * 512) / 1024;
            let state = if formatted { "formatted new" } else { "mounted existing" };
            log_ok(&format!(
                "CognyxFS {} on ATA0 Slave '{}' ({} KiB) -> /home",
                state, model, kib
            ));
        }
        Err(e) => {
            log_warn(&format!("ATA0 Slave diskfs unavailable ({}); /home using tmpfs", e));
        }
    }

    // 7. VFS (with /bin/hello ELF64 binary) & Scheduler
    vfs::init();
    log_ok("VFS mounted: / (tmpfs), /bin (ELF64), /home (cognyxfs), /proc, /dev, /etc, /tmp");

    tasks::init();
    log_ok("Kernel scheduler active (swapper, init, cognyx-sh, sys-monitor, kheartbeat, kdiskd)");

    // 8. Enable hardware interrupts & run int 0x80 syscall self-test
    x86_64::instructions::interrupts::enable();
    let test_pid = syscall::sys_getpid();
    let test_mem = syscall::sys_meminfo_kib();
    log_ok(&format!(
        "Syscall int 0x80 self-test passed (pid={}, mem={} KiB)",
        test_pid, test_mem
    ));

    let header = format!(
        "COGNYX OS v0.4.0  |  RAM: {} MiB  |  Tasks: {}  |  IP: 10.0.2.15  |  {}",
        ram_mib,
        tasks::list().len(),
        rtc::format_time_short()
    );
    fb::update_header(&header);

    kprintln!("");
    fb::print_colored(Color::GREEN, "Cognyx OS v0.4.0 ready. ");
    serial_print!("Cognyx OS v0.4.0 ready. ");
    kprintln!("Try: ifconfig, ping 10.0.2.2, elf-test, ask <prompt>, desktop, help");
    kprintln!("");

    // Boot directly into the interactive Cognyx OS v0.4.0 Aurora Desktop!
    // Pressing F1 (or clicking TTY / running 'tty') drops to the classic console below.
    if fb_res.is_some() {
        desktop::run_with_splash();
    }

    let mut sh = shell::Shell::new();
    sh.print_prompt();

    loop {
        tasks::tick_run();
        net::poll_background();
        sh.poll_once();
        x86_64::instructions::hlt();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    x86_64::instructions::interrupts::disable();
    serial_println!("");
    serial_println!("!!! KERNEL PANIC !!!");
    serial_println!("{}", info);
    fb::print_colored(Color::RED, "\n!!! KERNEL PANIC !!!\n");
    fb::_print(format_args!("{}\n", info));
    loop {
        x86_64::instructions::hlt();
    }
}
