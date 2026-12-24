use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::{dmesg, fb, interrupts, memory, rtc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Ready,
    Sleeping,
    Terminated,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Running => "RUNNING",
            TaskState::Ready => "READY",
            TaskState::Sleeping => "SLEEPING",
            TaskState::Terminated => "TERMINATED",
        }
    }
}

#[derive(Debug, Clone)]
pub enum TaskKind {
    Idle,
    Init,
    Shell,
    SysMonitor,
    Heartbeat,
    DiskDaemon,
    Worker { work_counter: u64 },
}

#[derive(Debug, Clone)]
struct Task {
    pid: u32,
    name: String,
    subsystem: &'static str,
    state: TaskState,
    priority: u8,
    ticks: u64,
    runs: u64,
    interval_ticks: u64,
    next_run_tick: u64,
    kind: TaskKind,
}

#[derive(Debug, Clone)]
pub struct TaskSnapshot {
    pub pid: u32,
    pub name: String,
    pub subsystem: &'static str,
    pub state: TaskState,
    pub priority: u8,
    pub ticks: u64,
    pub runs: u64,
}

struct Scheduler {
    next_pid: u32,
    tasks: Vec<Task>,
}

static SCHED: Mutex<Scheduler> = Mutex::new(Scheduler {
    next_pid: 1,
    tasks: Vec::new(),
});

static NEED_RESCHED: AtomicBool = AtomicBool::new(false);
static PENDING_TICKS: AtomicU64 = AtomicU64::new(0);
static CURRENT_PID: AtomicU32 = AtomicU32::new(2);
static HEARTBEAT_COUNT: AtomicU64 = AtomicU64::new(0);

pub fn init() {
    let mut s = SCHED.lock();
    s.tasks.clear();
    s.next_pid = 6;
    let now = interrupts::ticks();

    s.tasks.push(Task {
        pid: 0,
        name: String::from("swapper/0"),
        subsystem: "kernel/idle",
        state: TaskState::Sleeping,
        priority: 0,
        ticks: 1,
        runs: 1,
        interval_ticks: 0,
        next_run_tick: u64::MAX,
        kind: TaskKind::Idle,
    });
    s.tasks.push(Task {
        pid: 1,
        name: String::from("init"),
        subsystem: "kernel/init",
        state: TaskState::Sleeping,
        priority: 10,
        ticks: 1,
        runs: 1,
        interval_ticks: 0,
        next_run_tick: u64::MAX,
        kind: TaskKind::Init,
    });
    s.tasks.push(Task {
        pid: 2,
        name: String::from("cognyx-sh"),
        subsystem: "shell/tty",
        state: TaskState::Running,
        priority: 8,
        ticks: 1,
        runs: 1,
        interval_ticks: 1,
        next_run_tick: now,
        kind: TaskKind::Shell,
    });
    s.tasks.push(Task {
        pid: 3,
        name: String::from("sys-monitor"),
        subsystem: "kernel/mon",
        state: TaskState::Ready,
        priority: 6,
        ticks: 0,
        runs: 0,
        interval_ticks: 18, // ~1 second at 18.2 Hz PIT
        next_run_tick: now + 1,
        kind: TaskKind::SysMonitor,
    });
    s.tasks.push(Task {
        pid: 4,
        name: String::from("kheartbeat"),
        subsystem: "kernel/sched",
        state: TaskState::Ready,
        priority: 5,
        ticks: 0,
        runs: 0,
        interval_ticks: 9, // ~0.5 second
        next_run_tick: now + 1,
        kind: TaskKind::Heartbeat,
    });
    s.tasks.push(Task {
        pid: 5,
        name: String::from("kdiskd"),
        subsystem: "fs/ata-pio",
        state: TaskState::Sleeping,
        priority: 4,
        ticks: 0,
        runs: 0,
        interval_ticks: 36, // ~2 seconds
        next_run_tick: now + 10,
        kind: TaskKind::DiskDaemon,
    });
    CURRENT_PID.store(2, Ordering::Relaxed);
}

/// Called from IRQ0 timer interrupt handler (lock-free!).
pub fn on_timer_tick() {
    PENDING_TICKS.fetch_add(1, Ordering::Relaxed);
    NEED_RESCHED.store(true, Ordering::Release);
}

pub fn current_pid() -> u32 {
    CURRENT_PID.load(Ordering::Relaxed)
}

pub fn heartbeat_count() -> u64 {
    HEARTBEAT_COUNT.load(Ordering::Relaxed)
}

