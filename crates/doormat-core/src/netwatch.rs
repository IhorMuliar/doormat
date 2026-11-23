//! [`NetWatch`]: hearing about network changes without polling.
//!
//! On Apple platforms a process can register for a Darwin notification
//! (`notify(3)`) as a file descriptor that becomes readable whenever the
//! notification is posted. configd posts
//! `com.apple.system.config.network_change` on every change to the network
//! configuration: an interface coming up or going away, a new address, a
//! new Wi-Fi network, and so on after the Mac wakes. The descriptor is
//! watched by the push thread's runtime like any socket: no thread, no run
//! loop, no timer. Elsewhere there is no watcher and `new` returns `None`.

#[cfg(target_vendor = "apple")]
mod apple {
    use std::ffi::{CString, c_char, c_int};
    use std::os::fd::{AsRawFd, RawFd};

    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

    unsafe extern "C" {
        // <notify.h>, in libSystem.
        fn notify_register_file_descriptor(name: *const c_char, notify_fd: *mut c_int, flags: c_int, out_token: *mut c_int) -> u32;
        fn notify_cancel(token: c_int) -> u32;
    }

    struct Fd(RawFd);

    impl AsRawFd for Fd {
        fn as_raw_fd(&self) -> RawFd {
            self.0
        }
    }

    /// A registration for one Darwin notification, readable on a runtime
    /// with its I/O driver enabled.
    pub(crate) struct NetWatch {
        fd: Option<AsyncFd<Fd>>,
        token: c_int,
    }

    impl NetWatch {
        /// Registers for the notification `name`; `None` if the system
        /// refuses. Must be called on a tokio runtime with I/O enabled.
        pub(crate) fn new(name: &str) -> Option<Self> {
            let name = CString::new(name).ok()?;
            let (mut fd, mut token): (c_int, c_int) = (-1, -1);
            // SAFETY: valid NUL-terminated name and out-pointers.
            let status = unsafe { notify_register_file_descriptor(name.as_ptr(), &mut fd, 0, &mut token) };
            if status != 0 || fd < 0 {
                return None;
            }
            // SAFETY: `fd` is the descriptor just handed to us.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            // SAFETY: as above; making it non-blocking for the runtime.
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
                // SAFETY: the token from the registration above.
                unsafe { notify_cancel(token) };
                return None;
            }
            // SAFETY: the descriptor stays open, and the same, until the
            // `AsyncFd` is dropped: `Drop` drops it before cancelling the
            // token, which is what closes the descriptor.
            match unsafe { AsyncFd::register_with_interest(Fd(fd), Interest::READABLE) } {
                Ok(fd) => Some(NetWatch { fd: Some(fd), token }),
                Err(_) => {
                    // SAFETY: as above.
                    unsafe { notify_cancel(token) };
                    None
                }
            }
        }

        /// Waits until the notification has been posted (once or more since
        /// the last call), then returns.
        pub(crate) async fn changed(&self) {
            let Some(fd) = self.fd.as_ref() else {
                return std::future::pending().await;
            };
            loop {
                let Ok(mut ready) = fd.readable().await else {
                    return std::future::pending().await;
                };
                // Each post writes a 4-byte token; drain them all, so a
                // burst counts as one change.
                let mut got = false;
                let mut buf = [0u8; 64];
                loop {
                    // SAFETY: reading into a local buffer of that length.
                    let n = unsafe { libc::read(fd.get_ref().0, buf.as_mut_ptr().cast(), buf.len()) };
                    if n > 0 {
                        got = true;
                    } else {
                        break;
                    }
                }
                ready.clear_ready();
                if got {
                    return;
                }
            }
        }
    }

    impl Drop for NetWatch {
        fn drop(&mut self) {
            // Deregistered from the runtime while the descriptor is still
            // open; cancelling the token then closes it.
            drop(self.fd.take());
            // SAFETY: the token from the registration.
            unsafe { notify_cancel(self.token) };
        }
    }
}

#[cfg(target_vendor = "apple")]
pub(crate) use apple::NetWatch;

/// No network watcher on this platform.
#[cfg(not(target_vendor = "apple"))]
pub(crate) struct NetWatch;

#[cfg(not(target_vendor = "apple"))]
impl NetWatch {
    pub(crate) fn new(_name: &str) -> Option<Self> {
        None
    }

    pub(crate) async fn changed(&self) {
        std::future::pending().await
    }
}
