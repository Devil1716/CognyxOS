use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::interrupts;

const RING_CAPACITY: usize = 128;
const MSG_MAX: usize = 120;

#[derive(Clone, Copy)]
struct LogEntry {
    tick: u64,
    level: [u8; 4],
    len: usize,
    msg: [u8; MSG_MAX],
}

impl LogEntry {
    const fn empty() -> Self {
        Self {
            tick: 0,
            level: *b"INFO",
            len: 0,
            msg: [0u8; MSG_MAX],
        }
    }
}

struct RingBuffer {
    entries: [LogEntry; RING_CAPACITY],
    head: usize,
    count: usize,
}

impl RingBuffer {
    const fn new() -> Self {
        Self {
            entries: [LogEntry::empty(); RING_CAPACITY],
            head: 0,
            count: 0,
        }
    }

    fn push(&mut self, level: &str, text: &str) {
        let idx = (self.head + self.count) % RING_CAPACITY;
        if self.count == RING_CAPACITY {
            self.head = (self.head + 1) % RING_CAPACITY;
        } else {
            self.count += 1;
        }
        let mut entry = LogEntry::empty();
        entry.tick = interrupts::ticks();
        let lb = level.as_bytes();
        let mut lv = *b"    ";
        for i in 0..lb.len().min(4) {
            lv[i] = lb[i];
        }
        entry.level = lv;
        let bytes = text.as_bytes();
        let n = bytes.len().min(MSG_MAX);
        entry.msg[..n].copy_from_slice(&bytes[..n]);
        entry.len = n;
        self.entries[idx] = entry;
    }
}

static RING: Mutex<RingBuffer> = Mutex::new(RingBuffer::new());

pub fn log(level: &str, msg: &str) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        RING.lock().push(level, msg);
    });
}

pub fn dump() -> Vec<String> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let ring = RING.lock();
        let mut out = Vec::with_capacity(ring.count);
        for i in 0..ring.count {
            let idx = (ring.head + i) % RING_CAPACITY;
            let e = &ring.entries[idx];
            // PIT runs at ~18.2065 Hz -> ms ≈ tick * 55
            let ms = e.tick.saturating_mul(55);
            let secs = ms / 1000;
            let rem_ms = ms % 1000;
            let lv = core::str::from_utf8(&e.level).unwrap_or("INFO").trim();
            let msg = core::str::from_utf8(&e.msg[..e.len]).unwrap_or("");
            out.push(format!("[{:4}.{:03}s] [{:<4}] {}", secs, rem_ms, lv, msg));
        }
        out
    })
}
