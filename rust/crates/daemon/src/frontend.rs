//! The frontend link. The root edition's frontend App shows and changes this daemon's state and
//! runs nothing itself. The App listens on its abstract socket and this daemon connects, so each
//! side authenticates the other by peer credentials: the App accepts only root, and this daemon
//! answers only the uid that owns the frontend package's data directory.
//!
//! After one hello each way, every frame is a [LinkFrame]. Requests are served concurrently up to
//! [MAX_IN_FLIGHT]; beyond that a request is answered `RESOURCE_LIMIT` without running. A frame
//! the App may not send ends the connection. Events go through a bounded queue per connection;
//! a full queue ends the connection, and the App takes a new snapshot when it reconnects
//! (architecture.md §6), so a slow App never holds up a run.

use crate::{
    ModuleIdentity,
    unix_transport::{peer_uid, receive_json, send_json},
};
use contract::{
    DAEMON_ROLE, DaemonHello, ErrorCode, FRONTEND_ROLE, FRONTEND_VISIBILITY, FrontendHello,
    FrontendVisibility, LINK_PROTOCOL_VERSION, LinkFrame, UuidV4,
};
use domain::DomainError;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    os::unix::{fs::MetadataExt, net::UnixStream},
    sync::mpsc,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub const MAX_IN_FLIGHT: usize = 8;
/// Events waiting for the App on one connection.
pub const EVENT_QUEUE: usize = 4096;
const MAX_REVERSE_REQUESTS: usize = 8;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

type ReverseWaiters = Mutex<HashMap<u64, mpsc::SyncSender<Value>>>;

struct Outgoing {
    sender: mpsc::SyncSender<LinkFrame>,
    waiters: Arc<ReverseWaiters>,
}

/// The event queue of the connected App, if any.
#[derive(Default)]
pub struct Pusher {
    queue: Mutex<Option<Outgoing>>,
    connected: Condvar,
    reverse_ids: AtomicU64,
    activity: Arc<Mutex<FrontendActivity>>,
}

impl Pusher {
    pub(crate) fn with_lifecycle(lifecycle: Arc<crate::recycle::Recycle>) -> Self {
        Self {
            activity: Arc::new(Mutex::new(FrontendActivity {
                lifecycle: Some(lifecycle),
                ..FrontendActivity::default()
            })),
            ..Self::default()
        }
    }

    pub(crate) fn lifecycle_changed(&self) {
        activity(&self.activity).record_activity();
    }

    pub fn frontend_visible(&self) -> bool {
        activity(&self.activity).visible
    }

    pub(crate) fn activity_snapshot(&self) -> FrontendActivitySnapshot {
        let state = activity(&self.activity);
        FrontendActivitySnapshot {
            visible: state.visible,
            requests: state.requests,
            reverse_requests: state.reverse_requests,
            app_used: state.app_used,
            revision: state.revision,
        }
    }

    /// Closes admission at the same boundary that accepts frontend work.
    pub(crate) fn begin_idle_shutdown(&self, revision: u64) -> bool {
        let mut state = activity(&self.activity);
        if state.busy() || state.revision != revision {
            return false;
        }
        state.closing = true;
        true
    }

    pub(crate) fn reserve_activity(&self) -> Option<FrontendRequest> {
        FrontendRequest::begin(&self.activity, RequestOrigin::Daemon)
    }

    pub(crate) fn app_woke(&self) {
        let mut state = activity(&self.activity);
        state.app_used = true;
        state.record_activity();
    }

