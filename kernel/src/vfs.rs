use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::{cpu, diskfs, fb, interrupts, memory, pci, rtc, serial, tasks};

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: usize,
    pub kind: &'static str,
}

#[derive(Clone)]
enum RamNode {
    Dir,
    File(Vec<u8>),
}

struct VfsState {
    cwd: String,
    ram_nodes: BTreeMap<String, RamNode>,
}

static VFS: Mutex<VfsState> = Mutex::new(VfsState {
    cwd: String::new(),
    ram_nodes: BTreeMap::new(),
});

pub fn init() {
    let mut vfs = VFS.lock();
    vfs.cwd = String::from("/");
    vfs.ram_nodes.clear();
    for dir in ["/", "/bin", "/etc", "/home", "/tmp", "/dev", "/proc"] {
        vfs.ram_nodes.insert(String::from(dir), RamNode::Dir);
    }
    vfs.ram_nodes.insert(
        String::from("/bin/hello"),
        RamNode::File(crate::elf::build_hello_elf()),
    );
    vfs.ram_nodes.insert(
        String::from("/etc/hostname"),
        RamNode::File(b"cognyx\n".to_vec()),
    );
    vfs.ram_nodes.insert(
        String::from("/etc/os-release"),
        RamNode::File(
            b"NAME=\"Cognyx OS\"\nVERSION=\"0.3.0-baremetal\"\nID=cognyx\nARCH=x86_64\nKERNEL=cognyx-kernel\n"
                .to_vec(),
        ),
    );
    vfs.ram_nodes.insert(
        String::from("/etc/motd"),
        RamNode::File(
            b"Welcome to Cognyx OS v0.3.0-baremetal (x86_64)\nType 'help' for available Unix-style commands.\n"
                .to_vec(),
        ),
    );
}

pub fn pwd() -> String {
    let vfs = VFS.lock();
    if vfs.cwd.is_empty() {
        String::from("/")
    } else {
        vfs.cwd.clone()
    }
}

pub fn resolve_path(input: &str) -> String {
    let base = if input.starts_with('/') {
        String::from("/")
    } else {
        pwd()
    };

    let mut stack: Vec<&str> = Vec::new();
    if !input.starts_with('/') {
        for part in base.split('/') {
            if !part.is_empty() {
                stack.push(part);
            }
        }
    }
    for part in input.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }

    if stack.is_empty() {
        String::from("/")
    } else {
        let mut out = String::new();
        for p in stack {
            out.push('/');
            out.push_str(p);
        }
        out
    }
}

fn home_rel(abs: &str) -> Option<&str> {
    if abs == "/home" {
        Some("")
    } else if let Some(rest) = abs.strip_prefix("/home/") {
        Some(rest)
    } else {
        None
    }
}

fn parent_of(abs: &str) -> String {
    if abs == "/" {
        return String::from("/");
    }
    match abs.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(idx) => String::from(&abs[..idx]),
    }
}

pub fn is_dir(path: &str) -> bool {
    let abs = resolve_path(path);
    if matches!(abs.as_str(), "/" | "/etc" | "/home" | "/tmp" | "/dev" | "/proc") {
        return true;
    }
    if let Some(rel) = home_rel(&abs) {
        if diskfs::is_mounted() {
            return diskfs::exists_dir(rel);
        }
    }
    let vfs = VFS.lock();
    matches!(vfs.ram_nodes.get(&abs), Some(RamNode::Dir))
}

pub fn cd(path: &str) -> Result<String, &'static str> {
    let abs = resolve_path(path);
    if !is_dir(&abs) {
        return Err("not a directory");
    }
    VFS.lock().cwd = abs.clone();
    Ok(abs)
}

fn proc_read(name: &str) -> Option<String> {
    match name {
        "version" => {
            let c = cpu::info();
            Some(format!(
                "Cognyx OS version 0.3.0-baremetal (rustc x86_64-unknown-none) CPU: {}\n",
                c.brand
            ))
        }
        "uptime" => {
            let ticks = interrupts::ticks();
            let ms = ticks.saturating_mul(55);
            Some(format!("{}.{:03} {} ticks\n", ms / 1000, ms % 1000, ticks))
        }
        "meminfo" => {
            let st = memory::stats();
            Some(format!(
                "MemTotal:       {:>8} kB\nMemFrames:      {:>8}\nFramesAlloc:    {:>8}\nHeapTotal:      {:>8} kB\nHeapUsed:       {:>8} B\nHeapFree:       {:>8} B\n",
                st.total_usable_bytes / 1024,
                st.total_usable_frames,
                st.allocated_frames,
                st.heap_size / 1024,
                st.heap_used,
                st.heap_free
            ))
        }
        "cpuinfo" => Some(cpu::format_cpuinfo()),
        "tasks" => {
            let mut out = String::from("PID  STATE       PRIO  TICKS     RUNS      SUBSYSTEM       NAME\n");
            for t in tasks::list() {
                out.push_str(&format!(
                    "{:<4} {:<11} {:<5} {:<9} {:<9} {:<15} {}\n",
                    t.pid,
                    t.state.as_str(),
                    t.priority,
                    t.ticks,
                    t.runs,
                    t.subsystem,
                    t.name
                ));
            }
            Some(out)
        }
        "pci" => Some(pci::format_lspci()),
        _ => None,
    }
}

