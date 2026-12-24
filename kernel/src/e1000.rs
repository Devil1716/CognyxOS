use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};
use spin::Mutex;

use crate::{memory, pci};

const E1000_VENDOR: u16 = 0x8086;
const E1000_DEVICE: u16 = 0x100E;

const REG_CTRL: usize = 0x0000;
const REG_STATUS: usize = 0x0008;
const REG_EERD: usize = 0x0014;
const REG_IMC: usize = 0x00D8;
const REG_RCTL: usize = 0x0100;
const REG_TCTL: usize = 0x0400;
const REG_TIPG: usize = 0x0410;
const REG_RDBAL: usize = 0x2800;
const REG_RDBAH: usize = 0x2804;
const REG_RDLEN: usize = 0x2808;
const REG_RDH: usize = 0x2810;
const REG_RDT: usize = 0x2818;
const REG_TDBAL: usize = 0x3800;
const REG_TDBAH: usize = 0x3804;
const REG_TDLEN: usize = 0x3808;
const REG_TDH: usize = 0x3810;
const REG_TDT: usize = 0x3818;
const REG_MTA: usize = 0x5200;
const REG_RAL0: usize = 0x5400;
const REG_RAH0: usize = 0x5404;

const CTRL_SLU: u32 = 1 << 6;
const CTRL_RST: u32 = 1 << 26;

const RCTL_EN: u32 = 1 << 1;
const RCTL_SBP: u32 = 1 << 2;
const RCTL_UPE: u32 = 1 << 3;
const RCTL_MPE: u32 = 1 << 4;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;

const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const TCTL_CT_SHIFT: u32 = 4;
const TCTL_COLD_SHIFT: u32 = 12;

const TX_CMD_EOP: u8 = 1 << 0;
const TX_CMD_IFCS: u8 = 1 << 1;
const TX_CMD_RS: u8 = 1 << 3;
const DESC_STATUS_DD: u8 = 1 << 0;

