use domain::{ModuleIdentity, ROUTE_NOTIFICATION_GROUPS, route_notification_mask};
use std::{
    fs, io,
    mem::size_of,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            fs::MetadataExt,
            net::{SocketAddr, UnixListener, UnixStream},
        },
    },
    time::{Duration, Instant},
};

#[cfg(target_os = "android")]
use std::os::android::net::SocketAddrExt;
#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;

const APP: u64 = 1;
const ALARM: u64 = 2;
const CHILD: u64 = 3;
const STDOUT: u64 = 4;
const STDERR: u64 = 5;
const NETWORK: u64 = 6;
const NETWORK_QUIET: Duration = Duration::from_secs(3);
const NETWORK_LIMIT: Duration = Duration::from_secs(10);

pub(crate) enum Signal {
    App,
    Alarm,
    Child,
    Stdout,
    Stderr,
    Network,
    Timeout,
    Ignored,
}

/// One epoll owner. Closing an input also removes its registration.
pub(crate) struct WakeSources {
    identity: ModuleIdentity,
    epoll: OwnedFd,
    listener: Option<UnixListener>,
    alarm: Option<OwnedFd>,
    child: OwnedFd,
    network: Option<OwnedFd>,
}

impl WakeSources {
    pub(crate) fn new(identity: ModuleIdentity) -> io::Result<Self> {
        // SAFETY: a nonnegative descriptor is freshly allocated for this caller.
        let epoll = owned(unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) })?;
        let child = child_signals()?;
        let sources = Self {
            child,
            network: None,
            identity,
            epoll,
            listener: None,
            alarm: None,
        };
        sources.register(sources.child.as_raw_fd(), CHILD, libc::EPOLLIN)?;
        Ok(sources)
    }

    pub(crate) fn bind_app(&mut self) -> io::Result<()> {
        if self.listener.is_none() {
            let address =
                SocketAddr::from_abstract_name(format!("{}.wake", self.identity.socket_name))?;
            let listener = UnixListener::bind_addr(&address)?;
            listener.set_nonblocking(true)?;
            self.register(listener.as_raw_fd(), APP, libc::EPOLLIN | libc::EPOLLWAKEUP)?;
            self.listener = Some(listener);
        }
        Ok(())
    }

    pub(crate) fn arm(&mut self, due: Option<i64>) -> io::Result<()> {
        let Some(due) = due else {
            self.alarm = None;
            return Ok(());
        };
        if self.alarm.is_none() {
            // SAFETY: the flags request a new timer and carry no pointers.
            let alarm = owned(unsafe {
                libc::timerfd_create(
                    libc::CLOCK_REALTIME_ALARM,
                    libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
                )
            })?;
            self.register(alarm.as_raw_fd(), ALARM, libc::EPOLLIN | libc::EPOLLWAKEUP)?;
            self.alarm = Some(alarm);
        }
        let millis = due.max(1);
        let limit = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "alarm time exceeds system limits",
            )
        };
        let zero = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let seconds = libc::time_t::try_from(millis.div_euclid(1_000)).map_err(|_| limit())?;
        let nanos =
            libc::c_long::try_from(millis.rem_euclid(1_000) * 1_000_000).map_err(|_| limit())?;
        let spec = libc::itimerspec {
            it_interval: zero,
            it_value: libc::timespec {
                tv_sec: seconds,
                tv_nsec: nanos,
            },
        };
        // SAFETY: `alarm` is live and `spec` lives through this call.
        let result = unsafe {
            libc::timerfd_settime(
                self.alarm.as_ref().unwrap().as_raw_fd(),
                libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET,
                &spec,
                std::ptr::null_mut(),
            )
        };
        if result != 0 {
            let error = io::Error::last_os_error();
            // The new due was installed even if the old due's wall-clock change had not been read.
            if error.raw_os_error() != Some(libc::ECANCELED) {
                self.alarm = None;
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn watch_pipe(&self, pipe: RawFd, stderr: bool) -> io::Result<()> {
        // SAFETY: the caller owns this live pipe until monitoring ends.
        let flags = unsafe { libc::fcntl(pipe, libc::F_GETFL) };
        status(flags)?;
        status(unsafe { libc::fcntl(pipe, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
        self.register(
            pipe,
            if stderr { STDERR } else { STDOUT },
            libc::EPOLLIN | libc::EPOLLHUP,
        )
    }

    pub(crate) fn poll_child(
        &self,
        stdout: Option<RawFd>,
        stderr: Option<RawFd>,
    ) -> io::Result<Signal> {
        let mut descriptors = [
            poll_fd(stdout),
            poll_fd(stderr),
            poll_fd(Some(self.child.as_raw_fd())),
        ];
        poll(&mut descriptors, -1)?;
        if descriptors[0].revents != 0 {
            Ok(Signal::Stdout)
        } else if descriptors[1].revents != 0 {
            Ok(Signal::Stderr)
        } else {
            self.child_signal()
        }
    }

    pub(crate) fn watch_network(&mut self, watch: bool) -> io::Result<()> {
        if !watch {
            self.network = None;
        } else if self.network.is_none() {
            let socket = owned(unsafe {
                libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                    libc::NETLINK_ROUTE,
                )
            })?;
            let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
            address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
            address.nl_groups = route_notification_mask();
            status(unsafe {
                libc::bind(
                    socket.as_raw_fd(),
                    (&address as *const libc::sockaddr_nl).cast(),
                    size_of::<libc::sockaddr_nl>() as libc::socklen_t,
                )
            })?;
            self.register(
                socket.as_raw_fd(),
                NETWORK,
                libc::EPOLLIN | libc::EPOLLWAKEUP,
            )?;
            self.network = Some(socket);
        }
        Ok(())
    }

    pub(crate) fn park_network(&self) -> io::Result<()> {
        let Some(socket) = &self.network else {
            return Ok(());
        };
        for group in ROUTE_NOTIFICATION_GROUPS {
            let group = group as libc::c_int;
            status(unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_NETLINK,
                    libc::NETLINK_DROP_MEMBERSHIP,
                    (&group as *const libc::c_int).cast(),
                    size_of::<libc::c_int>() as libc::socklen_t,
                )
            })?;
        }
        Ok(())
    }

    /// Poll the raw fds during debounce so the epoll wake source remains held.
    pub(crate) fn debounce_network(&self) -> io::Result<Signal> {
        let network = self
            .network
            .as_ref()
            .ok_or_else(|| io::Error::other("route socket missing"))?;
        let start = Instant::now();
        let mut debounce = NetworkDebounce::new(start);
        drain_network(network)?;
        loop {
            let timeout = debounce
                .deadline()
                .saturating_duration_since(Instant::now());
            if timeout.is_zero() {
                return Ok(Signal::Network);
            }
            let mut descriptors = [
                poll_fd(self.listener.as_ref().map(AsRawFd::as_raw_fd)),
                poll_fd(self.alarm.as_ref().map(AsRawFd::as_raw_fd)),
                poll_fd(Some(network.as_raw_fd())),
            ];
            poll(&mut descriptors, timeout.as_millis().max(1) as i32)?;
            if descriptors[0].revents != 0 && matches!(self.app_signal()?, Signal::App) {
                return Ok(Signal::App);
            }
            if descriptors[1].revents != 0 && matches!(self.alarm_signal()?, Signal::Alarm) {
                return Ok(Signal::Alarm);
            }
            if descriptors[2].revents != 0 {
                drain_network(network)?;
                debounce.observe(Instant::now());
            }
        }
    }

    fn child_signal(&self) -> io::Result<Signal> {
        let mut signal = [0_u8; size_of::<libc::signalfd_siginfo>()];
        let read = unsafe {
            libc::read(
                self.child.as_raw_fd(),
                signal.as_mut_ptr().cast(),
                signal.len(),
            )
        };
        if read == signal.len() as isize {
            return Ok(Signal::Child);
        }
        if read < 0 {
            let error = io::Error::last_os_error();
            return if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                Ok(Signal::Ignored)
            } else {
                Err(error)
            };
        }
        Err(io::Error::other("invalid child signal"))
    }

    fn register(&self, fd: RawFd, tag: u64, flags: libc::c_int) -> io::Result<()> {
        let mut event = libc::epoll_event {
            events: flags as u32,
            u64: tag,
        };
        // SAFETY: both descriptors and the event pointer are valid for the duration of this call.
        status(unsafe {
            libc::epoll_ctl(self.epoll.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut event)
        })
    }

    pub(crate) fn wait(&self, timeout_ms: i32) -> io::Result<Signal> {
        let mut event = libc::epoll_event { events: 0, u64: 0 };
        loop {
            // SAFETY: `event` is writable for the one requested entry and the descriptor is live.
            let count =
                unsafe { libc::epoll_wait(self.epoll.as_raw_fd(), &mut event, 1, timeout_ms) };
            if count == 0 {
                return Ok(Signal::Timeout);
            }
            if count > 0 {
                return match event.u64 {
                    APP => self.app_signal(),
                    ALARM => self.alarm_signal(),
                    CHILD => self.child_signal(),
                    STDOUT => Ok(Signal::Stdout),
                    STDERR => Ok(Signal::Stderr),
                    NETWORK => Ok(Signal::Network),
                    _ => Err(io::Error::other("unknown wake source")),
                };
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn app_signal(&self) -> io::Result<Signal> {
        let listener = self
            .listener
            .as_ref()
            .ok_or_else(|| io::Error::other("wake socket missing"))?;
        let (stream, _) = match listener.accept() {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(Signal::Ignored),
            Err(error) => return Err(error),
        };
        match fs::metadata(self.identity.frontend_data()) {
            Ok(data) if data.uid() == peer_uid(&stream)? => Ok(Signal::App),
            Ok(_) => Ok(Signal::Ignored),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Signal::Ignored),
            Err(error) => Err(error),
        }
    }

    fn alarm_signal(&self) -> io::Result<Signal> {
        let alarm = self
            .alarm
            .as_ref()
            .ok_or_else(|| io::Error::other("wake timer missing"))?;
        let mut expirations = 0_u64;
        // SAFETY: the timer is live and the count is a writable eight-byte slot.
        let bytes = unsafe {
            libc::read(
                alarm.as_raw_fd(),
                (&mut expirations as *mut u64).cast(),
                size_of::<u64>(),
            )
        };
        if bytes == size_of::<u64>() as isize || bytes == 0 {
            return Ok(Signal::Alarm);
        }
        if bytes < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ECANCELED) => Ok(Signal::Alarm),
                Some(libc::EAGAIN | libc::EINTR) => Ok(Signal::Ignored),
                _ => Err(error),
            };
        }
        Err(io::Error::other("invalid wake timer count"))
    }
}

