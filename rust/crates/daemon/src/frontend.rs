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
    fs,
    os::unix::{fs::MetadataExt, net::UnixStream},
    sync::mpsc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

pub const MAX_IN_FLIGHT: usize = 8;
/// Events waiting for the App on one connection.
pub const EVENT_QUEUE: usize = 4096;

/// The event queue of the connected App, if any.
#[derive(Default)]
pub struct Pusher {
    queue: Mutex<Option<mpsc::SyncSender<LinkFrame>>>,
    activity: Arc<Mutex<FrontendActivity>>,
}

impl Pusher {
    pub fn frontend_visible(&self) -> bool {
        activity(&self.activity).visible
    }

    pub(crate) fn activity(&self) -> (bool, u64) {
        let state = activity(&self.activity);
        (state.busy(), state.revision)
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

    /// Queues one event for the connected App. Without an App the event is not kept: the App
    /// reads state through snapshots when it connects.
    pub fn push(&self, session_id: Option<&UuidV4>, seq: u64, event: &str, payload: Value) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sender) = queue.as_ref() else {
            return;
        };
        let frame = LinkFrame::Event {
            session_id: session_id.cloned(),
            seq,
            event: event.to_owned(),
            payload,
        };
        if sender.try_send(frame).is_err() {
            // Full or closed: dropping the sender ends the writer, which ends the connection.
            *queue = None;
        }
    }
}

#[derive(Default)]
struct FrontendActivity {
    visible: bool,
    running: usize,
    revision: u64,
    closing: bool,
}

impl FrontendActivity {
    fn busy(&self) -> bool {
        self.visible || self.running != 0
    }

    fn set_visible(&mut self, visible: bool) {
        if visible != self.visible {
            self.visible = visible;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

fn activity(state: &Mutex<FrontendActivity>) -> std::sync::MutexGuard<'_, FrontendActivity> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

struct FrontendRequest(Arc<Mutex<FrontendActivity>>);

impl FrontendRequest {
    fn begin(state: &Arc<Mutex<FrontendActivity>>) -> Option<Self> {
        let mut current = activity(state);
        if current.closing {
            return None;
        }
        current.running += 1;
        current.revision = current.revision.wrapping_add(1);
        Some(Self(Arc::clone(state)))
    }
}

impl Drop for FrontendRequest {
    fn drop(&mut self) {
        activity(&self.0).running -= 1;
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
    let writer = Arc::new(Mutex::new(stream.try_clone().map_err(|error| {
        DomainError::os(ErrorCode::IoError, "cannot share frontend socket", &error)
    })?));
    let (sender, events) = mpsc::sync_channel(EVENT_QUEUE);
    *pusher.queue.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
    let event_writer = Arc::clone(&writer);
    let shutdown = stream.try_clone().map_err(|error| {
        DomainError::os(ErrorCode::IoError, "cannot share frontend socket", &error)
    })?;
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
    let served = serve_requests(&mut stream, &writer, handler, &pusher.activity);
    activity(&pusher.activity).set_visible(false);
    *pusher.queue.lock().unwrap_or_else(PoisonError::into_inner) = None;
    served
}

fn serve_requests(
    stream: &mut UnixStream,
    writer: &Arc<Mutex<UnixStream>>,
    handler: Handler,
    frontend: &Arc<Mutex<FrontendActivity>>,
) -> Result<(), DomainError> {
    let in_flight = Arc::new(AtomicUsize::new(0));
    loop {
        let LinkFrame::Request {
            id,
            operation,
            payload,
        } = receive_json(stream)?
        else {
            return Err(DomainError::new(
                ErrorCode::ProtocolIncompatible,
                "the frontend sent a frame other than a request",
            ));
        };
        if operation == FRONTEND_VISIBILITY {
            // Report lifecycle changes in connection order, even when all worker slots are used.
            let result = {
                let mut state = activity(frontend);
                match serde_json::from_value::<FrontendVisibility>(payload) {
                    Ok(_) if state.closing => idle_shutdown_error(),
                    Ok(report) => {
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
        let Some(request) = FrontendRequest::begin(frontend) else {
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
            let _ = serve_requests(&mut daemon, &writer, unused_handler, &frontend.activity);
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
        let request = FrontendRequest::begin(&pusher.activity).unwrap();
        let (_, revision) = pusher.activity();
        assert!(!pusher.begin_idle_shutdown(revision));
        drop(request);
        assert!(!pusher.begin_idle_shutdown(revision.wrapping_sub(1)));
        assert!(pusher.begin_idle_shutdown(revision));
        assert!(FrontendRequest::begin(&pusher.activity).is_none());
    }
}
