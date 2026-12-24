use alloc::format;
use alloc::string::String;
use x86_64::instructions::port::Port;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

fn read_cmos(reg: u8) -> u8 {
    unsafe {
        let mut addr: Port<u8> = Port::new(0x70);
        let mut data: Port<u8> = Port::new(0x71);
        addr.write(reg);
        data.read()
    }
}

fn update_in_progress() -> bool {
    (read_cmos(0x0A) & 0x80) != 0
}

fn bcd_to_bin(val: u8) -> u8 {
    (val & 0x0F) + ((val >> 4) * 10)
}

fn read_raw() -> (u8, u8, u8, u8, u8, u8, u8) {
    while update_in_progress() {
        core::hint::spin_loop();
    }
    let sec = read_cmos(0x00);
    let min = read_cmos(0x02);
    let hour = read_cmos(0x04);
    let day = read_cmos(0x07);
    let month = read_cmos(0x08);
    let year = read_cmos(0x09);
    let century = read_cmos(0x32);
    (sec, min, hour, day, month, year, century)
}

pub fn read_datetime() -> DateTime {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut first = read_raw();
        for _ in 0..8 {
            let second = read_raw();
            if first == second {
                break;
            }
            first = second;
        }
        let (mut sec, mut min, mut hour, mut day, mut month, mut year, mut century) = first;
        let reg_b = read_cmos(0x0B);

        let is_binary = (reg_b & 0x04) != 0;
        let is_24h = (reg_b & 0x02) != 0;

        if !is_binary {
            sec = bcd_to_bin(sec);
            min = bcd_to_bin(min);
            let pm = (hour & 0x80) != 0;
            hour = bcd_to_bin(hour & 0x7F);
            if !is_24h {
                if pm && hour < 12 {
                    hour += 12;
                } else if !pm && hour == 12 {
                    hour = 0;
                }
            }
            day = bcd_to_bin(day);
            month = bcd_to_bin(month);
            year = bcd_to_bin(year);
            century = bcd_to_bin(century);
        } else if !is_24h {
            let pm = (hour & 0x80) != 0;
            hour &= 0x7F;
            if pm && hour < 12 {
                hour += 12;
            } else if !pm && hour == 12 {
                hour = 0;
            }
        }

        let cent = if century >= 19 && century <= 25 {
            century as u16
        } else {
            20
        };
        let full_year = cent * 100 + year as u16;

        DateTime {
            year: full_year,
            month,
            day,
            hour,
            minute: min,
            second: sec,
        }
    })
}

pub fn format_utc() -> String {
    let dt = read_datetime();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

pub fn format_time_short() -> String {
    let dt = read_datetime();
    format!("{:02}:{:02}:{:02}Z", dt.hour, dt.minute, dt.second)
}
