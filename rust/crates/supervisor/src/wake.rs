use domain::ModuleIdentity;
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
};

#[cfg(target_os = "android")]
use std::os::android::net::SocketAddrExt;
#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;

const APP: u64 = 1;
const ALARM: u64 = 2;
const CHILD: u64 = 3;

pub(crate) enum Signal {
    App,
    Alarm,
    Child,
    Timeout,
    Ignored,
}

/// One epoll owner. Closing an input also removes its registration.
pub(crate) struct WakeSources {
    identity: ModuleIdentity,
    epoll: OwnedFd,
    listener: Option<UnixListener>,
    alarm: Option<OwnedFd>,
}

impl WakeSources {
    pub(crate) fn new(identity: ModuleIdentity) -> io::Result<Self> {
        // SAFETY: a nonnegative descriptor is freshly allocated for this caller.
        let epoll = owned(unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) })?;
        Ok(Self {
            identity,
            epoll,
            listener: None,
            alarm: None,
        })
    }

    pub(crate) fn bind_app(&mut self) -> io::Result<()> {
        if self.listener.is_none() {
            let address =
                SocketAddr::from_abstract_name(format!("{}.wake", self.identity.socket_name))?;
            let listener = UnixListener::bind_addr(&address)?;
            listener.set_nonblocking(true)?;
            self.register(listener.as_raw_fd(), APP, libc::EPOLLIN)?;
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

    pub(crate) fn watch_child(&self, finished: &UnixStream) -> io::Result<()> {
        self.register(finished.as_raw_fd(), CHILD, libc::EPOLLIN | libc::EPOLLHUP)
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
                    CHILD => Ok(Signal::Child),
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
        let (finished, active) = UnixStream::pair().unwrap();
        sources.watch_child(&finished).unwrap();
        assert!(matches!(sources.wait(0).unwrap(), Signal::Timeout));
        drop(active);
        assert!(matches!(sources.wait(1_000).unwrap(), Signal::Child));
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
}
