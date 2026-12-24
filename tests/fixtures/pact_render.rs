use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

const INTEL_MAC: bool = cfg!(all(target_os = "macos", target_arch = "x86_64"));
static RENDER: RwLock<()> = RwLock::new(());

pub fn guard() -> Option<RwLockWriteGuard<'static, ()>> {
    acquire(&RENDER, INTEL_MAC)
}

pub fn shared() -> Option<RwLockReadGuard<'static, ()>> {
    share(&RENDER, INTEL_MAC)
}

fn share(lock: &RwLock<()>, enabled: bool) -> Option<RwLockReadGuard<'_, ()>> {
    enabled.then(|| lock.read().unwrap_or_else(|err| err.into_inner()))
}

fn acquire(lock: &RwLock<()>, serial: bool) -> Option<RwLockWriteGuard<'_, ()>> {
    serial.then(|| lock.write().unwrap_or_else(|err| err.into_inner()))
}

#[test]
fn ordinary_renders_can_overlap_but_exclude_pact_on_intel_mac() {
    assert_eq!(shared().is_some(), INTEL_MAC);
    let lock = RwLock::new(());
    assert!(share(&lock, false).is_none());
    let _first = share(&lock, true).unwrap();
    let _second = lock.try_read().unwrap();
    assert!(matches!(lock.try_write(), Err(TryLockError::WouldBlock)));
}

#[test]
fn a_failed_render_does_not_block_later_comparisons() {
    let lock = RwLock::new(());
    assert!(acquire(&lock, false).is_none());
    let failed = std::panic::catch_unwind(|| {
        let _render = acquire(&lock, true);
        panic!("failed comparison");
    });
    assert!(failed.is_err() && lock.is_poisoned());
    assert!(share(&lock, true).is_some());
    let _next = acquire(&lock, true);
    assert!(matches!(lock.try_write(), Err(TryLockError::WouldBlock)));
    assert!(matches!(lock.try_read(), Err(TryLockError::WouldBlock)));
}
