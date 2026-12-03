//! Windows: measurement-only hop tracing for frame-pacing analysis, enabled by
//! `RUNE_HOP_TRACE=<csv path>`. Records timestamped events at each hop of the
//! frame pipeline (waitable signal, thread-pool callback, proxy wake, paint,
//! gate, acquire, build, encode, present, scanout) into a memory buffer flushed
//! by a background thread once a second, so the frame loop never touches the
//! file system. Zero cost when disabled: one relaxed atomic load per hop.

#![cfg(target_os = "windows")]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);
static EVENTS: Mutex<Vec<(u64, &'static str, u64)>> = Mutex::new(Vec::new());

fn init() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let Some(path) = std::env::var_os("RUNE_HOP_TRACE") else { return };
        let path = std::path::PathBuf::from(path);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Start the file with its header; the flush thread appends from here.
        if std::fs::write(&path, b"t_us,event,aux\n").is_err() {
            return;
        }
        ENABLED.store(true, Ordering::Release);
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            flush_to(&path);
        });
    });
}

fn flush_to(path: &std::path::Path) {
    use std::io::Write;
    let drained: Vec<(u64, &'static str, u64)> = {
        let mut guard = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return;
        }
        std::mem::take(&mut *guard)
    };
    let mut text = String::with_capacity(drained.len() * 32);
    for (t, tag, aux) in drained {
        use std::fmt::Write as _;
        let _ = writeln!(text, "{t},{tag},{aux}");
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path) {
        let _ = file.write_all(text.as_bytes());
    }
}

/// Whether hop tracing is on (lazily initialized from the environment).
pub(crate) fn enabled() -> bool {
    init();
    ENABLED.load(Ordering::Relaxed)
}

fn t0() -> std::time::Instant {
    use std::sync::OnceLock;
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    *T0.get_or_init(std::time::Instant::now)
}

/// Microseconds since an arbitrary stable epoch, matching `crate::time::now`'s clock
/// (both are QPC-backed monotonic instants on Windows).
fn now_us() -> u64 {
    std::time::Instant::now().saturating_duration_since(t0()).as_micros() as u64
}

/// Records one hop event. `aux` is event-specific (a sequence number, a state code, or a
/// microsecond timestamp in the same epoch for cross-referencing).
pub(crate) fn hop(tag: &'static str, aux: u64) {
    if !enabled() {
        return;
    }
    let t = now_us();
    let mut guard = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() < 4_000_000 {
        guard.push((t, tag, aux));
    }
}

/// The current trace-epoch timestamp in microseconds, for events whose aux carries a time
/// (such as a DXGI scanout time).
pub(crate) fn epoch_us() -> u64 {
    now_us()
}

/// Converts an instant onto the trace epoch in microseconds (same QPC clock).
pub(crate) fn instant_us(at: std::time::Instant) -> u64 {
    at.saturating_duration_since(t0()).as_micros() as u64
}

/// Records one hop event whose aux is an instant in the trace epoch.
pub(crate) fn hop_at(tag: &'static str, at: std::time::Instant) {
    hop(tag, instant_us(at));
}