pub fn spawn(name: &str) -> u32 {
    let pid = x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = SCHED.lock();
        let pid = s.next_pid;
        s.next_pid += 1;
        let now = interrupts::ticks();
        s.tasks.push(Task {
            pid,
            name: String::from(name),
            subsystem: "worker/kthread",
            state: TaskState::Ready,
            priority: 5,
            ticks: 1,
            runs: 1,
            interval_ticks: 2, // runs frequently so ticks visibly accumulate
            next_run_tick: now,
            kind: TaskKind::Worker { work_counter: 1 },
        });
        pid
    });
    dmesg::log("INFO", &format!("sched: spawned kernel task '{}' (pid={})", name, pid));
    pid
}

pub fn kill(pid: u32) -> Result<String, &'static str> {
    if pid <= 2 {
        return Err("cannot kill protected core task (pid 0..2)");
    }
    let res = x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = SCHED.lock();
        for t in s.tasks.iter_mut() {
            if t.pid == pid {
                if t.state == TaskState::Terminated {
                    return Err("task already terminated");
                }
                t.state = TaskState::Terminated;
                return Ok(t.name.clone());
            }
        }
        Err("no such pid")
    });
    if let Ok(ref name) = res {
        dmesg::log("INFO", &format!("sched: terminated task '{}' (pid={})", name, pid));
    }
    res
}

pub fn yield_now() {
    NEED_RESCHED.store(true, Ordering::Release);
    tick_run();
}

/// Cooperative/tick-driven scheduler step executed in the kernel main loop.
pub fn tick_run() {
    if !NEED_RESCHED.swap(false, Ordering::AcqRel) {
        return;
    }

    let delta = PENDING_TICKS.swap(0, Ordering::AcqRel).max(1);
    let now = interrupts::ticks();
    let mut update_bar = false;
    let mut active_tasks = 0usize;

    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = SCHED.lock();

        // Credit the currently running foreground task (shell) with elapsed ticks
        let cur = CURRENT_PID.load(Ordering::Relaxed);
        for t in s.tasks.iter_mut() {
            if t.pid == cur && t.state == TaskState::Running {
                t.ticks = t.ticks.saturating_add(delta);
                t.runs = t.runs.saturating_add(1);
            }
        }

        // Run due background kernel tasks
        for t in s.tasks.iter_mut() {
            if t.state == TaskState::Terminated {
                continue;
            }
            active_tasks += 1;
            if t.interval_ticks == 0 || now < t.next_run_tick {
                continue;
            }
            if matches!(t.kind, TaskKind::Shell | TaskKind::Idle | TaskKind::Init) {
                continue;
            }

            // Transition to RUNNING, execute real task step, account ticks, return to READY/SLEEPING
            let prev = CURRENT_PID.swap(t.pid, Ordering::Relaxed);
            t.state = TaskState::Running;
            t.runs = t.runs.saturating_add(1);
            t.ticks = t.ticks.saturating_add(1);
            t.next_run_tick = now.saturating_add(t.interval_ticks);

            match t.kind {
                TaskKind::SysMonitor => {
                    update_bar = true;
                    t.state = TaskState::Sleeping;
                }
                TaskKind::Heartbeat => {
                    HEARTBEAT_COUNT.fetch_add(1, Ordering::Relaxed);
                    t.state = TaskState::Ready;
                }
                TaskKind::DiskDaemon => {
                    t.state = TaskState::Sleeping;
                }
                TaskKind::Worker { ref mut work_counter } => {
                    *work_counter = work_counter.wrapping_add(1);
                    t.state = TaskState::Ready;
                }
                _ => {}
            }
            CURRENT_PID.store(prev, Ordering::Relaxed);
        }
    });

    if update_bar {
        let st = memory::stats();
        let ram_mib = st.total_usable_bytes / (1024 * 1024);
        let secs = now / 18;
        let clock = rtc::format_time_short();
        let header = format!(
            "COGNYX OS v0.3.0  |  RAM: {} MiB  |  Tasks: {}  |  Up: {}s  |  {}",
            ram_mib, active_tasks, secs, clock
        );
        fb::update_header(&header);
    }
}

pub fn list() -> Vec<TaskSnapshot> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        SCHED
            .lock()
            .tasks
            .iter()
            .map(|t| TaskSnapshot {
                pid: t.pid,
                name: t.name.clone(),
                subsystem: t.subsystem,
                state: t.state,
                priority: t.priority,
                ticks: t.ticks,
                runs: t.runs,
            })
            .collect()
    })
}
