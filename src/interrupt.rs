//! Ctrl+C handling for the interactive chat.
//!
//! A dedicated thread blocks and waits for `SIGINT` with `sigwait`, so the
//! main thread can keep reading stdin. While a response is running, Ctrl+C
//! sets a cancellation flag that the agent checks between steps; when idle,
//! two presses exit the program.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static CANCELLED: AtomicBool = AtomicBool::new(false);
static IDLE_PRESSES: AtomicU32 = AtomicU32::new(0);

/// Whether interrupt handling has been installed for this process.
pub fn active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

/// Enable cancellation checks without installing a signal handler.
///
/// The full-screen chat installs this because it reads Ctrl+C as a key byte
/// instead of letting the terminal raise SIGINT.
pub fn activate() {
    ACTIVE.store(true, Ordering::SeqCst);
}

/// Request cancellation of the current run. Safe to call from any thread.
pub fn cancel() {
    CANCELLED.store(true, Ordering::SeqCst);
}

pub fn cancelled() -> bool {
    CANCELLED.load(Ordering::SeqCst)
}

/// Fail with a user-facing error if the current run has been cancelled.
pub fn check() -> anyhow::Result<()> {
    if cancelled() {
        anyhow::bail!("request cancelled by user");
    }
    Ok(())
}

/// Mark the start of a response. Cancels are only meaningful while busy.
pub fn begin() {
    CANCELLED.store(false, Ordering::SeqCst);
    IDLE_PRESSES.store(0, Ordering::SeqCst);
    BUSY.store(true, Ordering::SeqCst);
}

/// Mark the end of a response and clear per-run state.
pub fn end() {
    BUSY.store(false, Ordering::SeqCst);
    CANCELLED.store(false, Ordering::SeqCst);
    IDLE_PRESSES.store(0, Ordering::SeqCst);
}

/// Reset the idle double-press counter, e.g. after the user submits a line.
pub fn reset_idle() {
    IDLE_PRESSES.store(0, Ordering::SeqCst);
}

fn notify(message: &str) {
    use std::io::{IsTerminal, Write};
    let mut stderr = std::io::stderr();
    let line = if stderr.is_terminal() {
        format!("\x1b[2m  {message}\x1b[0m\n")
    } else {
        format!("  {message}\n")
    };
    let _ = stderr.write_all(line.as_bytes());
    let _ = stderr.flush();
}

/// Record a Ctrl+C press that was consumed by the line editor. While a
/// response is running this cancels it; while idle the second press exits.
pub fn note_idle_press() {
    if BUSY.load(Ordering::SeqCst) {
        CANCELLED.store(true, Ordering::SeqCst);
        notify("cancelling request...");
        return;
    }
    let presses = IDLE_PRESSES.fetch_add(1, Ordering::SeqCst) + 1;
    if presses >= 2 {
        println!();
        std::process::exit(130);
    }
    notify("Press Ctrl+C again to exit, or type /quit.");
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if IDLE_PRESSES.load(Ordering::SeqCst) == 1 {
            IDLE_PRESSES.store(0, Ordering::SeqCst);
        }
    });
}

#[cfg(unix)]
mod platform {
    use super::ACTIVE;
    use std::sync::atomic::Ordering;
    use std::sync::Once;

    static INSTALLED: Once = Once::new();

    pub fn install() {
        INSTALLED.call_once(|| unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGINT);
            // Block SIGINT for this thread and every thread spawned later.
            // A dedicated thread receives it synchronously with sigwait, so
            // stdin reads are never interrupted.
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            ACTIVE.store(true, Ordering::SeqCst);
            std::thread::spawn(move || loop {
                let mut signal: libc::c_int = 0;
                if libc::sigwait(&set, &mut signal) == 0 && signal == libc::SIGINT {
                    super::note_idle_press();
                }
            });
        });
    }
}

#[cfg(not(unix))]
mod platform {
    pub fn install() {}
}

/// Install Ctrl+C handling once. Safe to call repeatedly.
pub fn install() {
    platform::install();
}
