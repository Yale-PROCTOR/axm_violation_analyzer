use super::*;
use super::runtime::local::{Local, NamedLocal};
use std::panic::Location;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type RawLocal = (u32, &'static str);

fn named((local, name): RawLocal) -> NamedLocal {
    NamedLocal {
        name,
        local: Local::new(local),
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Runs `f` against the engine WITHOUT draining violations into the Logger.
fn raw_engine<R>(f: impl FnOnce(&mut Engine) -> R) -> R {
    let mut engine = ENGINE.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut engine)
}

#[track_caller]
fn site_here() -> Arc<Site> {
    Arc::new(Site::get_site(Location::caller()))
}

/// One isolated test run: holds the global test lock and a freshly reset engine.
struct Session {
    _guard: MutexGuard<'static, ()>,
    violations: Mutex<Vec<Violation>>,
}

impl Session {
    fn new() -> Self {
        let guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        *ENGINE.lock().unwrap_or_else(PoisonError::into_inner) = Engine::new();
        Session {
            _guard: guard,
            violations: Mutex::new(Vec::new()),
        }
    }

    #[track_caller]
    fn addr_of(&self, dst: RawLocal, loc: RawLocal) {
        let site = site_here();
        raw_engine(|e| e.addr_of(named(dst), named(loc), site));
    }

    #[track_caller]
    fn ptr_copy(&self, dst: RawLocal, src: RawLocal) {
        let site = site_here();
        raw_engine(|e| e.ptr_copy(named(dst), named(src), site));
    }

    #[track_caller]
    fn read(&self, var: RawLocal) {
        let site = site_here();
        raw_engine(|e| e.read(named(var), site));
    }

    #[track_caller]
    fn write(&self, var: RawLocal) {
        let site = site_here();
        raw_engine(|e| e.write(named(var), site));
    }

    #[track_caller]
    fn direct_write(&self, loc: RawLocal) {
        let site = site_here();
        raw_engine(|e| e.direct_write(named(loc), site));
    }

    fn call_begin(&self, nargs: u32) {
        raw_engine(|e| e.call_begin(nargs as usize));
    }

    fn call_end(&self) {
        let violations = raw_engine(|e| e.call_end());
        self.violations.lock().unwrap().extend(violations);
    }

    #[track_caller]
    fn call_ret(&self, dst: RawLocal) {
        let site = site_here();
        let violations = raw_engine(|e| e.call_ret(named(dst), site));
        self.violations.lock().unwrap().extend(violations);
    }

    /// Violations reported since the previous call to this method.
    fn violations(&self) -> usize {
        let pending = raw_engine(|e| {
            e.take_violations()
        });
        let mut violations = self.violations.lock().unwrap();
        violations.extend(pending);
        std::mem::take(&mut *violations).len()
    }

    #[track_caller]
    fn assert_violations(&self, expected: usize) {
        let got = self.violations();
        assert_eq!(got, expected, "unexpected number of AXM violations");
    }
}

// ---------------------------------------------------------------------------
// Identities
// ---------------------------------------------------------------------------

const fn var(local: u32, name: &'static str) -> RawLocal {
    (local, name)
}

// "main" locals
const X: RawLocal = var(1, "x");
const Y: RawLocal = var(2, "y");
const P: RawLocal = var(3, "p");
const Q: RawLocal = var(4, "q");
const R: RawLocal = var(5, "r");
const S: RawLocal = var(6, "s");
const BUF: RawLocal = var(7, "buf");
const DST: RawLocal = var(8, "dst");
const PTR: RawLocal = var(9, "ptr");

// fn fma_array(out, mul1, mul2, add)
const FMA_OUT: RawLocal = var(1, "out");
const FMA_MUL1: RawLocal = var(2, "mul1");
const FMA_MUL2: RawLocal = var(3, "mul2");
const FMA_ADD: RawLocal = var(4, "add");

// fn id(p) -> p
const ID_RET: RawLocal = var(0, "_0");
const ID_P: RawLocal = var(1, "p");

// fn one(p)
const ONE_P: RawLocal = var(1, "p");

// fn two(a, b)
const TWO_A: RawLocal = var(1, "a");
const TWO_B: RawLocal = var(2, "b");

// fn outer(p, q) { inner(p) ... }
const OUTER_P: RawLocal = var(1, "p");
const OUTER_Q: RawLocal = var(2, "q");

// fn inner(p)
const INNER_P: RawLocal = var(1, "p");

// ---------------------------------------------------------------------------
// Base model: the six worked examples
// ---------------------------------------------------------------------------

#[test]
fn ex1_independent_aliases_write_then_stale_read() {
    // p = &x; q = &x; *p = 1; *q;
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.write(P);
    s.read(Q);
    s.assert_violations(1);
}

#[test]
fn ex2_parent_write_invalidates_child() {
    // p = &x; q = p; *p = 1; *q;
    let s = Session::new();
    s.addr_of(P, X);
    s.ptr_copy(Q, P);
    s.write(P);
    s.read(Q);
    s.assert_violations(1);
}

#[test]
fn ex3_child_write_spares_ancestor() {
    // p = &x; q = p; *q = 1; *p;
    let s = Session::new();
    s.addr_of(P, X);
    s.ptr_copy(Q, P);
    s.write(Q);
    s.read(P);
    s.assert_violations(0);
}

#[test]
fn ex4_reads_never_invalidate() {
    // p = &x; q = &x; *p; *q;
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.read(P);
    s.read(Q);
    s.assert_violations(0);
}

#[test]
fn ex5_direct_write_invalidates_pointer() {
    // p = &x; x = 1; *p;
    let s = Session::new();
    s.addr_of(P, X);
    s.direct_write(X);
    s.read(P);
    s.assert_violations(1);
}

#[test]
fn ex6_reassignment_starts_a_new_tree() {
    // p = &x; q = p; p = &y; *p = 1; *q = 2;
    let s = Session::new();
    s.addr_of(P, X);
    s.ptr_copy(Q, P);
    s.addr_of(P, Y);
    s.write(P);
    s.write(Q);
    s.assert_violations(0);
}

// ---------------------------------------------------------------------------
// Base model: tree-shape and rule edge cases
// ---------------------------------------------------------------------------

#[test]
fn offset_loop_keeps_reporting_every_stale_deref() {
    // wcscat: ptr = dst; dst[0] = 0; while (*ptr != 0) ptr++;
    let s = Session::new();
    s.addr_of(DST, BUF);
    s.ptr_copy(PTR, DST);
    s.write(DST);
    s.read(PTR);
    s.read(PTR);
    s.assert_violations(2);

    // ptr = ptr.offset(1) derives from an invalid tag, so it stays invalid.
    s.ptr_copy(PTR, PTR);
    s.read(PTR);
    s.assert_violations(1);
}

#[test]
fn copying_an_invalid_pointer_does_not_resurrect_it() {
    let s = Session::new();
    s.addr_of(P, X);
    s.ptr_copy(Q, P);
    s.ptr_copy(R, Q);
    s.write(P); // kills Q
    s.read(R);
    s.assert_violations(1);
}

#[test]
fn write_through_invalid_tag_reports_but_does_not_cascade() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.write(P); // kills Q
    s.addr_of(R, X); // fresh, valid
    s.write(Q); // Write-Invalid: one violation, no further invalidation
    s.read(R);
    s.read(P);
    s.assert_violations(1);
}

#[test]
fn alias_created_after_a_write_is_valid() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.write(P); // kills Q only
    s.addr_of(R, X);
    s.read(R);
    s.assert_violations(0);
}

