//! Test of the stubs' unwind data on Windows (D-3214): the system finds an
//! entry for every stub that calls its body.

#![expect(
    clippy::as_conversions,
    reason = "only a cast makes a function's address"
)]

use std::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn RtlLookupFunctionEntry(
        address: usize,
        base: *mut usize,
        history: *mut c_void,
    ) -> *const c_void;
}

// @decisions: D-3214
#[test]
fn seh_stubs_have_unwind_data() {
    let mut stubs = vec![
        crate::panic::cheby_rt_stack_slow as *const (),
        crate::panic::cheby_rt_stack_slow_frame as *const (),
        crate::unwind::entry_slow::cheby_rt_stack_slow_unwind as *const (),
        crate::unwind::entry_slow::cheby_rt_stack_slow_frame_unwind as *const (),
        crate::alloc::slow::cheby_rt_alloc_slow as *const (),
    ];
    if cfg!(target_arch = "x86_64") {
        stubs.push(crate::panic::cheby_rt_panic as *const ());
        stubs.push(crate::ffi::cheby_rt_ffi_value as *const ());
        stubs.push(crate::option::cheby_option_panic_at as *const ());
    }
    for (at, stub) in stubs.into_iter().enumerate() {
        let mut base = 0;
        // SAFETY: the call reads the tables of the loaded modules and writes
        // `base`; a null history is allowed.
        let entry =
            unsafe { RtlLookupFunctionEntry(stub.addr(), &raw mut base, std::ptr::null_mut()) };
        assert!(!entry.is_null(), "stub {at}");
        assert_ne!(base, 0, "stub {at}");
    }
}
