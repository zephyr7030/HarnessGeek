//! The Android capture backend over the bundled libpcap.

#[cfg(unix)]
pub(crate) const PCAP_SNAPLEN: u32 = 65_535;
#[cfg(unix)]
pub(crate) const PCAP_LINKTYPE_ETHERNET: u32 = 1;
#[cfg(target_os = "android")]
const PCAP_LINKTYPE_RAW: u32 = 101;

/// One capture device step. `Timeout` is the device's own read window expiring with nothing to
/// report, which is what lets the capture loop re-check its bounds while it waits.
#[derive(Debug)]
pub enum CaptureStep {
    Packet {
        seconds: u32,
        microseconds: u32,
        original_len: u32,
        bytes: Vec<u8>,
    },
    Timeout,
    End,
    Failed,
}

/// The outcome of activating one capture device. A device whose link type the classic-PCAP
/// format cannot express is refused as its own fact: the caller must not report a device fault
/// for a link type it can name, and it must not write a file that mislabels its records.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureActivation {
    /// The device is active; its records carry this PCAP link type.
    Active(u32),
    /// The device's link type has no classic-PCAP representation.
    NoPcapLinkType,
}

/// One open capture device. The real implementation is the bundled static libpcap adapter and a
/// test supplies a scripted one, so every bound and settlement above the seam is exercised
/// without a device. This is not a fallback path: on Android the Magisk host always installs the
/// libpcap adapter.
pub trait CaptureDevice: Send {
    fn activate(&mut self) -> Result<CaptureActivation, String>;
    fn next_packet(&mut self) -> CaptureStep;
    fn break_loop(&mut self);
    /// Sends one already-admitted packet and reports local send-path acceptance only.
    fn inject(&mut self, packet: &[u8]) -> Result<usize, String>;
    /// Closes the device. It is called exactly once per opened device, on every path.
    fn close(&mut self) -> Result<(), String>;
    /// The device's last error text, as libpcap's `pcap_geterr` reports it.
    fn error(&self) -> Option<String>;
}

pub trait CaptureBackend: Send + Sync {
    /// Opens one capture device without activating it, so a failed open has no side effect to
    /// clean up and activation stays a step the capture owner performs and can verify.
    fn open(&self, interface: &str, filter: Option<&str>)
    -> Result<Box<dyn CaptureDevice>, String>;
}

/// The capture device's own read window, in the units libpcap takes.
#[cfg(unix)]
const CAPTURE_READ_SLICE_MS: libc::c_int = 200;

// ---------------------------------------------------------------------------------------
// The libpcap adapter (S-NET-005). Every raw pointer and length of that C ABI lives inside this
// module and becomes bounded Rust-owned facts before it leaves.
// ---------------------------------------------------------------------------------------

/// The daemon's only capture backend: the one private adapter over the static libpcap it links
/// directly. It is an Android artifact, so it exists exactly where the daemon runs.
#[cfg(target_os = "android")]
pub use pcap_ffi::LibpcapBackend as MagiskCaptureBackend;

/// Host builds link no libpcap, so every open is refused; nothing substitutes host capture.
#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, Default)]
pub struct MagiskCaptureBackend;

#[cfg(not(target_os = "android"))]
impl CaptureBackend for MagiskCaptureBackend {
    fn open(
        &self,
        _interface: &str,
        _filter: Option<&str>,
    ) -> Result<Box<dyn CaptureDevice>, String> {
        Err("packet capture backend is only available on Android".to_owned())
    }
}