pub fn ls(path: Option<&str>) -> Result<Vec<DirEntry>, &'static str> {
    let abs = match path {
        Some(p) if !p.is_empty() => resolve_path(p),
        _ => pwd(),
    };
    if !is_dir(&abs) {
        return Err("not a directory");
    }

    if abs == "/proc" {
        let names = ["version", "uptime", "meminfo", "cpuinfo", "tasks", "pci"];
        return Ok(names
            .iter()
            .map(|n| DirEntry {
                name: String::from(*n),
                is_dir: false,
                size: proc_read(n).map(|s| s.len()).unwrap_or(0),
                kind: "proc",
            })
            .collect());
    }

    if abs == "/dev" {
        let names = ["null", "zero", "tty", "rtc"];
        return Ok(names
            .iter()
            .map(|n| DirEntry {
                name: String::from(*n),
                is_dir: false,
                size: 0,
                kind: "dev",
            })
            .collect());
    }

    if let Some(rel) = home_rel(&abs) {
        if diskfs::is_mounted() {
            let prefix = if rel.is_empty() {
                String::new()
            } else {
                format!("{}/", rel)
            };
            let mut entries = Vec::new();
            for e in diskfs::list_all() {
                if let Some(rest) = e.name.strip_prefix(&prefix) {
                    if !rest.is_empty() && !rest.contains('/') {
                        entries.push(DirEntry {
                            name: String::from(rest),
                            is_dir: e.is_dir,
                            size: e.size as usize,
                            kind: "diskfs",
                        });
                    }
                }
            }
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            return Ok(entries);
        }
    }

    let vfs = VFS.lock();
    let prefix = if abs == "/" {
        String::from("/")
    } else {
        format!("{}/", abs)
    };
    let mut out = Vec::new();
    for (k, node) in vfs.ram_nodes.iter() {
        if k == &abs {
            continue;
        }
        if let Some(rest) = k.strip_prefix(&prefix) {
            if !rest.is_empty() && !rest.contains('/') {
                let (is_d, sz) = match node {
                    RamNode::Dir => (true, 0),
                    RamNode::File(b) => (false, b.len()),
                };
                out.push(DirEntry {
                    name: String::from(rest),
                    is_dir: is_d,
                    size: sz,
                    kind: if k == "/home" && diskfs::is_mounted() {
                        "diskfs"
                    } else if k == "/proc" {
                        "procfs"
                    } else if k == "/dev" {
                        "devfs"
                    } else {
                        "tmpfs"
                    },
                });
            }
        }
    }
    Ok(out)
}

pub fn read_file(path: &str) -> Result<Vec<u8>, &'static str> {
    let abs = resolve_path(path);

    if let Some(name) = abs.strip_prefix("/proc/") {
        return proc_read(name)
            .map(|s| s.into_bytes())
            .ok_or("no such /proc entry");
    }

    if let Some(dev) = abs.strip_prefix("/dev/") {
        return match dev {
            "null" => Ok(Vec::new()),
            "zero" => Ok(alloc::vec![0u8; 64]),
            "rtc" => Ok(format!("{}\n", rtc::format_utc()).into_bytes()),
            "tty" => Ok(Vec::new()),
            _ => Err("no such device"),
        };
    }

    if let Some(rel) = home_rel(&abs) {
        if diskfs::is_mounted() {
            if rel.is_empty() {
                return Err("is a directory");
            }
            return diskfs::read_file(rel);
        }
    }

    let vfs = VFS.lock();
    match vfs.ram_nodes.get(&abs) {
        Some(RamNode::File(data)) => Ok(data.clone()),
        Some(RamNode::Dir) => Err("is a directory"),
        None => Err("no such file or directory"),
    }
}