#[test]
fn rebinding_a_variable_heals_it() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.write(P); // kills Q
    s.addr_of(Q, X); // q now holds a fresh tag
    s.read(Q);
    s.assert_violations(0);
}

#[test]
fn different_locations_are_independent() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, Y);
    s.write(P);
    s.read(Q);
    s.assert_violations(0);
}

#[test]
fn one_write_kills_every_sibling() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.addr_of(R, X);
    s.addr_of(S, X);
    s.write(P);
    s.read(Q);
    s.read(R);
    s.read(S);
    s.assert_violations(3);
}

#[test]
fn parent_write_kills_whole_descendant_chain() {
    // p = &x; q = p; r = q; *p = 1; *q; *r;
    let s = Session::new();
    s.addr_of(P, X);
    s.ptr_copy(Q, P);
    s.ptr_copy(R, Q);
    s.write(P);
    s.read(Q);
    s.read(R);
    s.assert_violations(2);
}

#[test]
fn leaf_write_spares_entire_ancestor_chain() {
    // p = &x; q = p; r = q; *r = 1; *p; *q;
    let s = Session::new();
    s.addr_of(P, X);
    s.ptr_copy(Q, P);
    s.ptr_copy(R, Q);
    s.write(R);
    s.read(P);
    s.read(Q);
    s.assert_violations(0);
}

