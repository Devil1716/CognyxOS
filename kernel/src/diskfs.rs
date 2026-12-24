use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::{ata, interrupts};

const MAGIC: &[u8; 8] = b"CGNXFS02";
const TABLE_START_SECTOR: u32 = 1;
const TABLE_SECTORS: u32 = 16; // 16 * 512 = 8192 bytes = 64 entries * 128 bytes
const MAX_ENTRIES: usize = 64;
const ENTRY_SIZE: usize = 128;
const DATA_START_SECTOR: u32 = TABLE_START_SECTOR + TABLE_SECTORS; // 17
const SECTORS_PER_FILE: u32 = 64; // 32 KiB max per file
const MAX_FILE_BYTES: usize = (SECTORS_PER_FILE as usize) * 512;

#[derive(Debug, Clone)]
pub struct DiskEntry {
    pub index: usize,
    pub is_dir: bool,
    pub name: String,
    pub size: u32,
}

#[derive(Debug, Clone)]
pub struct DiskFsStats {
    pub mounted: bool,
    pub drive_model: String,
    pub total_sectors: u32,
    pub used_entries: usize,
    pub max_entries: usize,
    pub used_bytes: usize,
    pub total_bytes: usize,
}

struct DiskFsState {
    mounted: bool,
    drive_model: String,
    total_sectors: u32,
    entries: [Option<EntryMeta>; MAX_ENTRIES],
}

#[derive(Clone)]
struct EntryMeta {
    is_dir: bool,
    name: String,
    size: u32,
    created_tick: u64,
    modified_tick: u64,
}

static DISKFS: Mutex<DiskFsState> = Mutex::new(DiskFsState {
    mounted: false,
    drive_model: String::new(),
    total_sectors: 0,
    entries: [const { None }; MAX_ENTRIES],
});

fn encode_entry(meta: Option<&EntryMeta>, idx: usize, out: &mut [u8]) {
    out.fill(0);
    let Some(m) = meta else {
        return;
    };
    out[0] = if m.is_dir { 2 } else { 1 };
    let nb = m.name.as_bytes();
    let nlen = nb.len().min(96);
    out[1] = nlen as u8;
    out[2..2 + nlen].copy_from_slice(&nb[..nlen]);
    let start_sector = DATA_START_SECTOR + (idx as u32) * SECTORS_PER_FILE;
    out[98..102].copy_from_slice(&start_sector.to_le_bytes());
    out[102..106].copy_from_slice(&m.size.to_le_bytes());
    out[106..114].copy_from_slice(&m.created_tick.to_le_bytes());
    out[114..122].copy_from_slice(&m.modified_tick.to_le_bytes());
}

fn decode_entry(buf: &[u8]) -> Option<EntryMeta> {
    let kind = buf[0];
    if kind != 1 && kind != 2 {
        return None;
    }
    let nlen = (buf[1] as usize).min(96);
    let name = String::from_utf8_lossy(&buf[2..2 + nlen]).into_owned();
    let size = u32::from_le_bytes([buf[102], buf[103], buf[104], buf[105]]);
    let created_tick = u64::from_le_bytes([
        buf[106], buf[107], buf[108], buf[109], buf[110], buf[111], buf[112], buf[113],
    ]);
    let modified_tick = u64::from_le_bytes([
        buf[114], buf[115], buf[116], buf[117], buf[118], buf[119], buf[120], buf[121],
    ]);
    Some(EntryMeta {
        is_dir: kind == 2,
        name,
        size,
        created_tick,
        modified_tick,
    })
}

fn flush_entry_sector(entries: &[Option<EntryMeta>; MAX_ENTRIES], idx: usize) -> Result<(), &'static str> {
    // 4 entries per 512-byte sector
    let sec_offset = (idx / 4) as u32;
    let base_idx = (idx / 4) * 4;
    let mut sector = [0u8; 512];
    for j in 0..4 {
        encode_entry(
            entries[base_idx + j].as_ref(),
            base_idx + j,
            &mut sector[j * ENTRY_SIZE..(j + 1) * ENTRY_SIZE],
        );
    }
    ata::write_sector(true, TABLE_START_SECTOR + sec_offset, &sector)
}

