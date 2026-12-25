//! The start of a pool thread (D-3251).
//!
//! On Unix it is `pthread_create` and not `std::thread`. A thread of
//! `std` maps a stack for signals once it runs, and ends the process when
//! the system has no mapping left for it. By then the thread has started, so
//! nothing is refused and the job cannot come back. A thread of this module
//! needs only its own stack, which the system maps or refuses before the
//! thread exists, and a refusal is D-2655's case.
//!
//! `std` maps that stack only where Rust's own `main` runs, as in
//! `cheby run`, to print a line when a thread overflows its stack. A pool
//! thread runs no Cheby code, and an overflow of foreign code there still
//! ends the process, with `SIGSEGV` and without the line, as in an
//! executable.

/// What a pool thread runs.
pub(super) type Body = Box<dyn FnOnce() + Send + 'static>;

/// The size of a pool thread's stack, `std`'s default, which `std::fs` and
/// the foreign code of `@blocking` externals fit in.
pub(super) const STACK: usize = 2 * 1024 * 1024;

/// Starts a detached thread with a stack of `stack` bytes that runs `body`.
/// When the system refuses it, `body` is dropped and has not run.
#[cfg(unix)]
pub(super) fn start(stack: usize, body: Body) -> std::io::Result<()> {
    let body = Box::into_raw(Box::new(body));
    match create(stack, body.cast()) {
        0 => Ok(()),
        code => {
            // SAFETY: the pointer is `Box::into_raw`'s from above, and no thread
            // started that would take it.
            drop(unsafe { Box::from_raw(body) });
            Err(std::io::Error::from_raw_os_error(code))
        }
    }
}

/// Starts the detached thread that runs [`run`] with `body`, and returns 0
/// or the error of the call that failed. `body` is the thread's only when
/// it returns 0.
#[cfg(unix)]
fn create(stack: usize, body: *mut libc::c_void) -> libc::c_int {
    let mut attributes = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
    let mut thread = std::mem::MaybeUninit::<libc::pthread_t>::uninit();
    // SAFETY: `attributes` is written by `pthread_attr_init` before it is
    // read and destroyed once. `thread` is read only after `pthread_create`
    // wrote it, and is detached once and never joined. `run` takes `body`.
    unsafe {
        let code = libc::pthread_attr_init(attributes.as_mut_ptr());
        if code != 0 {
            return code;
        }
        let mut code = libc::pthread_attr_setstacksize(attributes.as_mut_ptr(), stack);
        if code == 0 {
            code = libc::pthread_create(thread.as_mut_ptr(), attributes.as_ptr(), run, body);
        }
        libc::pthread_attr_destroy(attributes.as_mut_ptr());
        if code == 0 {
            libc::pthread_detach(thread.assume_init());
        }
        code
    }
}

/// The first function of a thread that [`create`] started: `body` is the
/// [`Body`] that [`start`] boxed. A panic that leaves it ends the process.
#[cfg(unix)]
extern "C" fn run(body: *mut libc::c_void) -> *mut libc::c_void {
    // SAFETY: `start` made the pointer with `Box::into_raw`, and this thread
    // is the only one that takes it.
    let body = unsafe { Box::from_raw(body.cast::<Body>()) };
    name();
    body();
    std::ptr::null_mut()
}

/// Gives this thread the name [`super::THREAD_NAME`], which tools show. A
/// failure costs nothing but the name.
#[cfg(unix)]
fn name() {
    const NAME: &std::ffi::CStr = c"cheby-blocking";
    const { assert!(NAME.count_bytes() == super::THREAD_NAME.len()) };
    #[cfg(target_os = "linux")]
    // SAFETY: this thread's own handle and a string that ends in a zero.
    unsafe {
        libc::pthread_setname_np(libc::pthread_self(), NAME.as_ptr());
    }
    #[cfg(target_vendor = "apple")]
    // SAFETY: a string that ends in a zero.
    unsafe {
        libc::pthread_setname_np(NAME.as_ptr());
    }
}

/// Starts a detached thread with a stack of `stack` bytes that runs `body`.
/// When the system refuses it, `body` is dropped and has not run.
#[cfg(not(unix))]
pub(super) fn start(stack: usize, body: Body) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(super::THREAD_NAME.to_owned())
        .stack_size(stack)
        .spawn(body)
        .map(drop)
}
