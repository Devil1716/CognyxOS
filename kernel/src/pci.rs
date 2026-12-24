use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;
use x86_64::instructions::port::Port;

const PCI_CONFIG_ADDR: u16 = 0xCF8;
const PCI_CONFIG_DATA: u16 = 0xCFC;

#[derive(Debug, Clone)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub rev_id: u8,
}

static DEVICES: Mutex<Vec<PciDevice>> = Mutex::new(Vec::new());

pub fn read_u32(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let address: u32 = 0x8000_0000
        | ((bus as u32) << 16)
        | (((device as u32) & 0x1F) << 11)
        | (((function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC);
    unsafe {
        let mut addr_port: Port<u32> = Port::new(PCI_CONFIG_ADDR);
        let mut data_port: Port<u32> = Port::new(PCI_CONFIG_DATA);
        addr_port.write(address);
        data_port.read()
    }
}

pub fn write_u32(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    let address: u32 = 0x8000_0000
        | ((bus as u32) << 16)
        | (((device as u32) & 0x1F) << 11)
        | (((function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC);
    unsafe {
        let mut addr_port: Port<u32> = Port::new(PCI_CONFIG_ADDR);
        let mut data_port: Port<u32> = Port::new(PCI_CONFIG_DATA);
        addr_port.write(address);
        data_port.write(value);
    }
}

pub fn find_device(vendor_id: u16, device_id: u16) -> Option<PciDevice> {
    DEVICES
        .lock()
        .iter()
        .find(|d| d.vendor_id == vendor_id && d.device_id == device_id)
        .cloned()
}

pub fn enable_bus_master_and_mem(dev: &PciDevice) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let cmd_status = read_u32(dev.bus, dev.device, dev.function, 0x04);
        // Bit 1 = Memory Space Enable, Bit 2 = Bus Master Enable
        let updated = cmd_status | 0x0006;
        write_u32(dev.bus, dev.device, dev.function, 0x04, updated);
    });
}

pub fn read_bar0(dev: &PciDevice) -> u64 {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let bar0 = read_u32(dev.bus, dev.device, dev.function, 0x10);
        let is_64bit = (bar0 & 0x06) == 0x04;
        let low = (bar0 & !0x0F) as u64;
        if is_64bit {
            let high = read_u32(dev.bus, dev.device, dev.function, 0x14) as u64;
            (high << 32) | low
        } else {
            low
        }
    })
}

pub fn vendor_name(vendor_id: u16) -> &'static str {
    match vendor_id {
        0x8086 => "Intel Corporation",
        0x1234 => "QEMU / Bochs",
        0x1AF4 => "Red Hat, Inc. (VirtIO)",
        0x1B36 => "Red Hat, Inc. (QEMU PCIe)",
        0x10EC => "Realtek Semiconductor",
        0x1022 => "AMD",
        0x10DE => "NVIDIA Corporation",
        0x15AD => "VMware",
        _ => "Unknown Vendor",
    }
}

pub fn class_name(class_code: u8, subclass: u8) -> &'static str {
    match (class_code, subclass) {
        (0x01, 0x01) => "IDE interface",
        (0x01, 0x06) => "SATA controller",
        (0x01, 0x08) => "NVMe controller",
        (0x01, _) => "Mass storage controller",
        (0x02, 0x00) => "Ethernet controller",
        (0x02, _) => "Network controller",
        (0x03, 0x00) => "VGA compatible controller",
        (0x03, _) => "Display controller",
        (0x04, _) => "Multimedia controller",
        (0x05, _) => "Memory controller",
        (0x06, 0x00) => "Host bridge",
        (0x06, 0x01) => "ISA bridge",
        (0x06, 0x04) => "PCI bridge",
        (0x06, 0x80) => "Bridge",
        (0x06, _) => "Bridge device",
        (0x07, _) => "Communication controller",
        (0x08, _) => "System peripheral",
        (0x0C, 0x03) => "USB controller",
        (0x0C, 0x05) => "SMBus controller",
        (0x0C, _) => "Serial bus controller",
        _ => "PCI device",
    }
}

pub fn device_name(vendor_id: u16, device_id: u16) -> Option<&'static str> {
    match (vendor_id, device_id) {
        (0x8086, 0x1237) => Some("440FX - 82441FX PMC"),
        (0x8086, 0x7000) => Some("82371SB PIIX3 ISA"),
        (0x8086, 0x7010) => Some("82371SB PIIX3 IDE"),
        (0x8086, 0x7113) => Some("82371AB/EB/MB PIIX4 ACPI"),
        (0x8086, 0x100E) => Some("82540EM Gigabit Ethernet"),
        (0x8086, 0x29C0) => Some("Q35 DRAM Controller"),
        (0x8086, 0x2918) => Some("ICH9 LPC Interface Bridge"),
        (0x8086, 0x2922) => Some("ICH9 6-port SATA AHCI"),
        (0x8086, 0x2930) => Some("ICH9 SMBus Controller"),
        (0x1234, 0x1111) => Some("QEMU Standard VGA (Bochs VBE)"),
        _ => None,
    }
}

pub fn enumerate() -> usize {
    let mut found = Vec::new();
    x86_64::instructions::interrupts::without_interrupts(|| {
        for bus in 0..8u8 {
            for dev in 0..32u8 {
                let id0 = read_u32(bus, dev, 0, 0x00);
                let vendor = (id0 & 0xFFFF) as u16;
                if vendor == 0xFFFF {
                    continue;
                }
                let hdr = ((read_u32(bus, dev, 0, 0x0C) >> 16) & 0xFF) as u8;
                let max_fn = if (hdr & 0x80) != 0 { 8 } else { 1 };
                for func in 0..max_fn {
                    let id = read_u32(bus, dev, func, 0x00);
                    let v = (id & 0xFFFF) as u16;
                    if v == 0xFFFF {
                        continue;
                    }
                    let d = ((id >> 16) & 0xFFFF) as u16;
                    let cls = read_u32(bus, dev, func, 0x08);
                    let rev_id = (cls & 0xFF) as u8;
                    let prog_if = ((cls >> 8) & 0xFF) as u8;
                    let subclass = ((cls >> 16) & 0xFF) as u8;
                    let class_code = ((cls >> 24) & 0xFF) as u8;
                    found.push(PciDevice {
                        bus,
                        device: dev,
                        function: func,
                        vendor_id: v,
                        device_id: d,
                        class_code,
                        subclass,
                        prog_if,
                        rev_id,
                    });
                }
            }
        }
    });
    let count = found.len();
    *DEVICES.lock() = found;
    count
}

pub fn devices() -> Vec<PciDevice> {
    DEVICES.lock().clone()
}

pub fn format_lspci() -> String {
    let devs = devices();
    let mut out = String::new();
    for d in devs {
        let cname = class_name(d.class_code, d.subclass);
        let vname = vendor_name(d.vendor_id);
        let dname = device_name(d.vendor_id, d.device_id).unwrap_or("");
        if dname.is_empty() {
            out.push_str(&format!(
                "{:02x}:{:02x}.{} {}: {} [{:04x}:{:04x}] (rev {:02x})\n",
                d.bus, d.device, d.function, cname, vname, d.vendor_id, d.device_id, d.rev_id
            ));
        } else {
            out.push_str(&format!(
                "{:02x}:{:02x}.{} {}: {} {} [{:04x}:{:04x}] (rev {:02x})\n",
                d.bus, d.device, d.function, cname, vname, dname, d.vendor_id, d.device_id, d.rev_id
            ));
        }
    }
    out
}