pub fn init() -> Result<(bool, String, u32), &'static str> {
    let Some(info) = ata::identify(true) else {
        return Err("No ATA Primary Slave disk detected");
    };
    if info.sectors < DATA_START_SECTOR + (MAX_ENTRIES as u32) * SECTORS_PER_FILE {
        return Err("ATA data disk too small (need >= 2.1 MiB)");
    }

    let mut sb = [0u8; 512];
    ata::read_sector(true, 0, &mut sb)?;

    let mut formatted = false;
    let mut entries: [Option<EntryMeta>; MAX_ENTRIES] = [const { None }; MAX_ENTRIES];

    if &sb[0..8] != MAGIC {
        // Fresh format
        sb.fill(0);
        sb[0..8].copy_from_slice(MAGIC);
        sb[8..12].copy_from_slice(&2u32.to_le_bytes());
        sb[12..16].copy_from_slice(&info.sectors.to_le_bytes());
        sb[16..20].copy_from_slice(&(MAX_ENTRIES as u32).to_le_bytes());
        sb[20..24].copy_from_slice(&DATA_START_SECTOR.to_le_bytes());
        ata::write_sector(true, 0, &sb)?;

        let zero = [0u8; 512];
        for s in 0..TABLE_SECTORS {
            ata::write_sector(true, TABLE_START_SECTOR + s, &zero)?;
        }
        formatted = true;
    } else {
        // Load existing directory table from disk
        let mut sec = [0u8; 512];
        for s in 0..TABLE_SECTORS {
            ata::read_sector(true, TABLE_START_SECTOR + s, &mut sec)?;
            for j in 0..4 {
                let idx = (s as usize) * 4 + j;
                entries[idx] = decode_entry(&sec[j * ENTRY_SIZE..(j + 1) * ENTRY_SIZE]);
            }
        }
    }

    let mut st = DISKFS.lock();
    st.mounted = true;
    st.drive_model = info.model.clone();
    st.total_sectors = info.sectors;
    st.entries = entries;

    Ok((formatted, info.model, info.sectors))
}

pub fn is_mounted() -> bool {
    DISKFS.lock().mounted
}

pub fn stats() -> DiskFsStats {
    let st = DISKFS.lock();
    let mut used_entries = 0usize;
    let mut used_bytes = 0usize;
    for e in st.entries.iter().flatten() {
        used_entries += 1;
        used_bytes += e.size as usize;
    }
    DiskFsStats {
        mounted: st.mounted,
        drive_model: st.drive_model.clone(),
        total_sectors: st.total_sectors,
        used_entries,
        max_entries: MAX_ENTRIES,
        used_bytes,
        total_bytes: (st.total_sectors as usize) * 512,
    }
}

pub fn list_all() -> Vec<DiskEntry> {
    let st = DISKFS.lock();
    let mut out = Vec::new();
    for (i, slot) in st.entries.iter().enumerate() {
        if let Some(m) = slot {
            out.push(DiskEntry {
                index: i,
                is_dir: m.is_dir,
                name: m.name.clone(),
                size: m.size,
            });
        }
    }
    out
}

pub fn exists_dir(rel: &str) -> bool {
    if rel.is_empty() {
        return true;
    }
    let st = DISKFS.lock();
    st.entries
        .iter()
        .flatten()
        .any(|e| e.is_dir && e.name == rel)
}

pub fn mkdir(rel: &str) -> Result<(), &'static str> {
    if rel.is_empty() || rel.len() > 96 {
        return Err("invalid directory name");
    }
    let mut st = DISKFS.lock();
    if !st.mounted {
        return Err("diskfs not mounted");
    }
    if st.entries.iter().flatten().any(|e| e.name == rel) {
        return Err("already exists");
    }
    let free_idx = st
        .entries
        .iter()
        .position(|e| e.is_none())
        .ok_or("diskfs directory table full")?;
    let now = interrupts::ticks();
    st.entries[free_idx] = Some(EntryMeta {
        is_dir: true,
        name: String::from(rel),
        size: 0,
        created_tick: now,
        modified_tick: now,
    });
    flush_entry_sector(&st.entries, free_idx)
}