    pub(crate) fn connected(&self) -> bool {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    pub(crate) fn wait_for_connection(&self, deadline: Instant) -> Result<(), DomainError> {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let (queue, _) = self
            .connected
            .wait_timeout_while(
                queue,
                deadline.saturating_duration_since(Instant::now()),
                |connection| connection.is_none(),
            )
            .unwrap_or_else(PoisonError::into_inner);
        if queue.is_none() {
            return Err(DomainError::new(
                ErrorCode::Timeout,
                "frontend did not connect for a reverse request",
            ));
        }
        Ok(())
    }

    /// Uses the authenticated link and this connection's waiters. Late replies on a closed or
    /// timed-out request have no receiver. The caller owns activity through delivery and cleanup.
    pub(crate) fn reverse_request(
        &self,
        operation: &str,
        payload: Value,
        deadline: Instant,
    ) -> Result<Value, DomainError> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let connection = queue.as_ref().ok_or_else(|| {
            DomainError::new(
                ErrorCode::IoError,
                "frontend disconnected before a reverse request",
            )
        })?;
        if Instant::now() >= deadline {
            return Err(DomainError::new(
                ErrorCode::Timeout,
                "reverse request deadline elapsed",
            ));
        }
        let waiters = Arc::clone(&connection.waiters);
        let (reply, answer) = mpsc::sync_channel(1);
        let id = self
            .reverse_ids
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        {
            let mut pending = waiters.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.len() >= MAX_REVERSE_REQUESTS {
                return Err(DomainError::new(
                    ErrorCode::ResourceLimit,
                    "reverse request slots are full",
                ));
            }
            pending.insert(id, reply);
        }
        if connection
            .sender
            .try_send(LinkFrame::ReverseRequest {
                id,
                operation: operation.to_owned(),
                payload,
            })
            .is_err()
        {
            waiters
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            *queue = None;
            return Err(DomainError::new(
                ErrorCode::IoError,
                "frontend cannot receive a reverse request",
            ));
        }
        drop(queue);
        let result = answer.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        waiters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        match result {
            Ok(value) => Ok(value),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(DomainError::new(
                ErrorCode::Timeout,
                "frontend did not answer a reverse request",
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(DomainError::new(
                ErrorCode::IoError,
                "frontend disconnected during a reverse request",
            )),
        }
    }

    /// Queues one event for the connected App. Without an App the event is not kept: the App
    /// reads state through snapshots when it connects.
    pub fn push(&self, session_id: Option<&UuidV4>, seq: u64, event: &str, payload: Value) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(connection) = queue.as_ref() else {
            return;
        };
        let frame = LinkFrame::Event {
            session_id: session_id.cloned(),
            seq,
            event: event.to_owned(),
            payload,
        };
        if connection.sender.try_send(frame).is_err() {
            // Full or closed: dropping the sender ends the writer, which ends the connection.
            *queue = None;
        }
    }
}

pub(crate) struct FrontendActivitySnapshot {
    pub(crate) visible: bool,
    pub(crate) requests: usize,
    pub(crate) reverse_requests: usize,
    pub(crate) app_used: bool,
    pub(crate) revision: u64,
}

#[derive(Default)]
struct FrontendActivity {
    visible: bool,
    requests: usize,
    reverse_requests: usize,
    app_used: bool,
    revision: u64,
    closing: bool,
    lifecycle: Option<Arc<crate::recycle::Recycle>>,
}

impl FrontendActivity {
    fn busy(&self) -> bool {
        self.visible || self.requests != 0 || self.reverse_requests != 0
    }

    fn set_visible(&mut self, visible: bool) {
        self.app_used |= visible;
        if visible != self.visible {
            self.visible = visible;
            self.record_activity();
        }
    }

    fn record_activity(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.notify_lifecycle();
    }

    fn notify_lifecycle(&self) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.changed();
        }
    }
}

fn activity(state: &Mutex<FrontendActivity>) -> std::sync::MutexGuard<'_, FrontendActivity> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy)]
enum RequestOrigin {
    App,
    Daemon,
}

pub(crate) struct FrontendRequest(Arc<Mutex<FrontendActivity>>, RequestOrigin);

impl FrontendRequest {
    fn begin(state: &Arc<Mutex<FrontendActivity>>, origin: RequestOrigin) -> Option<Self> {
        let mut current = activity(state);
        if current.closing {
            return None;
        }
        match origin {
            RequestOrigin::App => {
                current.app_used = true;
                current.requests += 1;
            }
            RequestOrigin::Daemon => current.reverse_requests += 1,
        }
        current.record_activity();
        Some(Self(Arc::clone(state), origin))
    }
}