#[test]
fn leaf_write_kills_side_branch_but_not_its_own_chain() {
    // p -> q -> r, and p -> s (side branch). Write through r.
    let s = Session::new();
    s.addr_of(P, X);
    s.ptr_copy(Q, P);
    s.ptr_copy(R, Q);
    s.ptr_copy(S, P);
    s.write(R);
    s.read(P);
    s.read(Q);
    s.assert_violations(0);
    s.read(S);
    s.assert_violations(1);
}

#[test]
fn direct_write_kills_every_outstanding_pointer() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.ptr_copy(R, P);
    s.direct_write(X);
    s.read(P);
    s.read(Q);
    s.read(R);
    s.assert_violations(3);
}

#[test]
fn direct_write_before_any_pointer_exists_is_harmless() {
    // x = 1; p = &x; *p;
    let s = Session::new();
    s.direct_write(X);
    s.addr_of(P, X);
    s.read(P);
    s.assert_violations(0);
}

#[test]
fn stale_write_is_reported_as_a_violation() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.write(P);
    s.write(Q);
    s.assert_violations(1);
}

// ---------------------------------------------------------------------------
// Calls: arguments, returns, nesting
// ---------------------------------------------------------------------------

#[test]
fn call_aliased_args_overlap_fma_array() {
    // fma_array(out, out, out, out): the write to `out` kills the other three.
    let s = Session::new();
    s.addr_of(P, BUF);
    s.call_begin(4);
    s.ptr_copy(FMA_OUT, P);
    s.ptr_copy(FMA_MUL1, P);
    s.ptr_copy(FMA_MUL2, P);
    s.ptr_copy(FMA_ADD, P);
    s.write(FMA_OUT); // out[0] = ...
    s.read(FMA_MUL1);
    s.read(FMA_MUL2);
    s.read(FMA_ADD);
    s.assert_violations(3);
}

#[test]
fn call_distinct_args_do_not_conflict() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, Y);
    s.call_begin(2);
    s.ptr_copy(TWO_A, P);
    s.ptr_copy(TWO_B, Q);
    s.write(TWO_A);
    s.read(TWO_B);
    s.assert_violations(0);
}

#[test]
fn call_callee_write_kills_callers_other_alias_but_not_the_arg() {
    // q = &x; p = &x; one(p) { *p = 1 }; then caller reads both.
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.call_begin(1);
    s.ptr_copy(ONE_P, P);
    s.write(ONE_P);
    s.call_end();
    s.read(P); // ancestor of the callee's param: still valid
    s.assert_violations(0);
    s.read(Q); // sibling: killed by the callee's write
    s.assert_violations(1);
}

#[test]
fn call_invalid_argument_is_reported_inside_the_callee() {
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.write(P); // kills Q
    s.call_begin(1);
    s.ptr_copy(ONE_P, Q); // param derives from an invalid tag
    s.read(ONE_P);
    s.assert_violations(1);
}

#[test]
fn call_ret_child_write_spares_arg_and_return() {
    // q = id(p); *q = 1; *p;
    let s = Session::new();
    s.addr_of(P, X);
    s.call_begin(1);
    s.ptr_copy(ID_P, P);
    s.ptr_copy(ID_RET, ID_P);
    s.call_ret(Q);
    s.write(Q);
    s.read(P);
    s.assert_violations(0);
}

