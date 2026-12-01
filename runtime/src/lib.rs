#![feature(rustc_private)]
#![allow(internal_features)]
#![feature(rustc_attrs)]

use std::panic::Location;
use std::sync::{Mutex, LazyLock};

mod runtime;
use runtime::engine::Engine;
use runtime::local::{NamedLocal, Site};

mod logger;
use logger::Logger;

static ENGINE: LazyLock<Mutex<Engine>> =
    LazyLock::new(|| Mutex::new(Engine::new()));

type PlaceArg = (u32, u64, u64, &'static str);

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

/// A hook taking locals as `PlaceArg`, then optionally ranges of memory,
/// each as `(address, size)` (see `Range`).
macro_rules! define_hook {
    ($name:ident; $( $var:ident ),+ $(; $( $range:ident ),+ )?) => {
        #[track_caller]
        #[rustc_diagnostic_item = concat!("axm_", stringify!($name))]
        pub fn $name(
            $( $var: PlaceArg, )+
            $( $( $range: (usize, usize), )+ )?
        ) {
            let site = $crate::runtime::local::Site::get_site();

            $(
                let $var = NamedLocal::from_raw($var);
            )+
            $( $(
                let $range = $crate::runtime::tag::Range::new($range.0, $range.1);
            )+ )?

            $crate::with_engine(|engine| engine.$name($( $var, )+ $( $( $range, )+ )? site));
        }
    };
}

define_hook!(addr_of; dst, loc; extent);
define_hook!(ptr_copy; dst, src);
define_hook!(slot_copy; dst, src);
define_hook!(fresh_ptr; dst);
define_hook!(foreign_ret; dst);
define_hook!(read; var; at);
define_hook!(write; var; at);
define_hook!(direct_write; loc);
define_hook!(load; dst);
define_hook!(from_int; dst);


#[track_caller]
#[rustc_diagnostic_item = "axm_store_ptr"]
pub fn store_ptr(addr: usize, value: usize, src: PlaceArg) {
    let site = Site::get_site();
    let src = NamedLocal::from_raw(src);
    with_engine(|engine| engine.store_ptr(addr, value, src, site));
}

/// `store_ptr` of an address-taken pointer local to its own address (the
/// instrumenter's `spill`): the address is the local's from now on.
#[track_caller]
#[rustc_diagnostic_item = "axm_spill_ptr"]
pub fn spill_ptr(addr: usize, value: usize, src: PlaceArg) {
    let site = Site::get_site();
    let src = NamedLocal::from_raw(src);
    with_engine(|engine| engine.spill_ptr(addr, value, src, site));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_load_ptr"]
pub fn load_ptr(dst: PlaceArg, addr: usize, value: usize) {
    let site = Site::get_site();
    let dst = NamedLocal::from_raw(dst);
    with_engine(|engine| engine.load_ptr(dst, addr, value, site));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_heap_copy"]
pub fn heap_copy(dst_addr: usize, src_addr: usize, value: usize) {
    let site = Site::get_site();
    with_engine(|engine| engine.heap_copy(dst_addr, src_addr, value, site));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_extern_access"]
pub fn extern_access(var: PlaceArg, value: usize, kind: usize) {
    let site = Site::get_site();
    let var = NamedLocal::from_raw(var);
    with_engine(|engine| engine.extern_access(var, value, kind, site));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_extern_free"]
pub fn extern_free(var: PlaceArg, value: usize) {
    let site = Site::get_site();
    let var = NamedLocal::from_raw(var);
    with_engine(|engine| engine.extern_free(var, value, site));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_fresh_ptr_ptr"]
pub fn fresh_ptr_ptr(dst: PlaceArg, addr: usize, inner_value: usize) {
    let site = Site::get_site();
    let dst = NamedLocal::from_raw(dst);
    with_engine(|engine| engine.fresh_ptr_ptr(dst, addr, inner_value, site));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_mem_copy"]
pub fn mem_copy(dst: usize, src: usize, n: usize) {
    let site = Site::get_site();
    with_engine(|engine| engine.mem_copy(dst, src, n, site));
}

#[rustc_diagnostic_item = "axm_call_begin"]
pub fn call_begin(nargs: usize, callee: usize) {
    with_engine(|engine| engine.call_begin(nargs, callee));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_call_ret"]
pub fn call_ret(dst: PlaceArg) {
    let site = Site::get_site();
    let named = NamedLocal::from_raw(dst);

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
