use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::naked_asm;
use x86_64::VirtAddr;

use crate::{gdt, memory, syscall};

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const PT_LOAD: u32 = 1;

const USER_CODE_BASE: u64 = 0x0000_0100_0040_0000;
const USER_STACK_BASE: u64 = 0x0000_0100_007F_C000; // 16 KiB stack
const USER_STACK_PAGES: u64 = 4;
const USER_STACK_TOP: u64 = USER_STACK_BASE + USER_STACK_PAGES * 4096 - 16;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Elf64Header {
    pub e_ident: [u8; 16],
    pub e_type: u16,
    pub e_machine: u16,
    pub e_version: u32,
    pub e_entry: u64,
    pub e_phoff: u64,
    pub e_shoff: u64,
    pub e_flags: u32,
    pub e_ehsize: u16,
    pub e_phentsize: u16,
    pub e_phnum: u16,
    pub e_shentsize: u16,
    pub e_shnum: u16,
    pub e_shstrndx: u16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Elf64ProgramHeader {
    pub p_type: u32,
    pub p_flags: u32,
    pub p_offset: u64,
    pub p_vaddr: u64,
    pub p_paddr: u64,
    pub p_filesz: u64,
    pub p_memsz: u64,
    pub p_align: u64,
}

#[repr(C)]
struct KernelReturnCtx {
    rsp: u64,
    rbp: u64,
    rbx: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    rip: u64,
}

static mut KERNEL_CTX: KernelReturnCtx = KernelReturnCtx {
    rsp: 0,
    rbp: 0,
    rbx: 0,
    r12: 0,
    r13: 0,
    r14: 0,
    r15: 0,
    rip: 0,
};

pub struct ElfRunResult {
    pub entry: u64,
    pub load_segments: usize,
    pub exit_code: i64,
    pub ring3_syscalls_executed: u64,
    pub observed_cs: u64,
}

/// Build a real, spec-compliant ELF64 x86_64 userspace binary for /bin/hello.
/// When executed in Ring 3, it invokes:
///   1) SYS_GETPID (rax=1, int 0x80)
///   2) SYS_WRITE  (rax=0, rdi=1, rsi=msg, rdx=len, int 0x80)
///   3) SYS_EXIT   (rax=60, rdi=0, int 0x80)
pub fn build_hello_elf() -> Vec<u8> {
    let msg = b"[Ring3 ELF] Hello from Cognyx OS userspace! (CPL=3 via int 0x80)\n";
    let entry_off: u64 = 0x80;
    let msg_off: u64 = 0xB0;
    let entry_vaddr = USER_CODE_BASE + entry_off;
    let msg_vaddr = USER_CODE_BASE + msg_off;
    let total_size = (msg_off as usize) + msg.len();

    let mut bin = Vec::with_capacity(total_size);

    // 64-byte Elf64_Ehdr
    let mut ehdr = Elf64Header {
        e_ident: [0; 16],
        e_type: 2,          // ET_EXEC
        e_machine: 62,      // EM_X86_64
        e_version: 1,
        e_entry: entry_vaddr,
        e_phoff: 64,        // immediately after Ehdr
        e_shoff: 0,
        e_flags: 0,
        e_ehsize: 64,
        e_phentsize: 56,
        e_phnum: 1,
        e_shentsize: 0,
        e_shnum: 0,
        e_shstrndx: 0,
    };
    ehdr.e_ident[0..4].copy_from_slice(&ELF_MAGIC);
    ehdr.e_ident[4] = 2; // ELFCLASS64
    ehdr.e_ident[5] = 1; // ELFDATA2LSB
    ehdr.e_ident[6] = 1; // EV_CURRENT

    let ehdr_bytes = unsafe {
        core::slice::from_raw_parts((&ehdr as *const Elf64Header) as *const u8, 64)
    };
    bin.extend_from_slice(ehdr_bytes);

    // 56-byte Elf64_Phdr (PT_LOAD)
    let phdr = Elf64ProgramHeader {
        p_type: PT_LOAD,
        p_flags: 5, // PF_R | PF_X
        p_offset: 0,
        p_vaddr: USER_CODE_BASE,
        p_paddr: USER_CODE_BASE,
        p_filesz: total_size as u64,
        p_memsz: total_size as u64,
        p_align: 0x1000,
    };
    let phdr_bytes = unsafe {
        core::slice::from_raw_parts((&phdr as *const Elf64ProgramHeader) as *const u8, 56)
    };
    bin.extend_from_slice(phdr_bytes);

    // Pad to 0x80
    while bin.len() < entry_off as usize {
        bin.push(0x90); // NOP
    }

    // x86_64 machine code at entry_off (0x80):
    // 1) SYS_GETPID: mov eax, 1; int 0x80
    bin.extend_from_slice(&[0xB8, 0x01, 0x00, 0x00, 0x00, 0xCD, 0x80]);
    // 2) SYS_WRITE: mov eax, 0; mov edi, 1; movabs rsi, msg_vaddr; mov edx, msg_len; int 0x80
    bin.extend_from_slice(&[0xB8, 0x00, 0x00, 0x00, 0x00]);
    bin.extend_from_slice(&[0xBF, 0x01, 0x00, 0x00, 0x00]);
    bin.extend_from_slice(&[0x48, 0xBE]);
    bin.extend_from_slice(&msg_vaddr.to_le_bytes());
    bin.push(0xBA);
    bin.extend_from_slice(&(msg.len() as u32).to_le_bytes());
    bin.extend_from_slice(&[0xCD, 0x80]);
    // 3) SYS_EXIT(0): mov eax, 60; xor edi, edi; int 0x80
    bin.extend_from_slice(&[0xB8, 0x3C, 0x00, 0x00, 0x00, 0x31, 0xFF, 0xCD, 0x80]);
    // Fallback loop: jmp $
    bin.extend_from_slice(&[0xEB, 0xFE]);

    // Pad to msg_off (0xB0)
    while bin.len() < msg_off as usize {
        bin.push(0x00);
    }
    bin.extend_from_slice(msg);
    bin
}

#[unsafe(naked)]
extern "C" fn enter_ring3(
    _entry: u64,
    _user_rsp: u64,
    _user_cs: u64,
    _user_ss: u64,
) -> i64 {
    naked_asm!(
        // Save kernel callee-saved context & return address into KERNEL_CTX
        "lea r8, [rip + {ctx}]",
        "mov [r8 + 0], rsp",
        "mov [r8 + 8], rbp",
        "mov [r8 + 16], rbx",
        "mov [r8 + 24], r12",
        "mov [r8 + 32], r13",
        "mov [r8 + 40], r14",
        "mov [r8 + 48], r15",
        "lea rax, [rip + 2f]",
        "mov [r8 + 56], rax",
        // Push Ring 3 iretq frame: SS, RSP, RFLAGS (IF=1), CS, RIP
        "push rcx",
        "push rsi",
        "push 0x202",
        "push rdx",
        "push rdi",
        "iretq",
        "2:",
        "ret",
        ctx = sym KERNEL_CTX,
    );
}

#[unsafe(naked)]
pub extern "C" fn return_from_ring3(_code: i64) -> ! {
    naked_asm!(
        "mov rax, rdi",
        "lea r8, [rip + {ctx}]",
        "mov rsp, [r8 + 0]",
        "mov rbp, [r8 + 8]",
        "mov rbx, [r8 + 16]",
        "mov r12, [r8 + 24]",
        "mov r13, [r8 + 32]",
        "mov r14, [r8 + 40]",
        "mov r15, [r8 + 48]",
        "sti",
        "jmp qword ptr [r8 + 56]",
        ctx = sym KERNEL_CTX,
    );
}

/// Parse, load into Ring 3 user pages, and execute an ELF64 binary in Ring 3!
pub fn load_and_exec(elf_bytes: &[u8]) -> Result<ElfRunResult, String> {
    if elf_bytes.len() < core::mem::size_of::<Elf64Header>() {
        return Err("ELF image too small".into());
    }
    let ehdr = unsafe { core::ptr::read_unaligned(elf_bytes.as_ptr() as *const Elf64Header) };
    if ehdr.e_ident[0..4] != ELF_MAGIC {
        return Err("invalid ELF magic".into());
    }
    if ehdr.e_ident[4] != 2 || ehdr.e_ident[5] != 1 {
        return Err("not a 64-bit little-endian ELF".into());
    }
    if ehdr.e_machine != 62 {
        return Err(format!("unsupported ELF machine {}", ehdr.e_machine));
    }

    let mut load_segments = 0usize;
    for i in 0..ehdr.e_phnum as usize {
        let ph_off = ehdr.e_phoff as usize + i * (ehdr.e_phentsize as usize);
        if ph_off + core::mem::size_of::<Elf64ProgramHeader>() > elf_bytes.len() {
            return Err("program header out of bounds".into());
        }
        let ph = unsafe {
            core::ptr::read_unaligned(elf_bytes.as_ptr().add(ph_off) as *const Elf64ProgramHeader)
        };
        if ph.p_type != PT_LOAD || ph.p_memsz == 0 {
            continue;
        }
        if (ph.p_offset as usize) + (ph.p_filesz as usize) > elf_bytes.len() {
            return Err("PT_LOAD segment exceeds ELF file size".into());
        }

        let start_page = ph.p_vaddr & !0xFFF;
        let end_addr = ph.p_vaddr + ph.p_memsz;
        let mut page_va = start_page;
        while page_va < end_addr {
            let page_ptr = memory::map_user_page(VirtAddr::new(page_va))
                .map_err(|e| format!("map_user_page({:#x}): {}", page_va, e))?;
            // Copy overlapping portion of file data into this page
            let seg_start = ph.p_vaddr;
            let seg_file_end = ph.p_vaddr + ph.p_filesz;
            let copy_start = page_va.max(seg_start);
            let copy_end = (page_va + 4096).min(seg_file_end);
            if copy_end > copy_start {
                let dst_off = (copy_start - page_va) as usize;
                let src_off = (ph.p_offset + (copy_start - seg_start)) as usize;
                let len = (copy_end - copy_start) as usize;
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        elf_bytes.as_ptr().add(src_off),
                        page_ptr.add(dst_off),
                        len,
                    );
                }
            }
            page_va += 4096;
        }
        load_segments += 1;
    }

    if load_segments == 0 {
        return Err("ELF has no PT_LOAD segments".into());
    }

    // Map 16 KiB user stack
    for p in 0..USER_STACK_PAGES {
        memory::map_user_page(VirtAddr::new(USER_STACK_BASE + p * 4096))
            .map_err(|e| format!("map user stack: {}", e))?;
    }

    let r3_before = syscall::ring3_syscalls();
    let user_cs = (gdt::user_code_selector().0 | 3) as u64;
    let user_ss = (gdt::user_data_selector().0 | 3) as u64;

    let exit_code = enter_ring3(ehdr.e_entry, USER_STACK_TOP, user_cs, user_ss);
    let r3_after = syscall::ring3_syscalls();

    Ok(ElfRunResult {
        entry: ehdr.e_entry,
        load_segments,
        exit_code,
        ring3_syscalls_executed: r3_after.saturating_sub(r3_before),
        observed_cs: syscall::last_ring3_cs(),
    })
}