#[test]
fn call_ret_value_is_descendant_of_argument() {
    // q = id(p); *p = 1; *q;
    let s = Session::new();
    s.addr_of(P, X);
    s.call_begin(1);
    s.ptr_copy(ID_P, P);
    s.ptr_copy(ID_RET, ID_P);
    s.call_ret(Q);
    s.write(P);
    s.read(Q);
    s.assert_violations(1);
}

#[test]
fn call_two_returned_aliases_conflict() {
    // q = id(p); r = id(p); *r = 1; *q;
    let s = Session::new();
    s.addr_of(P, X);

    s.call_begin(1);
    s.ptr_copy(ID_P, P);
    s.ptr_copy(ID_RET, ID_P);
    s.call_ret(Q);

    s.call_begin(1);
    s.ptr_copy(ID_P, P);
    s.ptr_copy(ID_RET, ID_P);
    s.call_ret(R);

    s.write(R);
    s.read(Q);
    s.assert_violations(1);
}

#[test]
fn call_invalidity_survives_the_call_boundary() {
    // p, q alias; *p = 1 kills q; r = id(q); *r;
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, X);
    s.write(P);
    s.call_begin(1);
    s.ptr_copy(ID_P, Q);
    s.ptr_copy(ID_RET, ID_P);
    s.call_ret(R);
    s.read(R);
    s.assert_violations(1);
}

#[test]
fn call_callee_writes_param_after_deriving_return_invalidates_return() {
    // fn id(p) { let r = p; *p = 1; r }
    let s = Session::new();
    s.addr_of(P, X);
    s.call_begin(1);
    s.ptr_copy(ID_P, P);
    s.ptr_copy(ID_RET, ID_P);
    s.write(ID_P); // parent writes: kills the already-derived return slot
    s.call_ret(Q);
    s.read(Q);
    s.assert_violations(1);
}

#[test]
fn call_callee_writes_through_return_spares_param_and_return() {
    // fn id(p) { let r = p; *r = 1; r }
    let s = Session::new();
    s.addr_of(P, X);
    s.call_begin(1);
    s.ptr_copy(ID_P, P);
    s.ptr_copy(ID_RET, ID_P);
    s.write(ID_RET);
    s.read(ID_P);
    s.call_ret(Q);
    s.read(Q);
    s.assert_violations(0);
}

#[test]
fn call_nested_write_kills_outer_sibling_arg() {
    // outer(p, q) both alias x; outer calls inner(p) which writes.
    let s = Session::new();
    s.addr_of(P, X);
    s.call_begin(2);
    s.ptr_copy(OUTER_P, P);
    s.ptr_copy(OUTER_Q, P);

    s.call_begin(1);
    s.ptr_copy(INNER_P, OUTER_P);
    s.write(INNER_P);

    s.call_end();
    s.read(OUTER_P); // ancestor of inner's param: valid
    s.assert_violations(0);
    s.read(OUTER_Q); // sibling of outer's p: killed
    s.assert_violations(1);
}

#[test]
fn call_sequential_calls_do_not_leak_state_through_param_slot() {
    // one(p); one(q);  -- the second call's param binding must be fresh.
    let s = Session::new();
    s.addr_of(P, X);
    s.addr_of(Q, Y);

    s.call_begin(1);
    s.ptr_copy(ONE_P, P);
    s.write(ONE_P);
    s.call_end();
    
    s.call_begin(1);
    s.ptr_copy(ONE_P, Q);
    s.write(ONE_P);
    s.call_end();

    s.read(P);
    s.read(Q);
    s.assert_violations(0);
}

// ---------------------------------------------------------------------------
// Through the real hooks (violation-free traces only, so the Logger is not hit)
// ---------------------------------------------------------------------------

#[test]
fn hooks_clean_trace_leaves_no_violations() {
    let s = Session::new();
    addr_of(P, X);
    addr_of(Q, X);
    read(P);
    read(Q);
    s.assert_violations(0);
}

#[test]
fn hooks_call_roundtrip_is_clean() {
    // q = id(p); *q = 1; *p;
    let s = Session::new();
    addr_of(P, X);
    call_begin(1);
    ptr_copy(ID_P, P);
    ptr_copy(ID_RET, ID_P);
    call_ret(Q);
    write(Q);
    read(P);
    s.assert_violations(0);
}