const NUM_RX_DESC: usize = 32;
const NUM_TX_DESC: usize = 32;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct RxDesc {
    addr: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct TxDesc {
    addr: u64,
    length: u16,
    cso: u8,
    cmd: u8,
    status: u8,
    css: u8,
    special: u16,
}

pub struct E1000Stats {
    pub present: bool,
    pub link_up: bool,
    pub mac: [u8; 6],
    pub mmio_phys: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

struct E1000Device {
    mmio: *mut u8,
    mmio_phys: u64,
    mac: [u8; 6],
    rx_ring: *mut RxDesc,
    rx_bufs: [*mut u8; NUM_RX_DESC],
    rx_cur: usize,
    tx_ring: *mut TxDesc,
    tx_bufs: [*mut u8; NUM_TX_DESC],
    tx_tail: usize,
    rx_packets: u64,
    tx_packets: u64,
    rx_bytes: u64,
    tx_bytes: u64,
}

unsafe impl Send for E1000Device {}

static NIC: Mutex<Option<E1000Device>> = Mutex::new(None);

impl E1000Device {
    #[inline]
    fn read_reg(&self, offset: usize) -> u32 {
        unsafe { core::ptr::read_volatile(self.mmio.add(offset) as *const u32) }
    }

    #[inline]
    fn write_reg(&self, offset: usize, val: u32) {
        unsafe { core::ptr::write_volatile(self.mmio.add(offset) as *mut u32, val) }
    }

    fn read_eeprom(&self, addr: u8) -> Option<u16> {
        self.write_reg(REG_EERD, ((addr as u32) << 8) | 1);
        for _ in 0..10_000 {
            let val = self.read_reg(REG_EERD);
            if (val & (1 << 4)) != 0 {
                return Some((val >> 16) as u16);
            }
            core::hint::spin_loop();
        }
        None
    }

    fn read_mac(&self) -> [u8; 6] {
        // Try EEPROM first (standard on QEMU e1000)
        if let (Some(w0), Some(w1), Some(w2)) = (
            self.read_eeprom(0),
            self.read_eeprom(1),
            self.read_eeprom(2),
        ) {
            let mac = [
                (w0 & 0xFF) as u8,
                (w0 >> 8) as u8,
                (w1 & 0xFF) as u8,
                (w1 >> 8) as u8,
                (w2 & 0xFF) as u8,
                (w2 >> 8) as u8,
            ];
            if mac != [0; 6] && mac != [0xFF; 6] {
                return mac;
            }
        }
        // Fallback to RAL0 / RAH0
        let ral = self.read_reg(REG_RAL0);
        let rah = self.read_reg(REG_RAH0);
        let mac = [
            (ral & 0xFF) as u8,
            ((ral >> 8) & 0xFF) as u8,
            ((ral >> 16) & 0xFF) as u8,
            ((ral >> 24) & 0xFF) as u8,
            (rah & 0xFF) as u8,
            ((rah >> 8) & 0xFF) as u8,
        ];
        if mac != [0; 6] && mac != [0xFF; 6] {
            mac
        } else {
            [0x52, 0x54, 0x00, 0x12, 0x34, 0x56]
        }
    }
}

pub fn init() -> Result<[u8; 6], &'static str> {
    let dev = pci::find_device(E1000_VENDOR, E1000_DEVICE)
        .ok_or("Intel 82540EM (e1000) PCI device not found")?;

    pci::enable_bus_master_and_mem(&dev);
    let bar0 = pci::read_bar0(&dev);
    if bar0 == 0 {
        return Err("e1000 BAR0 is zero");
    }

    let mmio_virt = memory::map_mmio(bar0, 0x20000)?;
    let mmio = mmio_virt.as_mut_ptr::<u8>();

    let (rx_ring_phys, rx_ring_virt) =
        memory::alloc_dma_frame().ok_or("failed to allocate e1000 RX ring")?;
    let (tx_ring_phys, tx_ring_virt) =
        memory::alloc_dma_frame().ok_or("failed to allocate e1000 TX ring")?;

    let mut rx_bufs = [core::ptr::null_mut::<u8>(); NUM_RX_DESC];
    let mut rx_buf_phys = [0u64; NUM_RX_DESC];
    for i in 0..NUM_RX_DESC {
        let (p, v) = memory::alloc_dma_frame().ok_or("failed to allocate RX buffer")?;
        rx_bufs[i] = v;
        rx_buf_phys[i] = p.as_u64();
    }

    let mut tx_bufs = [core::ptr::null_mut::<u8>(); NUM_TX_DESC];
    let mut tx_buf_phys = [0u64; NUM_TX_DESC];
    for i in 0..NUM_TX_DESC {
        let (p, v) = memory::alloc_dma_frame().ok_or("failed to allocate TX buffer")?;
        tx_bufs[i] = v;
        tx_buf_phys[i] = p.as_u64();
    }

    let mut nic = E1000Device {
        mmio,
        mmio_phys: bar0,
        mac: [0; 6],
        rx_ring: rx_ring_virt as *mut RxDesc,
        rx_bufs,
        rx_cur: 0,
        tx_ring: tx_ring_virt as *mut TxDesc,
        tx_bufs,
        tx_tail: 0,
        rx_packets: 0,
        tx_packets: 0,
        rx_bytes: 0,
        tx_bytes: 0,
    };

    // Soft reset
    nic.write_reg(REG_CTRL, CTRL_RST);
    for _ in 0..50_000 {
        core::hint::spin_loop();
    }
    // Disable all NIC interrupts (we poll cleanly)
    nic.write_reg(REG_IMC, 0xFFFF_FFFF);
    // Set Link Up
    let ctrl = nic.read_reg(REG_CTRL);
    nic.write_reg(REG_CTRL, (ctrl | CTRL_SLU) & !(1 << 3) & !(1 << 30) & !(1 << 31));

    // Read MAC and program RAL0/RAH0
    let mac = nic.read_mac();
    nic.mac = mac;
    let ral = (mac[0] as u32)
        | ((mac[1] as u32) << 8)
        | ((mac[2] as u32) << 16)
        | ((mac[3] as u32) << 24);
    let rah = (mac[4] as u32) | ((mac[5] as u32) << 8) | (1 << 31);
    nic.write_reg(REG_RAL0, ral);
    nic.write_reg(REG_RAH0, rah);

    // Clear multicast table array
    for i in 0..128 {
        nic.write_reg(REG_MTA + i * 4, 0);
    }

    // Initialize RX descriptors
    for i in 0..NUM_RX_DESC {
        unsafe {
            core::ptr::write_volatile(
                nic.rx_ring.add(i),
                RxDesc {
                    addr: rx_buf_phys[i],
                    length: 0,
                    checksum: 0,
                    status: 0,
                    errors: 0,
                    special: 0,
                },
            );
        }
    }
    fence(Ordering::SeqCst);
    nic.write_reg(REG_RDBAL, (rx_ring_phys.as_u64() & 0xFFFF_FFFF) as u32);
    nic.write_reg(REG_RDBAH, (rx_ring_phys.as_u64() >> 32) as u32);
    nic.write_reg(REG_RDLEN, (NUM_RX_DESC * core::mem::size_of::<RxDesc>()) as u32);
    nic.write_reg(REG_RDH, 0);
    nic.write_reg(REG_RDT, (NUM_RX_DESC - 1) as u32);
    nic.write_reg(
        REG_RCTL,
        RCTL_EN | RCTL_SBP | RCTL_UPE | RCTL_MPE | RCTL_BAM | RCTL_SECRC,
    );

    // Initialize TX descriptors
    for i in 0..NUM_TX_DESC {
        unsafe {
            core::ptr::write_volatile(
                nic.tx_ring.add(i),
                TxDesc {
                    addr: tx_buf_phys[i],
                    length: 0,
                    cso: 0,
                    cmd: 0,
                    status: DESC_STATUS_DD,
                    css: 0,
                    special: 0,
                },
            );
        }
    }
    fence(Ordering::SeqCst);
    nic.write_reg(REG_TDBAL, (tx_ring_phys.as_u64() & 0xFFFF_FFFF) as u32);
    nic.write_reg(REG_TDBAH, (tx_ring_phys.as_u64() >> 32) as u32);
    nic.write_reg(REG_TDLEN, (NUM_TX_DESC * core::mem::size_of::<TxDesc>()) as u32);
    nic.write_reg(REG_TDH, 0);
    nic.write_reg(REG_TDT, 0);
    nic.write_reg(
        REG_TCTL,
        TCTL_EN | TCTL_PSP | (15 << TCTL_CT_SHIFT) | (64 << TCTL_COLD_SHIFT),
    );
    nic.write_reg(REG_TIPG, 10 | (8 << 10) | (6 << 20));

    *NIC.lock() = Some(nic);
    Ok(mac)
}

pub fn send_frame(frame: &[u8]) -> Result<(), &'static str> {
    if frame.is_empty() || frame.len() > 2048 {
        return Err("invalid ethernet frame length");
    }
    let mut guard = NIC.lock();
    let nic = guard.as_mut().ok_or("e1000 NIC not initialized")?;

    let idx = nic.tx_tail;
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), nic.tx_bufs[idx], frame.len());
        let desc_ptr = nic.tx_ring.add(idx);
        let mut desc = core::ptr::read_volatile(desc_ptr);
        desc.length = frame.len() as u16;
        desc.cmd = TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS;
        desc.status = 0;
        core::ptr::write_volatile(desc_ptr, desc);
    }
    fence(Ordering::SeqCst);

    nic.tx_tail = (idx + 1) % NUM_TX_DESC;
    nic.write_reg(REG_TDT, nic.tx_tail as u32);

    // Wait briefly for hardware DD bit
    for _ in 0..100_000 {
        let status = unsafe { core::ptr::read_volatile(nic.tx_ring.add(idx)).status };
        if (status & DESC_STATUS_DD) != 0 {
            break;
        }
        core::hint::spin_loop();
    }

    nic.tx_packets += 1;
    nic.tx_bytes += frame.len() as u64;
    Ok(())
}

