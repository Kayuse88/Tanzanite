use std::collections::BTreeMap;
use std::sync::Mutex;

use anyhow::Result;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tanzanite::{ResourceLifecycle, ResourceSpec, ResourceStatus};
use tokio::sync::{mpsc, oneshot};

use super::{Api, ResourceView};
use crate::observe::{terminal, Observation};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Start,
    Stop,
    Restart,
    #[serde(skip)]
    Custom(usize),
}

impl Action {
    fn pending(self) -> &'static str {
        match self {
            Self::Start => "Starting",
            Self::Stop => "Stopping",
            Self::Restart => "Restarting",
            Self::Custom(_) => "Executing",
        }
    }
}

pub(crate) struct Command {
    pub action: Action,
    pub reply: oneshot::Sender<Result<()>>,
}

struct Service {
    sender: mpsc::Sender<Command>,
    busy: Option<Action>,
    generation: u64,
}

// Only services that completed initial startup have a command receiver. The
// lock covers checking and reserving a resource, never a DCP operation.
#[derive(Default)]
pub(crate) struct Controls(Mutex<BTreeMap<String, Service>>);

impl Controls {
    pub fn register(&self, name: &str) -> mpsc::Receiver<Command> {
        let (sender, receiver) = mpsc::channel(1);
        self.0.lock().unwrap().insert(
            name.into(),
            Service {
                sender,
                busy: None,
                generation: 0,
            },
        );
        receiver
    }

    // Console streams belong to a workload, including replacements that
    // subsequently fail a health check or time out waiting for readiness.
    pub fn recreated(&self, name: &str) {
        self.0
            .lock()
            .unwrap()
            .get_mut(name)
            .expect("registered service")
            .generation += 1;
    }

    pub fn finish(&self, name: &str) {
        let mut services = self.0.lock().unwrap();
        let service = services.get_mut(name).expect("registered service");
        service.busy = None;
    }
}

fn available(status: &ResourceStatus) -> &'static [Action] {
    if status.state.eq_ignore_ascii_case("running") {
        &[Action::Stop, Action::Restart]
    } else if status.state.eq_ignore_ascii_case("starting") {
        // A timed-out launch may still be starting in DCP.
        &[Action::Stop]
    } else if terminal(&status.state) {
        &[Action::Start]
    } else {
        &[]
    }
}

impl Service {
    fn project(&self, status: &mut ResourceStatus) -> &'static [Action] {
        if let Some(action) = self.busy {
            if matches!(action, Action::Custom(_)) {
                return &[];
            }
            status.state = action.pending().into();
            status.pid = None;
            status.message = None;
            status.health = None;
            status.health_message = None;
            return &[];
        }
        // Once startup has finished, an absent workload means a failed or
        // interrupted recreation. Allow a fresh start in the same session.
        if status.state == "Pending" {
            status.state = "Stopped".into();
        }
        available(status)
    }
}

type Failure = (StatusCode, String);

fn unavailable() -> Failure {
    (StatusCode::SERVICE_UNAVAILABLE, "Host is stopping".into())
}

impl Controls {
    pub(crate) fn view(&self, spec: &ResourceSpec, observed: &Observation) -> Result<ResourceView> {
        let services = self.0.lock().unwrap();
        let mut view = ResourceView::new(spec, observed)?;
        if let Some(service) = services.get(&spec.name) {
            view.generation = service.generation;
            view.actions = service.project(&mut view.status);
            if service.busy.is_none() && view.status.state.eq_ignore_ascii_case("running") {
                view.commands = spec.commands.iter().map(|c| c.name.clone()).collect();
            }
        }
        Ok(view)
    }

    fn submit(
        &self,
        spec: &ResourceSpec,
        observed: &Observation,
        action: Action,
    ) -> Result<oneshot::Receiver<Result<()>>, Failure> {
        let name = &spec.name;
        if spec.lifecycle == ResourceLifecycle::StartupTask {
            return Err((
                StatusCode::CONFLICT,
                format!("'{name}' is a one-off startup task"),
            ));
        }
        let (reply, result) = oneshot::channel();
        let mut services = self.0.lock().unwrap();
        let Some(service) = services.get_mut(name) else {
            return Err((StatusCode::CONFLICT, "Host is still starting".into()));
        };
        let mut status = observed
            .status(spec)
            .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
        let allowed = match action {
            Action::Custom(index) => {
                index < spec.commands.len()
                    && service.busy.is_none()
                    && status.state.eq_ignore_ascii_case("running")
            }
            action => service.project(&mut status).contains(&action),
        };
        if !allowed {
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "{action:?} is unavailable for '{name}' while its state is {}",
                    status.state
                ),
            ));
        }
        service
            .sender
            .try_send(Command { action, reply })
            .map_err(|_| unavailable())?;
        service.busy = Some(action);
        Ok(result)
    }
}

