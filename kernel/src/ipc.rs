use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use spin::Mutex;

struct Message {
    sender_pid: u32,
    data: Vec<u8>,
}

struct IpcTable {
    next_id: u32,
    channels: BTreeMap<u32, VecDeque<Message>>,
}

static IPC: Mutex<IpcTable> = Mutex::new(IpcTable {
    next_id: 1,
    channels: BTreeMap::new(),
});

pub fn create_channel() -> u32 {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut tbl = IPC.lock();
        let id = tbl.next_id;
        tbl.next_id += 1;
        tbl.channels.insert(id, VecDeque::new());
        id
    })
}

pub fn send(chan_id: u32, sender_pid: u32, data: &[u8]) -> Result<usize, &'static str> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut tbl = IPC.lock();
        let q = tbl.channels.entry(chan_id).or_insert_with(VecDeque::new);
        if q.len() >= 32 {
            return Err("IPC channel full");
        }
        q.push_back(Message {
            sender_pid,
            data: data.to_vec(),
        });
        Ok(data.len())
    })
}

pub fn recv(chan_id: u32) -> Result<Option<(u32, Vec<u8>)>, &'static str> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut tbl = IPC.lock();
        let Some(q) = tbl.channels.get_mut(&chan_id) else {
            return Err("no such IPC channel");
        };
        Ok(q.pop_front().map(|m| (m.sender_pid, m.data)))
    })
}
