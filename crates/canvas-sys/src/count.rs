//! Only for a measurement: an allocator that counts, and says who holds what.
#![allow(clippy::all)]
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};

pub struct Count;
const EACH: i64 = 64 * 1024;
const DEEP: usize = 48;
static LIVE: AtomicI64 = AtomicI64::new(0);
static BLOCKS: AtomicI64 = AtomicI64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
static LARGE: AtomicU64 = AtomicU64::new(0);
static CLASS: [AtomicI64; 40] = [const { AtomicI64::new(0) }; 40];
static MAYBE: [AtomicU32; 65536] = [const { AtomicU32::new(0) }; 65536];
thread_local! {
    static LEFT: Cell<i64> = const { Cell::new(EACH) };
    static OFF: Cell<bool> = const { Cell::new(false) };
}
type Stack = [usize; DEEP];
#[derive(Default)]
struct Table {
    at: HashMap<usize, (Stack, i64)>,
    by: HashMap<Stack, (i64, i64, i64)>,
}
static TABLE: Mutex<Option<Table>> = Mutex::new(None);

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut usize, hash: *mut u32) -> u16;
    fn GetCurrentProcess() -> isize;
    fn GetProcessHeap() -> isize;
    fn HeapSummary(heap: isize, flags: u32, out: *mut [usize; 5]) -> i32;
    fn HeapCompact(heap: isize, flags: u32) -> usize;
    fn HeapSetInformation(heap: isize, class: i32, what: *const [u32; 2], len: usize) -> i32;
}
#[cfg(windows)]
#[link(name = "dbghelp")]
unsafe extern "system" {
    fn SymInitialize(p: isize, path: *const u8, all: i32) -> i32;
    fn SymFromAddr(p: isize, at: u64, off: *mut u64, out: *mut u8) -> i32;
}

fn slot(p: usize) -> usize {
    (p >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48
}

fn add(p: *mut u8, size: usize) {
    // Not what this module needs for itself.
    if p.is_null() || OFF.try_with(Cell::get).unwrap_or(true) {
        return;
    }
    let bytes = size as i64;
    LIVE.fetch_add(bytes, Relaxed);
    BLOCKS.fetch_add(1, Relaxed);
    TOTAL.fetch_add(size as u64, Relaxed);
    if size >= 508 * 1024 {
        LARGE.fetch_add(1, Relaxed);
    }
    CLASS[(usize::BITS - size.leading_zeros()) as usize].fetch_add(bytes, Relaxed);
    let _ = LEFT.try_with(|left| {
        let rest = left.get() - bytes;
        if rest > 0 {
            return left.set(rest);
        }
        let times = 1 + (-rest) / EACH;
        left.set(rest + times * EACH);
        if OFF.with(|off| off.replace(true)) {
            return;
        }
        let mut stack = [0; DEEP];
        #[cfg(windows)]
        unsafe {
            RtlCaptureStackBackTrace(2, DEEP as u32, stack.as_mut_ptr(), std::ptr::null_mut());
        }
        let weight = times * EACH;
        if let Ok(mut table) = TABLE.lock() {
            let table = table.get_or_insert_with(Table::default);
            table.at.insert(p as usize, (stack, weight));
            let one = table.by.entry(stack).or_default();
            *one = (one.0 + weight, one.1 + 1, one.2 + weight);
            MAYBE[slot(p as usize)].fetch_add(1, Relaxed);
        }
        OFF.with(|off| off.set(false));
    });
}

/// Before the block is freed: after that another thread can have it.
fn sub(p: *mut u8, size: usize) {
    if OFF.try_with(Cell::get).unwrap_or(true) {
        return;
    }
    LIVE.fetch_sub(size as i64, Relaxed);
    BLOCKS.fetch_sub(1, Relaxed);
    CLASS[(usize::BITS - size.leading_zeros()) as usize].fetch_sub(size as i64, Relaxed);
    if MAYBE[slot(p as usize)].load(Relaxed) == 0 {
        return;
    }
    let _ = OFF.try_with(|off| {
        if off.replace(true) {
            return;
        }
        if let Ok(mut table) = TABLE.lock()
            && let Some(table) = table.as_mut()
            && let Some((stack, weight)) = table.at.remove(&(p as usize))
        {
            MAYBE[slot(p as usize)].fetch_sub(1, Relaxed);
            if let Some(one) = table.by.get_mut(&stack) {
                (one.0, one.1) = (one.0 - weight, one.1 - 1);
            }
        }
        off.set(false);
    });
}

unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        add(p, l.size());
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        add(p, l.size());
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        sub(p, l.size());
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        sub(p, l.size());
        let q = unsafe { System.realloc(p, l, new) };
        if q.is_null() { add(p, l.size()) } else { add(q, new) }
        q
    }
}

