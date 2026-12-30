//! What a program should take of the memory of a card that it shares (DECISIONS.md #236).

use pragma_rhi::MemoryBudget;

/// The most that is left to other programs: Windows, its desktop and a browser hold about 480 MiB.
const OTHERS: u64 = 512 << 20;

/// What the renderer counts on, for [`spare_memory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpareMemory {
    /// All that this program should hold, in bytes.
    pub all: u64,
    /// What is left of it.
    pub free: u64,
    /// How much of that a choice should leave for what comes later, as the meshes of the next place: a quarter of all.
    pub later: u64,
}

/// What a program should take of its device for what it can do without: a cache, or a higher level. Less than
/// [`MemoryBudget::available`]: Windows gives nearly the whole card to each program and moves memory out when they
/// take it, so 512 MiB stay for the others, or half of a card of less than 1 GiB, and an eighth of the rest. A
/// device that keeps nothing back for others has none, as that of Null.
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{DeviceDescriptor, Instance, InstanceDescriptor};
/// use pragma_renderer_core::spare_memory;
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// // Null has 1 GiB; with a limit it is a card that others use too.
/// let card = adapter.with_memory_limit(896 << 20).request_device(&DeviceDescriptor::default())?;
/// assert_eq!(spare_memory(&card.memory_budget()?).all, 448 << 20);
/// # Ok::<(), pragma_renderer_core::pragma_rhi::RhiError>(())
/// ```
#[must_use]
pub fn spare_memory(now: &MemoryBudget) -> SpareMemory {
    let most = now.limit.min(now.budget);
    if now.limit >= now.heap {
        return SpareMemory {
            all: most,
            free: now.available(),
            later: 0,
        };
    }
    let own = now.heap.saturating_sub(OTHERS.min(now.heap >> 1));
    let own = own.saturating_sub(own >> 3);
    let all = most.min(own);
    SpareMemory {
        all,
        free: now.available().min(own.saturating_sub(now.used)),
        later: all >> 2,
    }
}
