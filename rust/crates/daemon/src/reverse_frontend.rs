use crate::frontend::{FrontendRequest, Pusher};
use contract::ErrorCode;
use common::ModuleIdentity;
use domain::DomainError;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_RECHECK: Duration = Duration::from_millis(50);
const SERVICE: &str = "com.harnessgeek.app.ReverseRequestService";

pub(crate) struct ReverseFrontend {
    pusher: Arc<Pusher>,
    component: String,
    service: Mutex<ServiceUse>,
}

#[derive(Default)]
struct ServiceUse {
    users: usize,
    started: bool,
}

impl ReverseFrontend {
    pub(crate) fn new(identity: ModuleIdentity, pusher: Arc<Pusher>) -> Self {
        Self {
            pusher,
            component: format!("{}/{SERVICE}", identity.frontend_package),
            service: Mutex::default(),
        }
    }

    pub(crate) fn visible(&self) -> bool {
        self.pusher.frontend_visible()
    }

    pub(crate) fn reserve_activity(&self) -> Option<FrontendRequest> {
        self.pusher.reserve_activity()
    }

    /// The caller keeps its frontend activity reservation until the request and any service
    /// cleanup finish. The eligibility check runs again after connecting a cold frontend.
    pub(crate) fn request<T: DeserializeOwned>(
        &self,
        operation: &str,
        payload: impl Serialize,
        timeout: Duration,
        eligible: impl Fn() -> Result<bool, DomainError>,
    ) -> Result<Option<T>, DomainError> {
        if !eligible()? {
            return Ok(None);
        }
        let deadline = Instant::now() + timeout;
        self.service
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .users += 1;
        let _service = ServiceLease(self);
        let payload = serde_json::to_value(payload).map_err(|_| {
            DomainError::new(ErrorCode::InternalError, "cannot encode frontend request")
        })?;
        let send = || -> Result<Option<Value>, DomainError> {
            self.pusher.wait_for_connection(deadline)?;
            if !eligible()? {
                return Ok(None);
            }
            self.pusher
                .reverse_request(operation, payload.clone(), deadline)
                .map(Some)
        };
        self.ensure_service(false)?;
        let reply = match send() {
            Err(error) if error.code == ErrorCode::IoError && !self.pusher.connected() => {
                self.ensure_service(true)?;
                send()?
            }
            result => result?,
        };
        reply.map(decode_reply).transpose()
    }

    fn ensure_service(&self, reconnecting: bool) -> Result<(), DomainError> {
        let mut state = self.service.lock().unwrap_or_else(PoisonError::into_inner);
        if self.pusher.connected() || (state.started && !reconnecting) {
            return Ok(());
        }
        // Include timed-out starts in cleanup. Android might already have accepted the command.
        state.started = true;
        if let Err(error) = self.service_command("start-foreground-service") {
            state.started = false;
            self.stop_service();
            return Err(error);
        }
        Ok(())
    }

    fn service_command(&self, action: &str) -> Result<(), DomainError> {
        run_frontend_command(
            "/system/bin/am",
            &[
                action,
                "--user",
                "0",
                "--include-stopped-packages",
                "-n",
                &self.component,
            ],
        )
    }

    fn stop_service(&self) {
        if let Err(error) = self.service_command("stopservice") {
            eprintln!(
                "harnessgeekd: cannot stop short frontend service: {}",
                error.reason
            );
        }
    }
}

struct ServiceLease<'a>(&'a ReverseFrontend);

impl Drop for ServiceLease<'_> {
    fn drop(&mut self) {
        let mut state = self
            .0
            .service
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.users -= 1;
        if state.users == 0 && state.started {
            state.started = false;
            self.0.stop_service();
        }
    }
}

fn decode_reply<T: DeserializeOwned>(reply: Value) -> Result<T, DomainError> {
    if let Some(error) = reply.get("error") {
        let code =
            serde_json::from_value(error["code"].clone()).unwrap_or(ErrorCode::InternalError);
        let mut refusal = DomainError::new(code, "frontend refused the request");
        refusal.peer_reason = error["reason"].as_str().map(str::to_owned);
        return Err(refusal);
    }
    serde_json::from_value(reply).map_err(|_| {
        DomainError::new(
            ErrorCode::ProtocolIncompatible,
            "invalid frontend reverse reply",
        )
    })
}

pub(crate) fn run_frontend_command(program: &str, args: &[&str]) -> Result<(), DomainError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| {
            DomainError::os(
                ErrorCode::IoError,
                "cannot start Android frontend command",
                &error,
            )
        })?;
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let mut error =
                    DomainError::new(ErrorCode::IoError, "Android frontend command failed");
                error.peer_reason = Some(status.to_string());
                return Err(error);
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(COMMAND_RECHECK),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(error) => DomainError::os(
                        ErrorCode::IoError,
                        "cannot wait for Android frontend command",
                        &error,
                    ),
                    Ok(_) => {
                        DomainError::new(ErrorCode::Timeout, "Android frontend command timed out")
                    }
                });
            }
        }
    }
}