impl Drop for FrontendRequest {
    fn drop(&mut self) {
        let mut current = activity(&self.0);
        match self.1 {
            RequestOrigin::App => current.requests -= 1,
            RequestOrigin::Daemon => current.reverse_requests -= 1,
        }
        current.notify_lifecycle();
    }
}

/// Answers one request: its operation name and payload in, the response payload out.
pub type Handler = Arc<dyn Fn(&str, &Value) -> Value + Send + Sync>;

/// The response payload of a refused request.
pub fn error_payload(error: &DomainError) -> Value {
    let mut body = json!({"code": error.code, "reason": error.reason});
    if let Some(peer) = &error.peer_reason {
        body["peer_reason"] = Value::from(peer.clone());
    }
    json!({"error": body})
}

/// Serves one connected frontend until the connection ends.
pub(crate) fn serve(
    mut stream: UnixStream,
    identity: &ModuleIdentity,
    handler: Handler,
    pusher: &Pusher,
) -> Result<(), DomainError> {
    // Any App can bind the abstract name while the frontend is not running, so the peer is
    // authenticated before this daemon tells it anything.
    let expected_uid = fs::metadata(identity.frontend_data())
        .map_err(|error| {
            DomainError::os(
                ErrorCode::NotFound,
                "frontend package data directory is missing",
                &error,
            )
        })?
        .uid();
    let peer = peer_uid(&stream).map_err(|error| {
        DomainError::os(
            ErrorCode::IoError,
            "cannot authenticate frontend socket",
            &error,
        )
    })?;
    if peer != expected_uid {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "frontend socket peer is not the frontend package",
        ));
    }
    stream
        .set_read_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(|error| {
            DomainError::os(
                ErrorCode::IoError,
                "cannot bound frontend handshake",
                &error,
            )
        })?;
    stream
        .set_write_timeout(Some(WRITE_TIMEOUT))
        .map_err(|error| {
            DomainError::os(ErrorCode::IoError, "cannot bound frontend writes", &error)
        })?;
    send_json(
        &mut stream,
        &DaemonHello {
            protocol_version: LINK_PROTOCOL_VERSION,
            role: DAEMON_ROLE.to_owned(),
            module_id: identity.module_id.to_owned(),
            version_name: env!("CARGO_PKG_VERSION").to_owned(),
            version_code: crate::VERSION_CODE,
        },
    )?;
    let hello: FrontendHello = receive_json(&mut stream)?;
    if hello.protocol_version != LINK_PROTOCOL_VERSION
        || hello.role != FRONTEND_ROLE
        || hello.package != identity.frontend_package
    {
        return Err(DomainError::new(
            ErrorCode::ProtocolIncompatible,
            "frontend hello does not match this module",
        ));
    }
    stream.set_read_timeout(None).map_err(|error| {
        DomainError::os(
            ErrorCode::IoError,
            "cannot clear frontend handshake timeout",
            &error,
        )
    })?;
    let writer = Arc::new(Mutex::new(stream.try_clone().map_err(|error| {
        DomainError::os(ErrorCode::IoError, "cannot share frontend socket", &error)
    })?));
    let (sender, events) = mpsc::sync_channel(EVENT_QUEUE);
    let event_writer = Arc::clone(&writer);
    let shutdown = stream.try_clone().map_err(|error| {
        DomainError::os(ErrorCode::IoError, "cannot share frontend socket", &error)
    })?;
    let waiters = Arc::new(ReverseWaiters::default());
    *pusher.queue.lock().unwrap_or_else(PoisonError::into_inner) = Some(Outgoing {
        sender,
        waiters: Arc::clone(&waiters),
    });
    pusher.connected.notify_all();
    thread::spawn(move || {
        for frame in events {
            let mut stream = event_writer.lock().unwrap_or_else(PoisonError::into_inner);
            if send_json(&mut stream, &frame).is_err() {
                break;
            }
        }
        // The queue overflowed or the connection is gone: end it, so the read loop returns.
        let _ = shutdown.shutdown(std::net::Shutdown::Both);
    });
    let served = serve_requests(&mut stream, &writer, handler, &pusher.activity, &waiters);
    activity(&pusher.activity).set_visible(false);
    *pusher.queue.lock().unwrap_or_else(PoisonError::into_inner) = None;
    waiters
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    served
}