#[test]
fn hooks_drain_violations_after_every_call() {
    // The hook flushes violations into the Logger, so none remain pending.
    let s = Session::new();
    addr_of(P, X);
    addr_of(Q, X);
    write(P);
    read(Q); // violation is logged and drained inside the hook
    s.assert_violations(1);
}


// ---------------------------------------------------------------------------
// wcscat: C translation through the real runtime hooks
// ---------------------------------------------------------------------------

const WC_MAIN_DST: RawLocal = var(10, "dst");
const WC_MAIN_SRC: RawLocal = var(11, "src");
const WC_OTHER: RawLocal = var(12, "other");

const WC_DST: RawLocal = var(1, "dst");
const WC_NUM_ELEM: RawLocal = var(2, "numElem");
const WC_SRC: RawLocal = var(3, "src");
const WC_PTR: RawLocal = var(4, "ptr");
const SRC_BUF: RawLocal = var(13, "src_buf");

/// Translation of the supplied C wcscat function.
///
/// `i32` represents wchar_t on the usual Linux target. This is not a
/// portable definition of C's wchar_t; use the target's actual type if
/// portability is required.
///
/// The caller must establish the runtime call frame and bind the pointer
/// arguments before calling this function.
unsafe fn wcscat_runtime(
    dst: *mut i32,
    num_elem: usize,
    src: *const i32,
) -> i32 {
    let mut ptr = dst;
    let mut src = src;

    // wchar_t *ptr = dst;
    ptr_copy(WC_PTR, WC_DST);

    // if (!dst || numElem == 0)
    //     return 22;
    if dst.is_null() || num_elem == 0 {
        return 22;
    }

    // if (!src) {
    //     dst[0] = 0;
    //     return 22;
    // }
    if src.is_null() {
        write(WC_DST);
        *dst = 0;
        return 22;
    }

    let end = dst.add(num_elem);

    // while (ptr < dst + numElem && *ptr != 0)
    //     ptr++;
    while ptr < end {
        read(WC_PTR);

        if *ptr == 0 {
            break;
        }

        ptr = ptr.add(1);
        ptr_copy(WC_PTR, WC_PTR);
    }

    // while (ptr < dst + numElem) {
    //     if ((*ptr++ = *src++) == 0)
    //         return 0;
    // }
    while ptr < end {
        read(WC_SRC);
        let ch = *src;

        write(WC_PTR);
        *ptr = ch;

        // Model ptr++.
        ptr = ptr.add(1);
        ptr_copy(WC_PTR, WC_PTR);

        // Model src++.
        src = src.add(1);
        ptr_copy(WC_SRC, WC_SRC);

        if ch == 0 {
            return 0;
        }
    }

    // dst[0] = 0;
    write(WC_DST);
    *dst = 0;

    34
}
#[test]
fn wcscat_runtime_success_invalidates_other_alias() {
    let s = Session::new();

    // wchar_t dst[4] = { 'a', 0, 0, 0 };
    // const wchar_t src[2] = { 'b', 0 };
    let mut dst_buf = [b'a' as i32, 0, 0, 0];
    let src_buf = [b'b' as i32, 0];

    let dst = dst_buf.as_mut_ptr();
    let src = src_buf.as_ptr();

    // Caller frame: register the pointers and their targets.
    addr_of(WC_MAIN_DST, BUF);
    addr_of(WC_OTHER, BUF);
    addr_of(WC_MAIN_SRC, SRC_BUF);

    // Callee frame: establish all three argument slots.
    call_begin(3);
    ptr_copy(WC_DST, WC_MAIN_DST);
    direct_write(WC_NUM_ELEM);
    ptr_copy(WC_SRC, WC_MAIN_SRC);

    let result = unsafe {
        wcscat_runtime(dst, dst_buf.len(), src)
    };

    call_end();

    assert_eq!(result, 0);
    assert_eq!(&dst_buf[..3], &[b'a' as i32, b'b' as i32, 0]);

    // The write through the callee's pointer should invalidate an
    // independent alias to the same destination.
    read(WC_OTHER);
    s.assert_violations(1);
}