#[cfg(target_os = "android")]
mod pcap_ffi {
    use super::{
        CAPTURE_READ_SLICE_MS, CaptureActivation, CaptureBackend, CaptureDevice, CaptureStep,
        PCAP_SNAPLEN,
    };
    use super::{PCAP_LINKTYPE_ETHERNET, PCAP_LINKTYPE_RAW};
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_uchar, c_uint, c_void},
        os::fd::RawFd,
        ptr,
    };

    /// `DLT_EN10MB` and `DLT_RAW`: the two link types the Runtime's PCAP file header can declare.
    /// `DLT_RAW` is one bare IPv4/IPv6 packet per record, which is what a TUN interface (a device
    /// running a VPN) reports; libpcap names that file link type `LINKTYPE_RAW`.
    const DLT_EN10MB: i32 = 1;
    const DLT_RAW: i32 = 12;
    const PCAP_ERRBUF_SIZE: usize = 256;

    #[repr(C)]
    struct PcapHandleOpaque {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct BpfProgram {
        length: c_uint,
        instructions: *mut c_void,
    }

    #[repr(C)]
    struct PcapPacketHeader {
        timestamp: libc::timeval,
        captured_length: u32,
        original_length: u32,
    }

    unsafe extern "C" {
        fn pcap_create(source: *const c_char, errbuf: *mut c_char) -> *mut PcapHandleOpaque;
        fn pcap_set_snaplen(handle: *mut PcapHandleOpaque, snaplen: c_int) -> c_int;
        fn pcap_set_promisc(handle: *mut PcapHandleOpaque, promiscuous: c_int) -> c_int;
        fn pcap_set_timeout(handle: *mut PcapHandleOpaque, milliseconds: c_int) -> c_int;
        fn pcap_set_immediate_mode(handle: *mut PcapHandleOpaque, immediate: c_int) -> c_int;
        fn pcap_activate(handle: *mut PcapHandleOpaque) -> c_int;
        fn pcap_setnonblock(
            handle: *mut PcapHandleOpaque,
            nonblock: c_int,
            errbuf: *mut c_char,
        ) -> c_int;
        fn pcap_get_selectable_fd(handle: *mut PcapHandleOpaque) -> RawFd;
        fn pcap_datalink(handle: *mut PcapHandleOpaque) -> c_int;
        fn pcap_compile(
            handle: *mut PcapHandleOpaque,
            program: *mut BpfProgram,
            expression: *const c_char,
            optimize: c_int,
            netmask: u32,
        ) -> c_int;
        fn pcap_setfilter(handle: *mut PcapHandleOpaque, program: *mut BpfProgram) -> c_int;
        fn pcap_freecode(program: *mut BpfProgram);
        fn pcap_next_ex(
            handle: *mut PcapHandleOpaque,
            header: *mut *mut PcapPacketHeader,
            data: *mut *const c_uchar,
        ) -> c_int;
        fn pcap_breakloop(handle: *mut PcapHandleOpaque);
        fn pcap_inject(handle: *mut PcapHandleOpaque, bytes: *const c_void, length: usize)
        -> c_int;
        fn pcap_geterr(handle: *mut PcapHandleOpaque) -> *mut c_char;
        fn pcap_close(handle: *mut PcapHandleOpaque);
    }

    #[derive(Clone)]
    pub struct LibpcapBackend;

    impl CaptureBackend for LibpcapBackend {
        fn open(
            &self,
            interface: &str,
            filter: Option<&str>,
        ) -> Result<Box<dyn CaptureDevice>, String> {
            Ok(Box::new(PcapDevice::open(interface, filter)?))
        }
    }

    /// The one owner of one native handle. `close` and `drop` both take the handle, so the
    /// native device is released exactly once on every path.
    struct PcapDevice {
        handle: Option<*mut PcapHandleOpaque>,
        /// The activated handle's own descriptor, on which one read window is waited out.
        /// libpcap reports it as a negative value until the handle is activated.
        readable: RawFd,
        filter: Option<CString>,
        error: Option<String>,
    }

    // SAFETY: the handle belongs to the one thread that drives this device. `open` creates it
    // inside that thread, every method here is called from it, and the device moves to another
    // thread only as the boxed `CaptureDevice` the capture task owns, never shared between two.
    unsafe impl Send for PcapDevice {}

    impl PcapDevice {
        fn open(interface: &str, filter: Option<&str>) -> Result<Self, String> {
            let filter = filter
                .map(|filter| {
                    CString::new(filter)
                        .map_err(|_| "capture filter is not a valid C string".to_owned())
                })
                .transpose()?;
            let source = CString::new(interface)
                .map_err(|_| "capture interface is not a valid C string".to_owned())?;
            let mut errbuf = [0 as c_char; PCAP_ERRBUF_SIZE];
            let handle = unsafe { pcap_create(source.as_ptr(), errbuf.as_mut_ptr()) };
            if handle.is_null() {
                return Err(errbuf_text(&errbuf));
            }
            let device = Self {
                handle: Some(handle),
                readable: -1,
                filter,
                error: None,
            };
            // S-NET-003: non-promiscuous, snaplen 65,535. Immediate mode hands a packet over as
            // soon as the device delivers it, and the packet-buffer timeout is what the handle
            // states as its read window; on Linux that timeout does not time a read out while
            // immediate mode is set, which is why the wait itself happens on the descriptor
            // `activate` reports rather than inside a read.
            let settings = [
                ("snaplen", unsafe {
                    pcap_set_snaplen(handle, PCAP_SNAPLEN as c_int)
                }),
                ("promiscuous mode", unsafe { pcap_set_promisc(handle, 0) }),
                ("read window", unsafe {
                    pcap_set_timeout(handle, CAPTURE_READ_SLICE_MS)
                }),
                ("immediate mode", unsafe {
                    pcap_set_immediate_mode(handle, 1)
                }),
            ];
            for (name, result) in settings {
                if result != 0 {
                    // Returning here drops `device`, whose `Drop` releases the handle.
                    return Err(format!("capture device cannot set its {name}"));
                }
            }
            Ok(device)
        }

        fn handle(&self) -> Result<*mut PcapHandleOpaque, String> {
            self.handle
                .ok_or_else(|| "capture device is already closed".to_owned())
        }

        /// Records the device's own error text and returns it, so a failing step and the reason
        /// it failed are reported together.
        fn record_error(&mut self) -> String {
            let reason = self
                .handle
                .map(device_error)
                .unwrap_or_else(|| "capture device reported an error".to_owned());
            self.error = Some(reason.clone());
            reason
        }
    }

    impl CaptureDevice for PcapDevice {
        fn activate(&mut self) -> Result<CaptureActivation, String> {
            let handle = self.handle()?;
            if unsafe { pcap_activate(handle) } < 0 {
                return Err(self.record_error());
            }
            // Activation is what makes the handle readable within its own window, so a device
            // whose descriptor cannot bound a read is never handed to the capture loop: it
            // would hold that loop past its stop request and its time bound.
            let mut errbuf = [0 as c_char; PCAP_ERRBUF_SIZE];
            if unsafe { pcap_setnonblock(handle, 1, errbuf.as_mut_ptr()) } != 0 {
                return Err(self.record_error());
            }
            self.readable = unsafe { pcap_get_selectable_fd(handle) };
            if self.readable < 0 {
                return Err(self.record_error());
            }
            let link_type = match unsafe { pcap_datalink(handle) } {
                DLT_EN10MB => PCAP_LINKTYPE_ETHERNET,
                DLT_RAW => PCAP_LINKTYPE_RAW,
                other => return Err(format!("capture device reports link type {other}")),
            };
            let Some(filter) = self.filter.as_ref() else {
                return Ok(CaptureActivation::Active(link_type));
            };
            let mut program = BpfProgram {
                length: 0,
                instructions: ptr::null_mut(),
            };
            if unsafe { pcap_compile(handle, &mut program, filter.as_ptr(), 1, 0) } != 0 {
                return Err(self.record_error());
            }
            let applied = unsafe { pcap_setfilter(handle, &mut program) };
            unsafe { pcap_freecode(&mut program) };
            if applied != 0 {
                return Err(self.record_error());
            }
            Ok(CaptureActivation::Active(link_type))
        }

        fn next_packet(&mut self) -> CaptureStep {
            let Ok(handle) = self.handle() else {
                self.error = Some("capture device is already closed".to_owned());
                return CaptureStep::Failed;
            };
            // One read window is waited out here, where it can end: the read below takes what
            // the device has already delivered and never waits for a packet that may not come,
            // so every step of the capture loop returns within its window and the loop can
            // honour a stop request, its time bound and its limits between steps.
            let mut readable = libc::pollfd {
                fd: self.readable,
                events: libc::POLLIN,
                revents: 0,
            };
            let waited = unsafe { libc::poll(&mut readable, 1, CAPTURE_READ_SLICE_MS) };
            if waited == 0 {
                return CaptureStep::Timeout;
            }
            if waited < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    // An interrupted wait leaves the device untouched, so the next step retries.
                    return CaptureStep::Timeout;
                }
                self.error = Some("capture device read window cannot be waited on".to_owned());
                return CaptureStep::Failed;
            }
            if readable.revents & libc::POLLIN == 0 {
                self.error = Some(format!(
                    "capture device reported readiness {:#x} without readable data",
                    readable.revents
                ));
                return CaptureStep::Failed;
            }
            let mut header: *mut PcapPacketHeader = ptr::null_mut();
            let mut data: *const c_uchar = ptr::null();
            match unsafe { pcap_next_ex(handle, &mut header, &mut data) } {
                1 => {}
                0 => return CaptureStep::Timeout,
                // `PCAP_ERROR_BREAK`: the loop was broken, which is the end of the capture.
                -2 => return CaptureStep::End,
                _ => {
                    self.record_error();
                    return CaptureStep::Failed;
                }
            }
            if header.is_null() || data.is_null() {
                // libpcap reported a packet without a header, so no length can be trusted.
                self.error = Some("capture device reported a packet without a header".to_owned());
                return CaptureStep::Failed;
            }
            let header = unsafe { &*header };
            let length = header.captured_length as usize;
            let bytes = unsafe { std::slice::from_raw_parts(data, length) }.to_vec();
            CaptureStep::Packet {
                seconds: u32::try_from(header.timestamp.tv_sec).unwrap_or(u32::MAX),
                microseconds: u32::try_from(header.timestamp.tv_usec).unwrap_or_default(),
                original_len: header.original_length,
                bytes,
            }
        }

        fn break_loop(&mut self) {
            if let Some(handle) = self.handle {
                unsafe { pcap_breakloop(handle) };
            }
        }

        fn inject(&mut self, packet: &[u8]) -> Result<usize, String> {
            let handle = self.handle()?;
            let written =
                unsafe { pcap_inject(handle, packet.as_ptr().cast::<c_void>(), packet.len()) };
            if written < 0 {
                return Err(self.record_error());
            }
            Ok(written as usize)
        }

        fn close(&mut self) -> Result<(), String> {
            match self.handle.take() {
                Some(handle) => {
                    self.readable = -1;
                    unsafe { pcap_close(handle) };
                    Ok(())
                }
                None => Err("capture device is already closed".to_owned()),
            }
        }

        fn error(&self) -> Option<String> {
            self.error.clone()
        }
    }

    impl Drop for PcapDevice {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take() {
                unsafe { pcap_close(handle) };
            }
        }
    }

    fn errbuf_text(buffer: &[c_char; PCAP_ERRBUF_SIZE]) -> String {
        unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    /// `pcap_geterr` returns a pointer into the handle's own error buffer, so the text is copied
    /// out before any further call.
    fn device_error(handle: *mut PcapHandleOpaque) -> String {
        let text = unsafe { pcap_geterr(handle) };
        if text.is_null() {
            return "capture device reported an error".to_owned();
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}