struct NetworkDebounce {
    first: Instant,
    last: Instant,
}

impl NetworkDebounce {
    fn new(now: Instant) -> Self {
        Self {
            first: now,
            last: now,
        }
    }

    fn observe(&mut self, now: Instant) {
        self.last = now;
    }

    fn deadline(&self) -> Instant {
        (self.last + NETWORK_QUIET).min(self.first + NETWORK_LIMIT)
    }
}

fn drain_network(socket: &OwnedFd) -> io::Result<()> {
    let mut buffer = [0_u8; 8192];
    // Bound each batch so a steady stream cannot push the absolute deadline back.
    for _ in 0..32 {
        let read = unsafe {
            libc::recv(
                socket.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        };
        if read < 0 {
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EAGAIN) => return Ok(()),
                Some(libc::ENOBUFS | libc::EINTR) => continue,
                _ => return Err(error),
            }
        }
    }
    Ok(())
}

fn child_signals() -> io::Result<OwnedFd> {
    let mut signals = unsafe { std::mem::zeroed() };
    // SAFETY: the mask lives through the signal and signalfd operations.
    unsafe {
        status(libc::sigemptyset(&mut signals))?;
        status(libc::sigaddset(&mut signals, libc::SIGCHLD))?;
        status(libc::sigprocmask(
            libc::SIG_BLOCK,
            &signals,
            std::ptr::null_mut(),
        ))?;
        owned(libc::signalfd(
            -1,
            &signals,
            libc::SFD_NONBLOCK | libc::SFD_CLOEXEC,
        ))
    }
}