pub fn read_file(rel: &str) -> Result<Vec<u8>, &'static str> {
    let (idx, size) = {
        let st = DISKFS.lock();
        if !st.mounted {
            return Err("diskfs not mounted");
        }
        let Some((i, meta)) = st
            .entries
            .iter()
            .enumerate()
            .find_map(|(i, e)| e.as_ref().filter(|m| m.name == rel).map(|m| (i, m)))
        else {
            return Err("file not found");
        };
        if meta.is_dir {
            return Err("is a directory");
        }
        (i, meta.size as usize)
    };

    let mut out = Vec::with_capacity(size);
    let start_lba = DATA_START_SECTOR + (idx as u32) * SECTORS_PER_FILE;
    let sectors_needed = (size + 511) / 512;
    let mut buf = [0u8; 512];
    let mut remaining = size;
    for s in 0..sectors_needed {
        ata::read_sector(true, start_lba + s as u32, &mut buf)?;
        let take = remaining.min(512);
        out.extend_from_slice(&buf[..take]);
        remaining -= take;
    }
    Ok(out)
}

pub fn write_file(rel: &str, data: &[u8], append: bool) -> Result<(), &'static str> {
    if rel.is_empty() || rel.len() > 96 {
        return Err("invalid file name");
    }
    let payload = if append {
        let mut existing = read_file(rel).unwrap_or_default();
        existing.extend_from_slice(data);
        existing
    } else {
        data.to_vec()
    };
    if payload.len() > MAX_FILE_BYTES {
        return Err("file exceeds 32 KiB limit");
    }

    let mut st = DISKFS.lock();
    if !st.mounted {
        return Err("diskfs not mounted");
    }

    let existing_idx = st
        .entries
        .iter()
        .position(|e| e.as_ref().map(|m| m.name == rel).unwrap_or(false));

    let idx = if let Some(i) = existing_idx {
        if st.entries[i].as_ref().map(|m| m.is_dir).unwrap_or(false) {
            return Err("is a directory");
        }
        i
    } else {
        st.entries
            .iter()
            .position(|e| e.is_none())
            .ok_or("diskfs directory table full")?
    };

    let start_lba = DATA_START_SECTOR + (idx as u32) * SECTORS_PER_FILE;
    let sectors_needed = (payload.len() + 511) / 512;
    let mut buf = [0u8; 512];
    for s in 0..sectors_needed {
        buf.fill(0);
        let offset = s * 512;
        let take = (payload.len() - offset).min(512);
        buf[..take].copy_from_slice(&payload[offset..offset + take]);
        ata::write_sector(true, start_lba + s as u32, &buf)?;
    }

    let now = interrupts::ticks();
    let created = st.entries[idx]
        .as_ref()
        .map(|m| m.created_tick)
        .unwrap_or(now);
    st.entries[idx] = Some(EntryMeta {
        is_dir: false,
        name: String::from(rel),
        size: payload.len() as u32,
        created_tick: created,
        modified_tick: now,
    });
    flush_entry_sector(&st.entries, idx)
}

pub fn remove(rel: &str) -> Result<(), &'static str> {
    let mut st = DISKFS.lock();
    if !st.mounted {
        return Err("diskfs not mounted");
    }
    let idx = st
        .entries
        .iter()
        .position(|e| e.as_ref().map(|m| m.name == rel).unwrap_or(false))
        .ok_or("not found")?;
    st.entries[idx] = None;
    flush_entry_sector(&st.entries, idx)
}

pub fn rename(old_rel: &str, new_rel: &str) -> Result<(), &'static str> {
    if new_rel.is_empty() || new_rel.len() > 96 {
        return Err("invalid destination name");
    }
    let mut st = DISKFS.lock();
    if !st.mounted {
        return Err("diskfs not mounted");
    }
    if st.entries.iter().flatten().any(|e| e.name == new_rel) {
        return Err("destination already exists");
    }
    let idx = st
        .entries
        .iter()
        .position(|e| e.as_ref().map(|m| m.name == old_rel).unwrap_or(false))
        .ok_or("source not found")?;
    if let Some(ref mut m) = st.entries[idx] {
        m.name = String::from(new_rel);
        m.modified_tick = interrupts::ticks();
    }
    flush_entry_sector(&st.entries, idx)
}