pub fn recv_frame() -> Option<Vec<u8>> {
    let mut guard = NIC.lock();
    let nic = guard.as_mut()?;

    let idx = nic.rx_cur;
    let desc = unsafe { core::ptr::read_volatile(nic.rx_ring.add(idx)) };
    if (desc.status & DESC_STATUS_DD) == 0 {
        return None;
    }

    let len = (desc.length as usize).min(2048);
    let mut data = Vec::with_capacity(len);
    unsafe {
        let slice = core::slice::from_raw_parts(nic.rx_bufs[idx], len);
        data.extend_from_slice(slice);
        let mut reset_desc = desc;
        reset_desc.status = 0;
        core::ptr::write_volatile(nic.rx_ring.add(idx), reset_desc);
    }
    fence(Ordering::SeqCst);

    nic.write_reg(REG_RDT, idx as u32);
    nic.rx_cur = (idx + 1) % NUM_RX_DESC;
    nic.rx_packets += 1;
    nic.rx_bytes += len as u64;
    Some(data)
}

pub fn stats() -> E1000Stats {
    let guard = NIC.lock();
    if let Some(nic) = guard.as_ref() {
        let link_up = (nic.read_reg(REG_STATUS) & 0x02) != 0;
        E1000Stats {
            present: true,
            link_up,
            mac: nic.mac,
            mmio_phys: nic.mmio_phys,
            rx_packets: nic.rx_packets,
            tx_packets: nic.tx_packets,
            rx_bytes: nic.rx_bytes,
            tx_bytes: nic.tx_bytes,
        }
    } else {
        E1000Stats {
            present: false,
            link_up: false,
            mac: [0; 6],
            mmio_phys: 0,
            rx_packets: 0,
            tx_packets: 0,
            rx_bytes: 0,
            tx_bytes: 0,
        }
    }
}
