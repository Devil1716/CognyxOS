use alloc::string::String;
use spin::Mutex;
use x86_64::instructions::port::Port;

const ATA_DATA: u16 = 0x1F0;
const ATA_SECTOR_COUNT: u16 = 0x1F2;
const ATA_LBA_LO: u16 = 0x1F3;
const ATA_LBA_MID: u16 = 0x1F4;
const ATA_LBA_HI: u16 = 0x1F5;
const ATA_DRIVE_HEAD: u16 = 0x1F6;
const ATA_STATUS: u16 = 0x1F7;
const ATA_COMMAND: u16 = 0x1F7;
const ATA_ALT_STATUS: u16 = 0x3F6;

const STATUS_ERR: u8 = 0x01;
const STATUS_DRQ: u8 = 0x08;
const STATUS_DF: u8 = 0x20;
const STATUS_BSY: u8 = 0x80;

const CMD_READ_SECTORS: u8 = 0x20;
const CMD_WRITE_SECTORS: u8 = 0x30;
const CMD_CACHE_FLUSH: u8 = 0xE7;
const CMD_IDENTIFY: u8 = 0xEC;

#[derive(Debug, Clone)]
pub struct AtaDriveInfo {
    pub slave: bool,
    pub model: String,
    pub sectors: u32,
}

static ATA_LOCK: Mutex<()> = Mutex::new(());

fn io_delay() {
    unsafe {
        let mut alt: Port<u8> = Port::new(ATA_ALT_STATUS);
        for _ in 0..4 {
            let _ = alt.read();
        }
    }
}

fn wait_not_busy() -> Result<u8, &'static str> {
    unsafe {
        let mut status: Port<u8> = Port::new(ATA_STATUS);
        for _ in 0..200_000 {
            let s = status.read();
            if s == 0xFF {
                return Err("ATA floating bus");
            }
            if (s & STATUS_BSY) == 0 {
                return Ok(s);
            }
        }
    }
    Err("ATA timeout waiting for BSY clear")
}

fn wait_drq() -> Result<(), &'static str> {
    unsafe {
        let mut status: Port<u8> = Port::new(ATA_STATUS);
        for _ in 0..200_000 {
            let s = status.read();
            if (s & (STATUS_ERR | STATUS_DF)) != 0 {
                return Err("ATA drive error");
            }
            if (s & STATUS_BSY) == 0 && (s & STATUS_DRQ) != 0 {
                return Ok(());
            }
        }
    }
    Err("ATA timeout waiting for DRQ")
}

pub fn identify(slave: bool) -> Option<AtaDriveInfo> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _g = ATA_LOCK.lock();
        unsafe {
            let mut drive_head: Port<u8> = Port::new(ATA_DRIVE_HEAD);
            let mut sec_cnt: Port<u8> = Port::new(ATA_SECTOR_COUNT);
            let mut lba_lo: Port<u8> = Port::new(ATA_LBA_LO);
            let mut lba_mid: Port<u8> = Port::new(ATA_LBA_MID);
            let mut lba_hi: Port<u8> = Port::new(ATA_LBA_HI);
            let mut cmd: Port<u8> = Port::new(ATA_COMMAND);
            let mut status: Port<u8> = Port::new(ATA_STATUS);
            let mut data: Port<u16> = Port::new(ATA_DATA);

            drive_head.write(if slave { 0xB0 } else { 0xA0 });
            io_delay();
            sec_cnt.write(0);
            lba_lo.write(0);
            lba_mid.write(0);
            lba_hi.write(0);
            cmd.write(CMD_IDENTIFY);
            io_delay();

            let st = status.read();
            if st == 0 || st == 0xFF {
                return None;
            }

            if wait_not_busy().is_err() {
                return None;
            }
            // Check ATAPI signature (non-zero LBA mid/hi means not ATA disk)
            if lba_mid.read() != 0 || lba_hi.read() != 0 {
                return None;
            }
            if wait_drq().is_err() {
                return None;
            }

            let mut words = [0u16; 256];
            for w in words.iter_mut() {
                *w = data.read();
            }

            let mut model_bytes = [0u8; 40];
            for i in 0..20 {
                let w = words[27 + i];
                model_bytes[i * 2] = (w >> 8) as u8;
                model_bytes[i * 2 + 1] = (w & 0xFF) as u8;
            }
            let model = String::from_utf8_lossy(&model_bytes).trim().into();
            let sectors = (words[60] as u32) | ((words[61] as u32) << 16);

            Some(AtaDriveInfo {
                slave,
                model,
                sectors,
            })
        }
    })
}

pub fn read_sector(slave: bool, lba: u32, out: &mut [u8; 512]) -> Result<(), &'static str> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _g = ATA_LOCK.lock();
        unsafe {
            let mut drive_head: Port<u8> = Port::new(ATA_DRIVE_HEAD);
            let mut sec_cnt: Port<u8> = Port::new(ATA_SECTOR_COUNT);
            let mut lba_lo: Port<u8> = Port::new(ATA_LBA_LO);
            let mut lba_mid: Port<u8> = Port::new(ATA_LBA_MID);
            let mut lba_hi: Port<u8> = Port::new(ATA_LBA_HI);
            let mut cmd: Port<u8> = Port::new(ATA_COMMAND);
            let mut data: Port<u16> = Port::new(ATA_DATA);

            wait_not_busy()?;
            let head_bits = ((lba >> 24) & 0x0F) as u8;
            drive_head.write((if slave { 0xF0 } else { 0xE0 }) | head_bits);
            io_delay();
            sec_cnt.write(1);
            lba_lo.write((lba & 0xFF) as u8);
            lba_mid.write(((lba >> 8) & 0xFF) as u8);
            lba_hi.write(((lba >> 16) & 0xFF) as u8);
            cmd.write(CMD_READ_SECTORS);
            io_delay();

            wait_drq()?;
            for i in 0..256 {
                let w = data.read();
                out[i * 2] = (w & 0xFF) as u8;
                out[i * 2 + 1] = (w >> 8) as u8;
            }
            Ok(())
        }
    })
}

pub fn write_sector(slave: bool, lba: u32, buf: &[u8; 512]) -> Result<(), &'static str> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _g = ATA_LOCK.lock();
        unsafe {
            let mut drive_head: Port<u8> = Port::new(ATA_DRIVE_HEAD);
            let mut sec_cnt: Port<u8> = Port::new(ATA_SECTOR_COUNT);
            let mut lba_lo: Port<u8> = Port::new(ATA_LBA_LO);
            let mut lba_mid: Port<u8> = Port::new(ATA_LBA_MID);
            let mut lba_hi: Port<u8> = Port::new(ATA_LBA_HI);
            let mut cmd: Port<u8> = Port::new(ATA_COMMAND);
            let mut data: Port<u16> = Port::new(ATA_DATA);

            wait_not_busy()?;
            let head_bits = ((lba >> 24) & 0x0F) as u8;
            drive_head.write((if slave { 0xF0 } else { 0xE0 }) | head_bits);
            io_delay();
            sec_cnt.write(1);
            lba_lo.write((lba & 0xFF) as u8);
            lba_mid.write(((lba >> 8) & 0xFF) as u8);
            lba_hi.write(((lba >> 16) & 0xFF) as u8);
            cmd.write(CMD_WRITE_SECTORS);
            io_delay();

            wait_drq()?;
            for i in 0..256 {
                let w = (buf[i * 2] as u16) | ((buf[i * 2 + 1] as u16) << 8);
                data.write(w);
            }
            wait_not_busy()?;
            cmd.write(CMD_CACHE_FLUSH);
            wait_not_busy()?;
            Ok(())
        }
    })
}
