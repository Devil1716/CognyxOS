use bootloader_api::info::{MemoryRegionKind, MemoryRegions};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use linked_list_allocator::LockedHeap;
use spin::Mutex;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

pub const HEAP_START: usize = 0x_4444_4444_0000;
pub const HEAP_SIZE: usize = 16 * 1024 * 1024; // 16 MiB kernel heap (double-buffered compositor + wallpaper)
const MMIO_VIRT_BASE: u64 = 0x_5555_0000_0000;

#[global_allocator]
pub static ALLOCATOR: LockedHeap = LockedHeap::empty();

static TOTAL_USABLE_BYTES: AtomicUsize = AtomicUsize::new(0);
static USABLE_REGION_COUNT: AtomicUsize = AtomicUsize::new(0);
static TOTAL_REGION_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOCATED_FRAMES: AtomicUsize = AtomicUsize::new(0);
static NEXT_MMIO_VIRT: AtomicU64 = AtomicU64::new(MMIO_VIRT_BASE);

struct MemoryManager {
    mapper: OffsetPageTable<'static>,
    frame_allocator: BootInfoFrameAllocator,
    phys_offset: VirtAddr,
}

static MEM_MGR: Mutex<Option<MemoryManager>> = Mutex::new(None);

#[derive(Debug, Clone, Copy)]
pub struct MemoryStats {
    pub total_usable_bytes: usize,
    pub total_usable_frames: usize,
    pub allocated_frames: usize,
    pub usable_regions: usize,
    pub total_regions: usize,
    pub heap_start: usize,
    pub heap_size: usize,
    pub heap_used: usize,
    pub heap_free: usize,
}

pub fn stats() -> MemoryStats {
    let (heap_used, heap_free) = x86_64::instructions::interrupts::without_interrupts(|| {
        let h = ALLOCATOR.lock();
        (h.used(), h.free())
    });
    let total_usable_bytes = TOTAL_USABLE_BYTES.load(Ordering::Relaxed);
    MemoryStats {
        total_usable_bytes,
        total_usable_frames: total_usable_bytes / 4096,
        allocated_frames: ALLOCATED_FRAMES.load(Ordering::Relaxed),
        usable_regions: USABLE_REGION_COUNT.load(Ordering::Relaxed),
        total_regions: TOTAL_REGION_COUNT.load(Ordering::Relaxed),
        heap_start: HEAP_START,
        heap_size: HEAP_SIZE,
        heap_used,
        heap_free,
    }
}

pub struct BootInfoFrameAllocator {
    memory_regions: &'static MemoryRegions,
    region_idx: usize,
    next_addr: u64,
}

impl BootInfoFrameAllocator {
    pub unsafe fn init(memory_regions: &'static MemoryRegions) -> Self {
        let mut usable_bytes = 0usize;
        let mut usable_count = 0usize;
        let total_count = memory_regions.len();

        for region in memory_regions.iter() {
            if region.kind == MemoryRegionKind::Usable {
                usable_bytes = usable_bytes.saturating_add((region.end - region.start) as usize);
                usable_count += 1;
            }
        }

        TOTAL_USABLE_BYTES.store(usable_bytes, Ordering::Relaxed);
        USABLE_REGION_COUNT.store(usable_count, Ordering::Relaxed);
        TOTAL_REGION_COUNT.store(total_count, Ordering::Relaxed);

        Self {
            memory_regions,
            region_idx: 0,
            next_addr: 0,
        }
    }
}

unsafe impl FrameAllocator<Size4KiB> for BootInfoFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame> {
        while self.region_idx < self.memory_regions.len() {
            let region = &self.memory_regions[self.region_idx];
            if region.kind != MemoryRegionKind::Usable {
                self.region_idx += 1;
                self.next_addr = 0;
                continue;
            }
            if self.next_addr < region.start {
                self.next_addr = (region.start + 4095) & !4095;
            }
            if self.next_addr + 4096 <= region.end {
                let addr = self.next_addr;
                self.next_addr += 4096;
                ALLOCATED_FRAMES.fetch_add(1, Ordering::Relaxed);
                return Some(PhysFrame::containing_address(PhysAddr::new(addr)));
            }
            self.region_idx += 1;
            self.next_addr = 0;
        }
        None
    }
}

pub unsafe fn init_offset_page_table(physical_memory_offset: VirtAddr) -> OffsetPageTable<'static> {
    let level_4_table = active_level_4_table(physical_memory_offset);
    OffsetPageTable::new(level_4_table, physical_memory_offset)
}

unsafe fn active_level_4_table(physical_memory_offset: VirtAddr) -> &'static mut PageTable {
    let (level_4_table_frame, _) = Cr3::read();
    let phys = level_4_table_frame.start_address();
    let virt = physical_memory_offset + phys.as_u64();
    let page_table_ptr: *mut PageTable = virt.as_mut_ptr();
    &mut *page_table_ptr
}

