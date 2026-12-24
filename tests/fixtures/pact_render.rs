use std::sync::{Mutex, MutexGuard};

pub fn guard() -> Option<MutexGuard<'static, ()>> {
    static RENDER: Mutex<()> = Mutex::new(());
    let intel_mac = cfg!(all(target_os = "macos", target_arch = "x86_64"));
    acquire(&RENDER, intel_mac)
}

fn acquire(lock: &Mutex<()>, serial: bool) -> Option<MutexGuard<'_, ()>> {
    serial.then(|| lock.lock().unwrap_or_else(|err| err.into_inner()))
}

#[test]
fn a_failed_render_does_not_block_later_comparisons() {
    let lock = Mutex::new(());
    assert!(acquire(&lock, false).is_none());
    let failed = std::panic::catch_unwind(|| {
        let _render = acquire(&lock, true);
        panic!("failed comparison");
    });
    assert!(failed.is_err() && lock.is_poisoned());
    let _next = acquire(&lock, true);
    assert!(matches!(
        lock.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ));
}