pub(crate) fn unblock_child_signal() -> io::Result<()> {
    let mut signals = unsafe { std::mem::zeroed() };
    unsafe {
        status(libc::sigemptyset(&mut signals))?;
        status(libc::sigaddset(&mut signals, libc::SIGCHLD))?;
        status(libc::sigprocmask(
            libc::SIG_UNBLOCK,
            &signals,
            std::ptr::null_mut(),
        ))
    }
}

fn poll_fd(fd: Option<RawFd>) -> libc::pollfd {
    libc::pollfd {
        fd: fd.unwrap_or(-1),
        events: libc::POLLIN,
        revents: 0,
    }
}

fn poll(descriptors: &mut [libc::pollfd], timeout: i32) -> io::Result<()> {
    let result = unsafe {
        libc::poll(
            descriptors.as_mut_ptr(),
            descriptors.len() as libc::nfds_t,
            timeout,
        )
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}

fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the stream is live and the output slots are writable and correctly sized.
    status(unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut length,
        )
    })?;
    if length as usize != size_of::<libc::ucred>() {
        return Err(io::Error::other("invalid wake peer credentials"));
    }
    Ok(peer.uid)
}

fn status(code: libc::c_int) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn owned(fd: RawFd) -> io::Result<OwnedFd> {
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: callers pass only results of syscalls that allocate a fresh descriptor.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_completion_wakes_the_supervisor() {
        let sources = WakeSources::new(ModuleIdentity::debug()).unwrap();
        assert!(matches!(sources.wait(0).unwrap(), Signal::Timeout));
        assert_eq!(unsafe { libc::raise(libc::SIGCHLD) }, 0);
        assert!(matches!(sources.wait(1_000).unwrap(), Signal::Child));
        unblock_child_signal().unwrap();
    }

    #[test]
    fn a_wake_with_no_frontend_data_owner_is_ignored() {
        let identity = ModuleIdentity {
            module_id: "harnessgeek-test",
            frontend_package: "test.harnessgeek.missing",
            socket_name: "harnessgeek.supervisor.test.unknown-peer",
        };
        let mut sources = WakeSources::new(identity).unwrap();
        sources.bind_app().unwrap();
        let address =
            SocketAddr::from_abstract_name(format!("{}.wake", identity.socket_name)).unwrap();
        let client = UnixStream::connect_addr(&address).unwrap();
        assert!(matches!(sources.wait(1_000).unwrap(), Signal::Ignored));
        drop(client);
    }

    #[test]
    fn route_debounce_is_bounded_by_first_notice() {
        let start = Instant::now();
        let mut burst = NetworkDebounce::new(start);
        assert_eq!(burst.deadline(), start + Duration::from_secs(3));
        burst.observe(start + Duration::from_secs(2));
        assert_eq!(burst.deadline(), start + Duration::from_secs(5));
        burst.observe(start + Duration::from_secs(9));
        assert_eq!(burst.deadline(), start + Duration::from_secs(10));
    }
}