fn serve_requests(
    stream: &mut UnixStream,
    writer: &Arc<Mutex<UnixStream>>,
    handler: Handler,
    frontend: &Arc<Mutex<FrontendActivity>>,
    waiters: &ReverseWaiters,
) -> Result<(), DomainError> {
    let in_flight = Arc::new(AtomicUsize::new(0));
    loop {
        let (id, operation, payload) = match receive_json(stream)? {
            LinkFrame::Request {
                id,
                operation,
                payload,
            } => (id, operation, payload),
            LinkFrame::ReverseResponse { id, payload } => {
                if let Some(reply) = waiters
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id)
                {
                    let _ = reply.try_send(payload);
                }
                continue;
            }
            _ => {
                return Err(DomainError::new(
                    ErrorCode::ProtocolIncompatible,
                    "unexpected frame from frontend",
                ));
            }
        };
        if operation == FRONTEND_VISIBILITY {
            // Report lifecycle changes in connection order, even when all worker slots are used.
            let result = {
                let mut state = activity(frontend);
                match serde_json::from_value::<FrontendVisibility>(payload) {
                    Ok(_) if state.closing => idle_shutdown_error(),
                    Ok(report) => {
                        if !state.app_used {
                            state.app_used = true;
                            state.record_activity();
                        }
                        state.set_visible(report.visible);
                        json!({})
                    }
                    Err(_) => error_payload(&DomainError::invalid("invalid frontend visibility")),
                }
            };
            respond(writer, id, result);
            continue;
        }
        if in_flight.fetch_add(1, Ordering::AcqRel) >= MAX_IN_FLIGHT {
            in_flight.fetch_sub(1, Ordering::AcqRel);
            respond(
                writer,
                id,
                error_payload(&DomainError::new(
                    ErrorCode::ResourceLimit,
                    "frontend request slots are full",
                )),
            );
            continue;
        }
        let Some(request) = FrontendRequest::begin(frontend, RequestOrigin::App) else {
            in_flight.fetch_sub(1, Ordering::AcqRel);
            respond(writer, id, idle_shutdown_error());
            continue;
        };
        let handler = Arc::clone(&handler);
        let writer = Arc::clone(writer);
        let in_flight = Arc::clone(&in_flight);
        thread::spawn(move || {
            // A handler that panics is answered too, and its slot comes back.
            let payload = crate::answer_request(|| handler(&operation, &payload));
            respond(&writer, id, payload);
            in_flight.fetch_sub(1, Ordering::AcqRel);
            drop(request);
        });
    }
}

fn idle_shutdown_error() -> Value {
    error_payload(&DomainError::new(
        ErrorCode::CapabilityUnavailable,
        "daemon is ending its idle instance",
    ))
}