impl Api {
    pub(crate) async fn invoke(&self, name: &str, command: &str) -> Result<StatusCode, Failure> {
        let index = self
            .model
            .resources
            .iter()
            .find(|r| r.name == name)
            .and_then(|r| r.commands.iter().position(|cmd| cmd.name == command))
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    format!("unknown command '{command}' on '{name}'"),
                )
            })?;
        self.act(name, Action::Custom(index)).await
    }

    pub(crate) async fn act(&self, name: &str, action: Action) -> Result<StatusCode, Failure> {
        let Some(spec) = self.model.resources.iter().find(|r| r.name == name) else {
            return Err((StatusCode::NOT_FOUND, format!("unknown resource '{name}'")));
        };
        if self.stop.is_cancelled() {
            return Err(unavailable());
        }

        let result = self.controls.submit(spec, &self.observed, action)?;
        let label = match action {
            Action::Custom(i) => spec.commands[i].name.clone(),
            other => format!("{other:?}"),
        };
        match result.await.map_err(|_| unavailable())? {
            Ok(()) => Ok(StatusCode::NO_CONTENT),
            Err(error) => {
                // Full DCP responses may contain environment values or arguments.
                let message = self.parameters.redactor.redact(&error.to_string());
                let error = self.parameters.sanitize_error(error);
                eprintln!("{label} '{name}' failed: {error:#}");
                Err((
                    StatusCode::BAD_GATEWAY,
                    format!("{label} '{name}' failed: {message}"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;

    #[test]
    fn actions_follow_workload_state() {
        let host = Host::new();
        host.add_process("api", "server");
        let spec = &host.model().resources[0];
        let mut status = Observation::default().status(spec).unwrap();
        for state in ["Pending", "Stopping", "Restarting"] {
            status.state = state.into();
            assert!(available(&status).is_empty());
        }
        for state in [
            "Stopped",
            "Finished",
            "Exited",
            "FailedToStart",
            "Failed",
            "Terminated",
        ] {
            status.state = state.into();
            assert_eq!(available(&status), [Action::Start]);
        }
        status.state = "Running".into();
        assert_eq!(available(&status), [Action::Stop, Action::Restart]);
    }

    #[test]
    fn controls_only_accept_one_command_per_ready_service() {
        let host = Host::new();
        host.add_process("build", "builder").run_to_completion();
        host.add_process("api", "server");
        host.add_container("cache", "redis:7");
        let [task, api, cache] = &host.model().resources[..] else {
            unreachable!()
        };
        let controls = Controls::default();
        let observed = Observation::default();
        let view = |spec| controls.view(spec, &observed).unwrap();
        let start = |spec| controls.submit(spec, &observed, Action::Start);

        for spec in [task, api, cache] {
            assert!(view(spec).actions.is_empty());
            assert_eq!(start(spec).unwrap_err().0, StatusCode::CONFLICT);
        }
        let mut api_commands = controls.register(&api.name);
        let _cache_commands = controls.register(&cache.name);
        // A missing workload after initial launch can be started again.
        assert_eq!(view(api).status.state, "Stopped");
        assert_eq!(view(api).actions, [Action::Start]);
        drop(start(api).unwrap());
        let command = api_commands.try_recv().unwrap();
        assert_eq!(command.action, Action::Start);
        assert!(command.reply.is_closed());
        assert_eq!(view(api).status.state, "Starting");
        assert!(view(api).actions.is_empty());
        assert_eq!(start(api).unwrap_err().0, StatusCode::CONFLICT);
        assert!(start(cache).is_ok());
        assert_eq!(start(task).unwrap_err().0, StatusCode::CONFLICT);

        controls.finish(&api.name);
        assert_eq!(view(api).generation, 0);
        assert!(start(api).is_ok());
        controls.recreated(&api.name);
        assert_eq!(view(api).generation, 1);
        assert!(view(api).actions.is_empty());
        controls.finish(&api.name);
        assert_eq!(view(api).generation, 1);
        assert_eq!(view(cache).generation, 0);
    }
}
