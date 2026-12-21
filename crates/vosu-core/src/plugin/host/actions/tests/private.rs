//! A tool's private backend answers its own page and, with `cli`, `vosux`.
//! Everyone else gets one answer, whether or not the action exists.
use super::*;
use crate::{actions::JobOwner, identity::ToolPackageIdentity};
use vosu_plugin_api::ActionInvoke;

const PRIVATE: &str = "tool.meter.queue.add";
const MISSING: &str = "tool.meter.queue.gone";

/// A live provider whose one action is `id`, private to `owner`.
fn backend(
    host: &Arc<PluginHost>,
    instance_id: u64,
    name: &str,
    id: &str,
    owner: &ToolPackageIdentity,
    (page, cli): (bool, bool),
) -> mpsc::Receiver<Message> {
    let events = instance(host, instance_id, name, "");
    make_private(host, &format!("{name}.nested.echo"), id, owner, (page, cli));
    events
}

fn make_private(
    host: &PluginHost,
    from: &str,
    id: &str,
    owner: &ToolPackageIdentity,
    (page, cli): (bool, bool),
) {
    let private = PrivateAction {
        owner: owner.clone(),
        page,
    };
    host.make_action_private(from, id, private, cli);
}

fn page(package: &ToolPackageIdentity) -> Principal {
    Principal::Tool(JobOwner::for_tool(package.clone()))
}

#[test]
fn a_plugin_or_backend_gets_one_answer_for_an_existing_and_a_missing_private_action() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _entered = runtime.enter();
    let (_dir, host) = test_host(runtime.handle().clone());
    let owner = ToolPackageIdentity::new("meter");
    let own = "tests.actions.private.own";
    let own_events = backend(&host, 9701, own, PRIVATE, &owner, (true, true));
    let plugin_events = instance(&host, 9702, "tests.actions.private.plugin", "");
    let other_events = backend(
        &host,
        9703,
        "tests.actions.private.other",
        "tool.other.run",
        &ToolPackageIdentity::new("other"),
        (true, true),
    );
    // No package can declare these grants; hold them anyway.
    for caller in [9701, 9702, 9703] {
        let mut state = host.action_state.lock().unwrap();
        let grants = state.grants.get_mut(&PluginInstanceId(caller)).unwrap();
        grants.extend([PRIVATE, MISSING].map(|action| ActionGrant {
            action: action.into(),
            version: semver::VersionReq::STAR,
        }));
    }
    let mut invocation = 100;
    for (caller, events) in [
        (9702, &plugin_events),
        (9703, &other_events),
        // Not even the backend itself.
        (9701, &own_events),
    ] {
        // Valid arguments, invalid ones, and a session that does not exist.
        for (args, session) in [
            (CborValue::Text("input".into()), None),
            (CborValue::Bool(true), None),
            (CborValue::Text("input".into()), Some(424_242)),
        ] {
            let mut answer = |action: &str| {
                invocation += 1;
                let call = ActionCall {
                    invocation,
                    action: action.into(),
                    session,
                    args: args.clone(),
                };
                let status = host.handle(PluginInstanceId(caller), Message::ActionCall(call), 0);
                match events.recv_timeout(WAIT).unwrap() {
                    Message::ActionResult(result) => {
                        assert_eq!(result.invocation, invocation);
                        (
                            status,
                            ActionResult {
                                invocation: 0,
                                ..result
                            },
                        )
                    }
                    other => panic!("{other:?}"),
                }
            };
            let existing = answer(PRIVATE);
            assert_eq!(existing.1.code.as_deref(), Some("permission_denied"));
            assert_eq!(existing, answer(MISSING), "caller {caller}, {args:?}");
        }
    }
    assert!(own_events.try_recv().is_err(), "the backend saw a call");
    host.destroy_all(WAIT);
}

#[test]
fn only_the_same_package_and_a_cli_action_reach_a_backend() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _entered = runtime.enter();
    let (_dir, host) = test_host(runtime.handle().clone());
    let owner = ToolPackageIdentity::new("meter");
    let name = "tests.actions.private.meter";
    let events = backend(&host, 9711, name, PRIVATE, &owner, (true, false));
    let prepare = |principal: Principal, session: Option<&str>, arguments| {
        host.prepare_action(
            principal,
            host.get(PRIVATE).unwrap(),
            session.map(str::to_owned),
            arguments,
            host.action_policy(),
        )
        .map(|_| ())
    };
    let refused = |principal: &Principal| {
        // Neither the session check nor the schema may answer first.
        for (session, arguments) in [
            (None, json!("input")),
            (None, json!(7)),
            (Some("no-such-session"), json!("input")),
        ] {
            assert_eq!(
                prepare(principal.clone(), session, arguments),
                Err(InvocationError::PermissionDenied),
                "{principal:?}"
            );
        }
    };
    let other = page(&ToolPackageIdentity::new("other"));
    // An edited, updated or overridden package keeps its id, not its identity.
    let replaced = page(&ToolPackageIdentity::new("meter"));
    let nobody = Principal::Tool(JobOwner::new());
    for outsider in [&other, &replaced, &nobody, &Principal::Broker] {
        refused(outsider);
    }
    assert!(host.cli_actions().is_empty());
    // The owner gets the ordinary errors.
    let own = page(&owner);
    assert_eq!(
        prepare(own.clone(), None, json!(7)),
        Err(InvocationError::InvalidArguments)
    );
    assert_eq!(
        prepare(own.clone(), Some("no-such-session"), json!("input")),
        Err(InvocationError::InvalidSession)
    );

    let invoked = |principal: Principal| -> ActionInvoke {
        let (sink, result) = sink();
        let action = host.get(PRIVATE).unwrap();
        host.prepare_action(
            principal,
            action,
            None,
            json!("input"),
            host.action_policy(),
        )
        .unwrap()
        .invoke(sink)
        .unwrap();
        let call = invoke_message(&events);
        let done = CborValue::Text("done".into());
        assert_eq!(
            reply(&host, 9711, call.invocation, done),
            vosu_status::VOSU_OK
        );
        assert!(matches!(
            result.recv_timeout(WAIT).unwrap(),
            TerminalOutcome::Succeeded(value) if value == json!("done")
        ));
        call
    };
    let call = invoked(own.clone());
    assert_eq!(call.action, PRIVATE);
    assert_eq!(
        (call.caller.kind, &*call.caller.id),
        (CallerKind::Tool, "meter")
    );

    // `page = false` keeps the page out and leaves the command line.
    make_private(&host, PRIVATE, PRIVATE, &owner, (false, true));
    refused(&own);
    assert_eq!(invoked(Principal::Broker).caller.kind, CallerKind::Cli);
    let listed: Vec<_> = host.cli_actions().iter().map(|a| a.id.clone()).collect();
    assert_eq!(listed, [PRIVATE]);

    // Shutdown does not answer an outsider differently either.
    let action = host.get(PRIVATE).unwrap();
    host.destroy_all(WAIT);
    let after = |principal| {
        host.prepare_action(
            principal,
            Arc::clone(&action),
            None,
            json!("input"),
            host.action_policy(),
        )
        .err()
    };
    assert_eq!(after(other), Some(InvocationError::PermissionDenied));
    assert_eq!(after(Principal::Broker), Some(InvocationError::Unavailable));
}
