use super::{BUNDLE, ProcessRecord, ProcessSource, TestDaemon, WAIT};
use std::{
    future::{Future, poll_fn},
    io,
    sync::{Arc, Mutex, mpsc},
    task::Poll,
};
use tokio::sync::oneshot;
use tracing::{
    Event, Subscriber,
    field::{Field, Visit},
    instrument::WithSubscriber,
};
use tracing_subscriber::{Layer, Registry, layer::Context, prelude::*};

struct GatedScan {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl ProcessSource for GatedScan {
    fn enumerate(&self) -> io::Result<Vec<ProcessRecord>> {
        if let Some(entered) = self.entered.lock().unwrap().take() {
            entered.send(()).unwrap();
            self.release.lock().unwrap().recv_timeout(WAIT / 2).unwrap();
        }
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct StartupFields {
    message: String,
    discovery_ok: bool,
}
impl Visit for StartupFields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        }
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        if field.name() == "initial_discovery_ok" {
            self.discovery_ok = value;
        }
    }
}
struct Capture(Arc<Mutex<Vec<bool>>>);
impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = StartupFields::default();
        event.record(&mut fields);
        if fields.message == "Daemon startup complete" {
            self.0.lock().unwrap().push(fields.discovery_ok);
        }
    }
}

#[tokio::test]
async fn startup_ready_waits_for_initial_discovery_to_finish() {
    tokio::time::timeout(WAIT, async {
        let root = tempfile::tempdir().unwrap();
        let mut owner = TestDaemon::new(root.path(), &BUNDLE).await;
        owner.config().update(|config| {
            config.server_port = 0.0;
            config.dashboard_port = 0.0;
        });
        let (entered, initial_scan_running) = oneshot::channel();
        let (permit, release) = mpsc::channel();
        let scan = Arc::new(GatedScan { entered: Mutex::new(Some(entered)), release: Mutex::new(release) });
        let events = Arc::new(Mutex::new(Vec::new()));
        // While only one subscriber is registered, `tracing` asks just the thread
        // that first reaches an event whether it is wanted, and remembers "no"
        // for all. That can be another test's daemon. With two it asks them all.
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
        let subscriber = Registry::default().with(Capture(events.clone()));
        {
            let mut compose = std::pin::pin!(owner.compose(scan).with_subscriber(subscriber));
            tokio::select! {
                entered = initial_scan_running => entered.unwrap(),
                result = &mut compose => panic!("startup finished before initial discovery: {result:?}"),
            }
            poll_fn(|cx| {
                assert!(compose.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            }).await;
            assert!(events.lock().unwrap().is_empty(), "must not report readiness before the initial scan returns");
            permit.send(()).unwrap();
            compose.await.unwrap();
        }
        assert_eq!(*events.lock().unwrap(), [true]);
        owner.shutdown().await.unwrap();
    }).await.unwrap();
}
