#![feature(rustc_private)]
#![allow(internal_features)]
#![feature(rustc_attrs)]

use std::panic::Location;
use std::sync::{Mutex, LazyLock};

mod runtime;
use runtime::engine::Engine;
use runtime::local::{NamedLocal, Local, Site};

mod logger;
use logger::Logger;

static ENGINE: LazyLock<Mutex<Engine>> =
    LazyLock::new(|| Mutex::new(Engine::new()));

/// Runs `f` on the engine, then logs every violation it detected. Logging
/// right away (rather than when a frame is popped) keeps violations raised in
/// frames that are never popped by an instrumented caller, and survives an
/// abnormal process exit.
fn with_engine(f: impl FnOnce(&mut Engine)) {
    let mut engine = ENGINE.lock().unwrap();
    f(&mut engine);
    for violation in &engine.take_violations() {
        Logger::log_violation(violation);
    }
    for lost in &engine.take_lost_lineage() {
        Logger::log_lost_lineage(lost);
    }
}

/// The address held by the pointer in the bytes of `range`, read just before
/// the statement that reads or copies it (fat pointers: the data address).
/// 0 when the bytes are unknown.
fn pointer_in(range: runtime::tag::Range) -> usize {
    if range == runtime::tag::Range::ALL || range.hi() - range.lo() < size_of::<usize>() {
        return 0;
    }
    // SAFETY: the statement this hook precedes reads these bytes as a
    // pointer, so they are live and initialized.
    unsafe { std::ptr::read_unaligned(range.lo() as *const usize) }
}

fn named(var: (u32, &'static str)) -> NamedLocal {
    NamedLocal { name: var.1, local: Local::new(var.0) }
}

/// A hook taking locals as `(index, name)`, then optionally ranges of memory,
/// each as `(address, size)` (see `Range`).
macro_rules! define_hook {
    ($name:ident; $( $var:ident ),+ $(; $( $range:ident ),+ )?) => {
        #[track_caller]
        #[rustc_diagnostic_item = concat!("axm_", stringify!($name))]
        pub fn $name(
            $( $var: (u32, &'static str), )+
            $( $( $range: (usize, usize), )+ )?
        ) {
            let site = $crate::runtime::local::Site::get_site();

            $(
                let (local, name) = $var;
                let $var = $crate::runtime::local::NamedLocal {
                    name,
                    local: $crate::runtime::local::Local::new(local),
                };
            )+
            $( $(
                let $range = $crate::runtime::tag::Range::new($range.0, $range.1);
            )+ )?

            $crate::with_engine(|engine| engine.$name($( $var, )+ $( $( $range, )+ )? site));
        }
    };
}

define_hook!(addr_of; dst, loc; extent);
define_hook!(addr_of_ptr; dst, loc; extent);
define_hook!(ptr_copy; dst, src);
define_hook!(field_of; dst, src; extent);
define_hook!(read; var; at);
define_hook!(write; var; at);
define_hook!(direct_write; loc; at);
define_hook!(load; dst; at);
define_hook!(from_int; dst; at);

/// `dst = *from` for a pointer value read from memory into `dst`, whose
/// bytes are `at`.
#[track_caller]
#[rustc_diagnostic_item = "axm_load_ptr"]
pub fn load_ptr(dst: (u32, &'static str), at: (usize, usize), from: (usize, usize)) {
    let site = Site::get_site();
    let at = runtime::tag::Range::new(at.0, at.1);
    let from = runtime::tag::Range::new(from.0, from.1);
    let value = pointer_in(from);
    with_engine(|engine| engine.load_ptr(named(dst), at, from, value, site));
}

/// `*at = src` for the pointer local `src`, whose bytes are `src_bytes`.
#[track_caller]
#[rustc_diagnostic_item = "axm_store_ptr"]
pub fn store_ptr(src: (u32, &'static str), at: (usize, usize), src_bytes: (usize, usize)) {
    let site = Site::get_site();
    let at = runtime::tag::Range::new(at.0, at.1);
    let value = pointer_in(runtime::tag::Range::new(src_bytes.0, src_bytes.1));
    with_engine(|engine| engine.store_ptr(named(src), at, value, site));
}

/// `*at = &referent`: the borrow, already bound to `src`, is stored at `at`;
/// its value is the address of `referent`.
#[track_caller]
#[rustc_diagnostic_item = "axm_store_addr"]
pub fn store_addr(src: (u32, &'static str), at: (usize, usize), referent: (usize, usize)) {
    let site = Site::get_site();
    let at = runtime::tag::Range::new(at.0, at.1);
    let referent = runtime::tag::Range::new(referent.0, referent.1);
    let value = if referent == runtime::tag::Range::ALL { 0 } else { referent.lo() };
    with_engine(|engine| engine.store_ptr(named(src), at, value, site));
}

/// `*to = *from` for a pointer value copied between two places of memory.
#[track_caller]
#[rustc_diagnostic_item = "axm_copy_ptr"]
pub fn copy_ptr(to: (usize, usize), from: (usize, usize)) {
    let site = Site::get_site();
    let to = runtime::tag::Range::new(to.0, to.1);
    let from = runtime::tag::Range::new(from.0, from.1);
    let value = pointer_in(from);
    with_engine(|engine| engine.copy_ptr(to, from, value, site));
}


#[rustc_diagnostic_item = "axm_call_begin"]
pub fn call_begin(nargs: usize, callee: usize) {
    with_engine(|engine| engine.call_begin(nargs, callee));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_call_ret"]
pub fn call_ret(dst: (u32, &'static str)) {
    let name = dst.1;
    let local = Local::new(dst.0);

    let site = Site::get_site();
    
    let named = NamedLocal { name, local };

    with_engine(|engine| engine.call_ret(named, site));
}

#[rustc_diagnostic_item = "axm_call_end"]
pub fn call_end() {
    with_engine(|engine| engine.call_end());
}

#[track_caller]
#[rustc_diagnostic_item = "axm_fn_entry"]
pub fn fn_entry(nargs: usize, extern_abi: usize) {
    let location = Location::caller();
    with_engine(|engine| engine.fn_entry(nargs, extern_abi != 0, location));
}

#[rustc_diagnostic_item = "axm_fn_exit"]
pub fn fn_exit() {
    with_engine(|engine| engine.fn_exit());
}