#[cfg(windows)]
fn name(at: usize) -> String {
    static READY: std::sync::Once = std::sync::Once::new();
    unsafe {
        READY.call_once(|| {
            SymInitialize(GetCurrentProcess(), concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\..\\target\\debug;", env!("CARGO_MANIFEST_DIR"), "\\..\\..\\target\\debug\\deps\0").as_ptr(), 1);
        });
        // SYMBOL_INFO: 88 bytes, the name from byte 84; its length is at 76, its room at 80.
        let mut info = [0_u64; 140];
        let bytes = info.as_mut_ptr().cast::<u8>();
        bytes.cast::<u32>().write(88);
        bytes.add(80).cast::<u32>().write(1000);
        let mut off = 0;
        if SymFromAddr(GetCurrentProcess(), at as u64, &mut off, bytes) == 0 {
            return String::new();
        }
        let len = bytes.add(76).cast::<u32>().read().min(1000) as usize;
        String::from_utf8_lossy(std::slice::from_raw_parts(bytes.add(84), len)).into_owned()
    }
}
#[cfg(not(windows))]
fn name(_: usize) -> String {
    String::new()
}

/// Gives memory back in the way that `HEAP_MODE` names.
pub fn give() -> String {
    let mode = std::env::var("HEAP_MODE").unwrap_or_default();
    let begin = std::time::Instant::now();
    let mut ok = -1;
    #[cfg(windows)]
    unsafe {
        if mode == "optimize" || mode == "both" {
            ok = HeapSetInformation(0, 3, &[1, 0], 8);
        }
        if mode == "both" {
            HeapCompact(GetProcessHeap(), 0);
        }
    }
    format!("ALLOC mode {mode:?}, answer {ok}, {} us\n", begin.elapsed().as_micros())
}

/// All of it as text. The caller writes it.
pub fn report() -> String {
    use std::fmt::Write;
    OFF.with(|off| off.set(true));
    let all: Vec<(Stack, (i64, i64, i64))> = TABLE.lock().map(|table| table.as_ref().map(|table| table.by.iter().map(|(a, b)| (*a, *b)).collect()).unwrap_or_default()).unwrap_or_default();
    static NAMES: Mutex<Option<HashMap<usize, String>>> = Mutex::new(None);
    let mut names = NAMES.lock().unwrap();
    let names = names.get_or_insert_with(HashMap::new);
    let mut by: HashMap<String, (i64, i64, i64)> = HashMap::new();
    for (stack, (bytes, n, total)) in &all {
        let mut words: Vec<String> = Vec::new();
        for at in stack.iter().take_while(|at| **at != 0) {
            let one = names.entry(*at).or_insert_with(|| name(*at));
            if ours(one) {
                words.push(one.chars().take(260).collect());
            }
            if words.len() == 6 {
                break;
            }
        }
        if words.is_empty() {
            words = stack.iter().take(12).filter_map(|at| names.get(at).cloned()).filter(|one| !one.is_empty()).map(|one| one.chars().take(70).collect()).collect();
        }
        let one = by.entry(words.join(" < ")).or_default();
        *one = (one.0 + bytes, one.1 + n, one.2 + total);
    }
    let mut text = String::new();
    let mut heap = [0_usize; 5];
    #[cfg(windows)]
    unsafe {
        heap[0] = 40;
        HeapSummary(GetProcessHeap(), 0, &mut heap);
    }
    let kb = 1024;
    let private = crate::process::process_usage(Some(std::process::id())).private / 1024;
    let _ = writeln!(text, "ALLOC private {private} KB, live {} KB in {} blocks, all since the start {} MB, {} blocks over 508 KB, heap: used {} KB, committed {} KB, reserved {} KB", LIVE.load(Relaxed) / 1024, BLOCKS.load(Relaxed), TOTAL.load(Relaxed) >> 20, LARGE.load(Relaxed), heap[1] / kb, heap[2] / kb, heap[3] / kb);
    let classes: Vec<String> = CLASS.iter().enumerate().filter(|(_, n)| n.load(Relaxed) > 100 * 1024).map(|(n, bytes)| format!("<{}: {} KB", 1_u64 << n, bytes.load(Relaxed) / 1024)).collect();
    let _ = writeln!(text, "ALLOC by size {}", classes.join(", "));
    let mut all: Vec<_> = by.into_iter().collect();
    all.sort_by_key(|(_, one)| -one.0);
    for (who, (bytes, n, _)) in all.iter().take(70) {
        let _ = writeln!(text, "HOLDS {} KB, {n} samples: {who}", bytes / 1024);
    }
    all.sort_by_key(|(_, one)| -one.2);
    for (who, (.., total)) in all.iter().take(40) {
        let _ = writeln!(text, "TAKES {} MB: {who}", total >> 20);
    }
    drop(all);
    // The caller frees what counts.
    OFF.with(|off| off.set(false));
    let out = text.clone();
    OFF.with(|off| off.set(true));
    drop(text);
    OFF.with(|off| off.set(false));
    out
}

/// Whether a name (mangled) is a function of this program, and not one of the
/// library for a type of it.
fn ours(name: &str) -> bool {
    let first = ["5alloc", "4core", "3std", "10serde", "11serde", "canvas_", "7atelier"].iter().filter_map(|one| Some((name.find(one)?, *one))).min();
    first.is_some_and(|(_, one)| one == "canvas_" || one == "7atelier") && !name.contains("5count")
}
