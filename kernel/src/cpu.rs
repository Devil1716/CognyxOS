use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use spin::Lazy;

#[derive(Debug, Clone)]
pub struct CpuInfo {
    pub vendor: String,
    pub brand: String,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    pub features: Vec<&'static str>,
}

static CPU_INFO: Lazy<CpuInfo> = Lazy::new(detect_cpu);

fn push_u32_le(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn detect_cpu() -> CpuInfo {
    let leaf0 = unsafe { __cpuid(0) };
    let mut vbytes = Vec::with_capacity(12);
    push_u32_le(&mut vbytes, leaf0.ebx);
    push_u32_le(&mut vbytes, leaf0.edx);
    push_u32_le(&mut vbytes, leaf0.ecx);
    let vendor = String::from_utf8_lossy(&vbytes).trim().into();

    let leaf1 = if leaf0.eax >= 1 {
        unsafe { __cpuid(1) }
    } else {
        core::arch::x86_64::CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 }
    };

    let stepping = leaf1.eax & 0xF;
    let base_model = (leaf1.eax >> 4) & 0xF;
    let base_family = (leaf1.eax >> 8) & 0xF;
    let ext_model = (leaf1.eax >> 16) & 0xF;
    let ext_family = (leaf1.eax >> 20) & 0xFF;

    let family = if base_family == 0xF {
        base_family + ext_family
    } else {
        base_family
    };
    let model = if base_family == 0x6 || base_family == 0xF {
        (ext_model << 4) + base_model
    } else {
        base_model
    };

    let mut features = Vec::new();
    let edx = leaf1.edx;
    let ecx = leaf1.ecx;
    if (edx & (1 << 0)) != 0 { features.push("fpu"); }
    if (edx & (1 << 4)) != 0 { features.push("tsc"); }
    if (edx & (1 << 5)) != 0 { features.push("msr"); }
    if (edx & (1 << 6)) != 0 { features.push("pae"); }
    if (edx & (1 << 9)) != 0 { features.push("apic"); }
    if (edx & (1 << 23)) != 0 { features.push("mmx"); }
    if (edx & (1 << 25)) != 0 { features.push("sse"); }
    if (edx & (1 << 26)) != 0 { features.push("sse2"); }
    if (ecx & (1 << 0)) != 0 { features.push("sse3"); }
    if (ecx & (1 << 9)) != 0 { features.push("ssse3"); }
    if (ecx & (1 << 19)) != 0 { features.push("sse4_1"); }
    if (ecx & (1 << 20)) != 0 { features.push("sse4_2"); }
    if (ecx & (1 << 26)) != 0 { features.push("xsave"); }
    if (ecx & (1 << 28)) != 0 { features.push("avx"); }
    if (ecx & (1 << 30)) != 0 { features.push("rdrand"); }
    if (ecx & (1 << 31)) != 0 { features.push("hypervisor"); }

    if leaf0.eax >= 7 {
        let leaf7 = unsafe { __cpuid_count(7, 0) };
        if (leaf7.ebx & (1 << 5)) != 0 { features.push("avx2"); }
    }

    let ext0 = unsafe { __cpuid(0x8000_0000) };
    let brand = if ext0.eax >= 0x8000_0004 {
        let mut bbytes = Vec::with_capacity(48);
        for leaf in 0x8000_0002u32..=0x8000_0004u32 {
            let r = unsafe { __cpuid(leaf) };
            push_u32_le(&mut bbytes, r.eax);
            push_u32_le(&mut bbytes, r.ebx);
            push_u32_le(&mut bbytes, r.ecx);
            push_u32_le(&mut bbytes, r.edx);
        }
        let s = String::from_utf8_lossy(&bbytes);
        let trimmed = s.trim_matches(char::from(0)).trim();
        if trimmed.is_empty() {
            String::from("x86_64 Compatible CPU")
        } else {
            String::from(trimmed)
        }
    } else {
        String::from("x86_64 Compatible CPU")
    };

    CpuInfo {
        vendor,
        brand,
        family,
        model,
        stepping,
        features,
    }
}

pub fn info() -> &'static CpuInfo {
    &CPU_INFO
}

pub fn format_cpuinfo() -> String {
    let c = info();
    let flags = c.features.join(" ");
    format!(
        "processor	: 0\nvendor_id	: {}\ncpu family	: {}\nmodel		: {}\nmodel name	: {}\nstepping	: {}\nflags		: {}\n",
        c.vendor, c.family, c.model, c.brand, c.stepping, flags
    )
}
