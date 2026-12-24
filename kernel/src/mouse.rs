use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use spin::Mutex;
use x86_64::instructions::port::Port;

static MOUSE_X: AtomicI32 = AtomicI32::new(640);
static MOUSE_Y: AtomicI32 = AtomicI32::new(360);
static MOUSE_BUTTONS: AtomicU8 = AtomicU8::new(0);
static MOUSE_READY: AtomicBool = AtomicBool::new(false);
static MAX_X: AtomicI32 = AtomicI32::new(1279);
static MAX_Y: AtomicI32 = AtomicI32::new(719);

struct MouseState {
    cycle: u8,
    packet: [u8; 3],
}

static STATE: Mutex<MouseState> = Mutex::new(MouseState {
    cycle: 0,
    packet: [0; 3],
});

fn wait_write() {
    let mut status: Port<u8> = Port::new(0x64);
    for _ in 0..100_000 {
        if (unsafe { status.read() } & 0x02) == 0 {
            return;
        }
    }
}

fn wait_read() {
    let mut status: Port<u8> = Port::new(0x64);
    for _ in 0..100_000 {
        if (unsafe { status.read() } & 0x01) != 0 {
            return;
        }
    }
}

fn mouse_write(data: u8) {
    wait_write();
    unsafe {
        Port::<u8>::new(0x64).write(0xD4);
        wait_write();
        Port::<u8>::new(0x60).write(data);
    }
}

fn mouse_read() -> u8 {
    wait_read();
    unsafe { Port::<u8>::new(0x60).read() }
}

pub fn init(screen_w: usize, screen_h: usize) {
    MAX_X.store((screen_w.saturating_sub(1)) as i32, Ordering::Relaxed);
    MAX_Y.store((screen_h.saturating_sub(1)) as i32, Ordering::Relaxed);
    MOUSE_X.store((screen_w / 2) as i32, Ordering::Relaxed);
    MOUSE_Y.store((screen_h / 2) as i32, Ordering::Relaxed);

    x86_64::instructions::interrupts::without_interrupts(|| {
        unsafe {
            // Enable auxiliary PS/2 mouse device
            wait_write();
            Port::<u8>::new(0x64).write(0xA8);

            // Enable IRQ12 in PS/2 controller configuration byte
            wait_write();
            Port::<u8>::new(0x64).write(0x20);
            let mut config = mouse_read();
            config |= 0x02; // Enable IRQ12
            config &= !0x20; // Enable mouse clock
            wait_write();
            Port::<u8>::new(0x64).write(0x60);
            wait_write();
            Port::<u8>::new(0x60).write(config);

            // Use default settings (0xF6)
            mouse_write(0xF6);
            let _ = mouse_read();

            // Enable packet streaming (0xF4)
            mouse_write(0xF4);
            let _ = mouse_read();
        }
    });

    MOUSE_READY.store(true, Ordering::Relaxed);
}

pub fn on_irq_byte(byte: u8) {
    let mut st = STATE.lock();
    match st.cycle {
        0 => {
            // Bit 3 is always 1 in first byte of a valid PS/2 packet
            if (byte & 0x08) != 0 {
                st.packet[0] = byte;
                st.cycle = 1;
            }
        }
        1 => {
            st.packet[1] = byte;
            st.cycle = 2;
        }
        _ => {
            st.packet[2] = byte;
            st.cycle = 0;
            let flags = st.packet[0];
            let dx = st.packet[1] as i8 as i32;
            let dy = st.packet[2] as i8 as i32;
            let nx = (MOUSE_X.load(Ordering::Relaxed) + dx).clamp(0, MAX_X.load(Ordering::Relaxed));
            let ny = (MOUSE_Y.load(Ordering::Relaxed) - dy).clamp(0, MAX_Y.load(Ordering::Relaxed));
            MOUSE_X.store(nx, Ordering::Relaxed);
            MOUSE_Y.store(ny, Ordering::Relaxed);
            MOUSE_BUTTONS.store(flags & 0x07, Ordering::Relaxed);
        }
    }
}

pub fn position() -> (i32, i32, u8) {
    (
        MOUSE_X.load(Ordering::Relaxed),
        MOUSE_Y.load(Ordering::Relaxed),
        MOUSE_BUTTONS.load(Ordering::Relaxed),
    )
}

pub fn is_ready() -> bool {
    MOUSE_READY.load(Ordering::Relaxed)
}
