#[derive(Clone, Copy, Debug)]
pub enum Counter {
    GetNext,
    MacroCall,
    PrimitiveExpansion,
    Assignment,
    JournalPush,
    SavePush,
}

pub const COUNTERS: [(Counter, &str); 6] = [
    (Counter::GetNext, "get_next"),
    (Counter::MacroCall, "macro_calls"),
    (Counter::PrimitiveExpansion, "primitive_expansions"),
    (Counter::Assignment, "assignments"),
    (Counter::JournalPush, "journal_pushes"),
    (Counter::SavePush, "save_pushes"),
];

#[cfg(feature = "stats")]
static COUNTS: [std::sync::atomic::AtomicU64; COUNTERS.len()] =
    [const { std::sync::atomic::AtomicU64::new(0) }; COUNTERS.len()];

#[inline(always)]
pub fn bump(c: Counter) {
    #[cfg(feature = "stats")]
    COUNTS[c as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(feature = "stats"))]
    let _ = c;
}

pub fn enabled() -> bool {
    cfg!(feature = "stats")
}

pub fn snapshot() -> Vec<(&'static str, u64)> {
    COUNTERS.iter().map(|&(c, name)| (name, count(c))).collect()
}

pub fn count(c: Counter) -> u64 {
    #[cfg(feature = "stats")]
    return COUNTS[c as usize].load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(feature = "stats"))]
    {
        let _ = c;
        0
    }
}

pub fn reset() {
    #[cfg(feature = "stats")]
    for c in &COUNTS {
        c.store(0, std::sync::atomic::Ordering::Relaxed);
    }
}
