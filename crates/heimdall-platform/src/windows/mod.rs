//! Windows platform adapters (Phase 2): low-level chord hook, SendInput
//! pointer/click injection, display enumeration, foreground monitor, DPAPI
//! secrets. Overlay window glue arrives in Phase 3.

pub mod displays;
pub mod hotkey;
pub mod injector;
pub mod keystore;