pub fn write_file(path: &str, data: &[u8], append: bool) -> Result<(), &'static str> {
    let abs = resolve_path(path);

    if abs.starts_with("/proc") {
        return Err("/proc is read-only");
    }

    if let Some(dev) = abs.strip_prefix("/dev/") {
        return match dev {
            "null" | "zero" => Ok(()),
            "tty" => {
                let s = String::from_utf8_lossy(data);
                serial::_print(format_args!("{}", s));
                fb::_print(format_args!("{}", s));
                Ok(())
            }
            "rtc" => Err("/dev/rtc is read-only"),
            _ => Err("no such device"),
        };
    }

    if let Some(rel) = home_rel(&abs) {
        if diskfs::is_mounted() {
            if rel.is_empty() {
                return Err("is a directory");
            }
            return diskfs::write_file(rel, data, append);
        }
    }

    let parent = parent_of(&abs);
    if !is_dir(&parent) {
        return Err("parent directory does not exist");
    }

    let mut vfs = VFS.lock();
    if let Some(RamNode::Dir) = vfs.ram_nodes.get(&abs) {
        return Err("is a directory");
    }
    if append {
        if let Some(RamNode::File(existing)) = vfs.ram_nodes.get_mut(&abs) {
            existing.extend_from_slice(data);
            return Ok(());
        }
    }
    vfs.ram_nodes.insert(abs, RamNode::File(data.to_vec()));
    Ok(())
}

pub fn mkdir(path: &str) -> Result<(), &'static str> {
    let abs = resolve_path(path);
    if abs.starts_with("/proc") || abs.starts_with("/dev") {
        return Err("read-only virtual filesystem");
    }
    if let Some(rel) = home_rel(&abs) {
        if diskfs::is_mounted() {
            return diskfs::mkdir(rel);
        }
    }
    let parent = parent_of(&abs);
    if !is_dir(&parent) {
        return Err("parent directory does not exist");
    }
    let mut vfs = VFS.lock();
    if vfs.ram_nodes.contains_key(&abs) {
        return Err("already exists");
    }
    vfs.ram_nodes.insert(abs, RamNode::Dir);
    Ok(())
}

pub fn remove(path: &str) -> Result<(), &'static str> {
    let abs = resolve_path(path);
    if matches!(abs.as_str(), "/" | "/etc" | "/home" | "/tmp" | "/dev" | "/proc") {
        return Err("cannot remove core system directory");
    }
    if abs.starts_with("/proc") || abs.starts_with("/dev") {
        return Err("cannot remove virtual node");
    }
    if let Some(rel) = home_rel(&abs) {
        if diskfs::is_mounted() {
            return diskfs::remove(rel);
        }
    }
    let mut vfs = VFS.lock();
    if vfs.ram_nodes.remove(&abs).is_some() {
        Ok(())
    } else {
        Err("no such file or directory")
    }
}

pub fn copy(src: &str, dst: &str) -> Result<(), &'static str> {
    let data = read_file(src)?;
    write_file(dst, &data, false)
}

pub fn rename(src: &str, dst: &str) -> Result<(), &'static str> {
    let abs_src = resolve_path(src);
    let abs_dst = resolve_path(dst);
    if let (Some(r1), Some(r2)) = (home_rel(&abs_src), home_rel(&abs_dst)) {
        if diskfs::is_mounted() && !r1.is_empty() && !r2.is_empty() {
            return diskfs::rename(r1, r2);
        }
    }
    let data = read_file(&abs_src)?;
    write_file(&abs_dst, &data, false)?;
    remove(&abs_src)
}

pub fn format_df() -> String {
    let st = memory::stats();
    let d = diskfs::stats();
    let mut out = String::from("FILESYSTEM      TYPE      MOUNT   SIZE        USED        AVAIL       INFO\n");
    out.push_str(&format!(
        "ramfs           tmpfs     /       {:>6} KiB  {:>6} KiB  {:>6} KiB  kernel heap\n",
        st.heap_size / 1024,
        st.heap_used / 1024,
        st.heap_free / 1024
    ));
    if d.mounted {
        let total_kib = d.total_bytes / 1024;
        let used_kib = (d.used_bytes + 1023) / 1024;
        let avail_kib = total_kib.saturating_sub(used_kib);
        out.push_str(&format!(
            "ata0-slave      cognyxfs  /home   {:>6} KiB  {:>6} KiB  {:>6} KiB  {} ({}/{} entries)\n",
            total_kib, used_kib, avail_kib, d.drive_model, d.used_entries, d.max_entries
        ));
    } else {
        out.push_str("none            tmpfs     /home   (no persistent ATA slave disk attached)\n");
    }
    out.push_str("proc            procfs    /proc        0 KiB       0 KiB       0 KiB  live kernel state\n");
    out.push_str("devtmpfs        devfs     /dev         0 KiB       0 KiB       0 KiB  null zero tty rtc\n");
    out
}
