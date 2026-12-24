use core::arch::{asm, naked_asm};
use core::sync::atomic::{AtomicU64, Ordering};

use crate::{elf, fb, interrupts, ipc, memory, serial, tasks};

pub const SYS_WRITE: u64 = 0;
pub const SYS_GETPID: u64 = 1;
pub const SYS_UPTIME: u64 = 2;
pub const SYS_YIELD: u64 = 3;
pub const SYS_MEMINFO: u64 = 4;
pub const SYS_IPC_SEND: u64 = 5;
pub const SYS_IPC_RECV: u64 = 6;
pub const SYS_EXIT: u64 = 60;

static SYSCALL_COUNT: AtomicU64 = AtomicU64::new(0);
static RING3_SYSCALL_COUNT: AtomicU64 = AtomicU64::new(0);
static LAST_RING3_CS: AtomicU64 = AtomicU64::new(0);

pub fn total_syscalls() -> u64 {
    SYSCALL_COUNT.load(Ordering::Relaxed)
}

pub fn ring3_syscalls() -> u64 {
    RING3_SYSCALL_COUNT.load(Ordering::Relaxed)
}

pub fn last_ring3_cs() -> u64 {
    LAST_RING3_CS.load(Ordering::Relaxed)
}

#[unsafe(naked)]
pub extern "C" fn syscall_entry() {
    naked_asm!(
        // Save caller-saved registers + rbp (9 pushes = 72 bytes)
        // CPU pushed: [rsp+0]=RIP, [rsp+8]=CS, [rsp+16]=RFLAGS (and UserRSP/UserSS if Ring 3)
        // After 9 pushes: saved CS is at [rsp + 72 + 8] = [rsp + 80]
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push rbp",
        // Map syscall args (rax=num, rdi=a1, rsi=a2, rdx=a3) + caller_cs -> SysV (rdi, rsi, rdx, rcx, r8)
        "mov r8, [rsp + 80]",
        "mov rcx, rdx",
        "mov rdx, rsi",
        "mov rsi, rdi",
        "mov rdi, rax",
        "call {dispatch}",
        // Return value is in rax
        "pop rbp",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "iretq",
        dispatch = sym syscall_dispatch,
    );
}

extern "C" fn syscall_dispatch(num: u64, a1: u64, a2: u64, a3: u64, caller_cs: u64) -> i64 {
    SYSCALL_COUNT.fetch_add(1, Ordering::Relaxed);
    if (caller_cs & 3) == 3 {
        RING3_SYSCALL_COUNT.fetch_add(1, Ordering::Relaxed);
        LAST_RING3_CS.store(caller_cs, Ordering::Relaxed);
    }
    match num {
        SYS_WRITE => {
            let _fd = a1;
            let ptr = a2 as *const u8;
            let len = (a3 as usize).min(4096);
            if ptr.is_null() {
                return -1;
            }
            let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
            let text = alloc::string::String::from_utf8_lossy(slice);
            serial::_print(format_args!("{}", text));
            fb::_print(format_args!("{}", text));
            len as i64
        }
        SYS_GETPID => tasks::current_pid() as i64,
        SYS_UPTIME => interrupts::ticks() as i64,
        SYS_YIELD => {
            tasks::on_timer_tick();
            0
        }
        SYS_MEMINFO => (memory::stats().total_usable_bytes / 1024) as i64,
        SYS_IPC_SEND => {
            let chan = a1 as u32;
            let ptr = a2 as *const u8;
            let len = (a3 as usize).min(1024);
            if ptr.is_null() {
                return -1;
            }
            let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
            let pid = tasks::current_pid();
            match ipc::send(chan, pid, slice) {
                Ok(n) => n as i64,
                Err(_) => -1,
            }
        }
        SYS_IPC_RECV => {
            let chan = a1 as u32;
            let ptr = a2 as *mut u8;
            let max_len = (a3 as usize).min(1024);
            if ptr.is_null() {
                return -1;
            }
            match ipc::recv(chan) {
                Ok(Some((_sender, data))) => {
                    let n = data.len().min(max_len);
                    unsafe {
                        core::ptr::copy_nonoverlapping(data.as_ptr(), ptr, n);
                    }
                    n as i64
                }
                Ok(None) => 0,
                Err(_) => -1,
            }
        }
        SYS_EXIT => {
            let code = a1 as i64;
            if (caller_cs & 3) == 3 {
                elf::return_from_ring3(code);
            }
            code
        }
        _ => -38, // ENOSYS
    }
}

#[inline(never)]
pub fn invoke(num: u64, a1: u64, a2: u64, a3: u64) -> i64 {
    let ret: i64;
    unsafe {
        asm!(
            "int 0x80",
            inout("rax") num => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            options(nostack)
        );
    }
    ret
}

pub fn sys_write(msg: &str) -> i64 {
    invoke(SYS_WRITE, 1, msg.as_ptr() as u64, msg.len() as u64)
}

pub fn sys_getpid() -> i64 {
    invoke(SYS_GETPID, 0, 0, 0)
}

pub fn sys_uptime() -> i64 {
    invoke(SYS_UPTIME, 0, 0, 0)
}

pub fn sys_yield() -> i64 {
    invoke(SYS_YIELD, 0, 0, 0)
}

pub fn sys_meminfo_kib() -> i64 {
    invoke(SYS_MEMINFO, 0, 0, 0)
}

pub fn sys_ipc_send(chan: u32, data: &[u8]) -> i64 {
    invoke(SYS_IPC_SEND, chan as u64, data.as_ptr() as u64, data.len() as u64)
}

pub fn sys_ipc_recv(chan: u32, buf: &mut [u8]) -> i64 {
    invoke(SYS_IPC_RECV, chan as u64, buf.as_mut_ptr() as u64, buf.len() as u64)
}