pub fn init_heap(
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<(), &'static str> {
    let page_range = {
        let heap_start = VirtAddr::new(HEAP_START as u64);
        let heap_end = heap_start + HEAP_SIZE as u64 - 1u64;
        let heap_start_page = Page::containing_address(heap_start);
        let heap_end_page = Page::containing_address(heap_end);
        Page::range_inclusive(heap_start_page, heap_end_page)
    };

    for page in page_range {
        let frame = frame_allocator
            .allocate_frame()
            .ok_or("out of physical frames for heap")?;
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        unsafe {
            mapper
                .map_to(page, frame, flags, frame_allocator)
                .map_err(|_| "failed to map heap page")?
                .flush();
        }
    }

    unsafe {
        ALLOCATOR.lock().init(HEAP_START as *mut u8, HEAP_SIZE);
    }

    Ok(())
}

pub fn install_global_manager(
    mapper: OffsetPageTable<'static>,
    frame_allocator: BootInfoFrameAllocator,
    phys_offset: VirtAddr,
) {
    *MEM_MGR.lock() = Some(MemoryManager {
        mapper,
        frame_allocator,
        phys_offset,
    });
}

/// Allocate a zeroed 4 KiB physically-backed DMA frame and return (phys_addr, virt_ptr).
pub fn alloc_dma_frame() -> Option<(PhysAddr, *mut u8)> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut guard = MEM_MGR.lock();
        let mgr = guard.as_mut()?;
        let frame = mgr.frame_allocator.allocate_frame()?;
        let phys = frame.start_address();
        let virt = (mgr.phys_offset + phys.as_u64()).as_mut_ptr::<u8>();
        unsafe {
            core::ptr::write_bytes(virt, 0, 4096);
        }
        Some((phys, virt))
    })
}

/// Map a physical MMIO region (e.g. PCI BAR0) into kernel virtual address space.
pub fn map_mmio(phys_base: u64, size: usize) -> Result<VirtAddr, &'static str> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut guard = MEM_MGR.lock();
        let mgr = guard.as_mut().ok_or("memory manager not initialized")?;
        let offset_in_page = phys_base & 0xFFF;
        let aligned_phys = phys_base & !0xFFF;
        let total_bytes = (size as u64 + offset_in_page + 0xFFF) & !0xFFF;
        let num_pages = (total_bytes / 4096) as usize;

        let virt_base = NEXT_MMIO_VIRT.fetch_add(total_bytes + 4096, Ordering::SeqCst);
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::NO_CACHE
            | PageTableFlags::WRITE_THROUGH;

        for i in 0..num_pages {
            let paddr = PhysAddr::new(aligned_phys + (i as u64) * 4096);
            let vaddr = VirtAddr::new(virt_base + (i as u64) * 4096);
            let frame = PhysFrame::<Size4KiB>::containing_address(paddr);
            let page = Page::<Size4KiB>::containing_address(vaddr);
            unsafe {
                mgr.mapper
                    .map_to(page, frame, flags, &mut mgr.frame_allocator)
                    .map_err(|_| "failed to map MMIO page")?
                    .flush();
            }
        }
        Ok(VirtAddr::new(virt_base + offset_in_page))
    })
}

/// Map (or reuse if already mapped) a 4 KiB Ring 3 user-accessible page at `virt_addr`.
/// Returns a kernel-accessible pointer to the underlying physical frame so the kernel can copy code/data into it.
pub fn map_user_page(virt_addr: VirtAddr) -> Result<*mut u8, &'static str> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut guard = MEM_MGR.lock();
        let mgr = guard.as_mut().ok_or("memory manager not initialized")?;
        let page = Page::<Size4KiB>::containing_address(virt_addr);
        if let Ok(existing_frame) = mgr.mapper.translate_page(page) {
            let virt = (mgr.phys_offset + existing_frame.start_address().as_u64()).as_mut_ptr::<u8>();
            return Ok(virt);
        }
        let frame = mgr
            .frame_allocator
            .allocate_frame()
            .ok_or("out of physical frames for user page")?;
        let phys = frame.start_address();
        let virt = (mgr.phys_offset + phys.as_u64()).as_mut_ptr::<u8>();
        unsafe {
            core::ptr::write_bytes(virt, 0, 4096);
        }
        let leaf_flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE;
        let parent_flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE;
        unsafe {
            mgr.mapper
                .map_to_with_table_flags(page, frame, leaf_flags, parent_flags, &mut mgr.frame_allocator)
                .map_err(|_| "failed to map user page")?
                .flush();
        }
        Ok(virt)
    })
}
