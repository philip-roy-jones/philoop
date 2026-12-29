use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

pub static RENDERS: RenderGate = RenderGate::new(cfg!(any(
    windows,
    all(target_os = "macos", target_arch = "x86_64")
)));

pub struct RenderGate(Option<RwLock<()>>);

impl RenderGate {
    const fn new(isolate: bool) -> Self {
        Self(if isolate { Some(RwLock::new(())) } else { None })
    }

    pub fn shared(&self) -> Option<RwLockReadGuard<'_, ()>> {
        self.0
            .as_ref()
            .map(|lock| lock.read().unwrap_or_else(|err| err.into_inner()))
    }

    pub fn exclusive(&self) -> Option<RwLockWriteGuard<'_, ()>> {
        self.0
            .as_ref()
            .map(|lock| lock.write().unwrap_or_else(|err| err.into_inner()))
    }
}

#[test]
fn ordinary_renders_can_overlap_but_exclude_pact_when_isolated() {
    let free = RenderGate::new(false);
    assert!(free.shared().is_none());
    assert!(free.exclusive().is_none());
    let gate = RenderGate::new(true);
    let lock = gate.0.as_ref().unwrap();
    let _first = gate.shared().unwrap();
    let _second = lock.try_read().unwrap();
    assert!(matches!(lock.try_write(), Err(TryLockError::WouldBlock)));
}

#[test]
fn a_failed_render_does_not_block_later_comparisons() {
    let gate = RenderGate::new(true);
    let lock = gate.0.as_ref().unwrap();
    let failed = std::panic::catch_unwind(|| {
        let _render = gate.exclusive().unwrap();
        panic!("failed comparison");
    });
    assert!(failed.is_err() && lock.is_poisoned());
    assert!(gate.shared().is_some());
    let _next = gate.exclusive().unwrap();
    assert!(matches!(lock.try_write(), Err(TryLockError::WouldBlock)));
    assert!(matches!(lock.try_read(), Err(TryLockError::WouldBlock)));
}