/// A response that cannot be written belongs to a connection that has ended; the read loop
/// observes that end on its own. A response too large for a frame is refused before anything
/// is written, and the request is answered with that error instead of never.
fn respond(writer: &Mutex<UnixStream>, id: u64, payload: Value) {
    let mut stream = writer.lock().unwrap_or_else(PoisonError::into_inner);
    if let Err(error) = send_json(&mut stream, &LinkFrame::Response { id, payload })
        && error.code == ErrorCode::ResourceLimit
    {
        let payload = error_payload(&DomainError::new(
            ErrorCode::ResourceLimit,
            "the answer is larger than a link frame",
        ));
        let _ = send_json(&mut stream, &LinkFrame::Response { id, payload });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_updates_in_order_and_rejects_an_invalid_payload() {
        let (mut app, mut daemon) = UnixStream::pair().unwrap();
        let pusher = Arc::new(Pusher::default());
        let frontend = Arc::clone(&pusher);
        let reader = thread::spawn(move || {
            let writer = Arc::new(Mutex::new(daemon.try_clone().unwrap()));
            let unused_handler = Arc::new(|_: &str, _: &Value| -> Value { unreachable!() });
            let _ = serve_requests(
                &mut daemon,
                &writer,
                unused_handler,
                &frontend.activity,
                &ReverseWaiters::default(),
            );
        });
        let mut report = |id, payload| {
            send_json(
                &mut app,
                &LinkFrame::Request {
                    id,
                    operation: FRONTEND_VISIBILITY.to_owned(),
                    payload,
                },
            )
            .unwrap();
            let LinkFrame::Response {
                id: answered,
                payload,
            } = receive_json(&mut app).unwrap()
            else {
                panic!("visibility requires a response");
            };
            assert_eq!(answered, id);
            payload
        };
        assert!(!pusher.frontend_visible());
        assert_eq!(report(1, json!({"visible": true})), json!({}));
        assert!(pusher.frontend_visible());
        assert_eq!(
            report(2, json!({"visible": "false"}))["error"]["code"],
            "INVALID_ARGUMENT"
        );
        assert!(pusher.frontend_visible());
        assert_eq!(report(3, json!({"visible": false})), json!({}));
        assert!(!pusher.frontend_visible());
        drop(app);
        reader.join().unwrap();
    }

    #[test]
    fn idle_shutdown_refuses_active_and_intervening_requests() {
        let pusher = Pusher::default();
        let request = FrontendRequest::begin(&pusher.activity, RequestOrigin::App).unwrap();
        let revision = pusher.activity_snapshot().revision;
        assert!(!pusher.begin_idle_shutdown(revision));
        drop(request);
        assert!(!pusher.begin_idle_shutdown(revision.wrapping_sub(1)));
        assert!(pusher.begin_idle_shutdown(revision));
        assert!(FrontendRequest::begin(&pusher.activity, RequestOrigin::App).is_none());
    }

    #[test]
    fn reverse_reply_uses_a_separate_id_space_and_releases_its_waiter() {
        let (mut app, mut daemon) = UnixStream::pair().unwrap();
        let pusher = Arc::new(Pusher::default());
        let waiters = Arc::new(ReverseWaiters::default());
        let (sender, frames) = mpsc::sync_channel(4);
        *pusher.queue.lock().unwrap() = Some(Outgoing {
            sender,
            waiters: Arc::clone(&waiters),
        });
        let frontend = Arc::clone(&pusher);
        let replies = Arc::clone(&waiters);
        let reader = thread::spawn(move || {
            let writer = Arc::new(Mutex::new(daemon.try_clone().unwrap()));
            let handler = Arc::new(|_: &str, payload: &Value| payload.clone());
            let _ = serve_requests(&mut daemon, &writer, handler, &frontend.activity, &replies);
        });
        let call = thread::spawn(move || {
            let _activity = pusher.reserve_activity().unwrap();
            pusher.reverse_request(
                "test",
                json!({"request":true}),
                Instant::now() + Duration::from_secs(2),
            )
        });
        let LinkFrame::ReverseRequest { id, .. } =
            frames.recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("expected reverse request");
        };
        send_json(
            &mut app,
            &LinkFrame::Request {
                id,
                operation: "echo".into(),
                payload: json!({"normal":true}),
            },
        )
        .unwrap();
        let normal: LinkFrame = receive_json(&mut app).unwrap();
        assert_eq!(
            normal,
            LinkFrame::Response {
                id,
                payload: json!({"normal":true})
            }
        );
        send_json(
            &mut app,
            &LinkFrame::ReverseResponse {
                id,
                payload: json!({"posted":true}),
            },
        )
        .unwrap();
        assert_eq!(call.join().unwrap().unwrap(), json!({"posted":true}));
        assert!(waiters.lock().unwrap().is_empty());
        drop(app);
        reader.join().unwrap();
    }
}
