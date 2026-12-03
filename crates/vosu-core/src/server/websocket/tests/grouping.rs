use super::*;

// These exercise real hub publications, including plan changes between passes.
#[tokio::test]
async fn identical_filter_plans_share_one_projection_per_generation() {
    let provider = EchoProvider::new();
    let hub = WebSocketHub::new(Schema::V2, provider.clone());
    let plan = || {
        vec![Filter::Nested {
            field: "play".into(),
            keys: vec![Filter::Field("0".into())],
        }]
    };
    let mut clients: Vec<_> = (0..100)
        .map(|_| {
            let (connection, receiver) = hub.connect();
            connection.set_filters(plan());
            (connection, receiver)
        })
        .collect();
    let runner = tokio::spawn({
        let hub = hub.clone();
        async move { bounded!(hub.run()) }
    });

    for (_, receiver) in &mut clients {
        assert_eq!(bounded!(echo_text(receiver)), echo(1, &plan()));
    }
    assert_eq!(provider.calls(), 1);

    // Client 0 keeps its write pending; sharing must not deliver to it.
    for (connection, _) in &clients[1..] {
        connection.write_completed();
    }
    provider.publish();
    hub.wake();
    for (_, receiver) in &mut clients[1..] {
        assert_eq!(bounded!(echo_text(receiver)), echo(2, &plan()));
    }
    assert!(clients[0].1.try_recv().is_none());
    assert_eq!(provider.calls(), 2);

    // Its own acknowledgement delivers the latest generation to it alone.
    clients[0].0.write_completed();
    assert_eq!(bounded!(echo_text(&mut clients[0].1)), echo(2, &plan()));
    for (_, receiver) in &mut clients[1..] {
        assert!(receiver.try_recv().is_none());
    }

    hub.shutdown();
    bounded!(runner).unwrap();
}

#[tokio::test]
async fn many_distinct_filter_plans_each_get_their_projection() {
    let provider = EchoProvider::new();
    let hub = WebSocketHub::new(Schema::V1, provider.clone());
    let count = 131;
    let plan = |index: usize| vec![Filter::Field(format!("u{index}"))];
    let mut clients: Vec<_> = (0..count)
        .map(|index| {
            let (connection, receiver) = hub.connect();
            connection.set_filters(plan(index));
            (connection, receiver)
        })
        .collect();
    let runner = tokio::spawn({
        let hub = hub.clone();
        async move { bounded!(hub.run()) }
    });

    for generation in [1, 2] {
        if generation == 2 {
            for (connection, _) in &clients {
                connection.write_completed();
            }
            provider.publish();
            hub.wake();
        }
        for (index, (_, receiver)) in clients.iter_mut().enumerate() {
            assert_eq!(
                bounded!(echo_text(receiver)),
                echo(generation, &plan(index))
            );
        }
        assert_eq!(provider.calls(), count * generation as usize);
    }

    hub.shutdown();
    bounded!(runner).unwrap();
}

/// Publishes `generation` (the first is delivered on start) to `clients`,
/// whose plans are `[Filter::Field(field)]`, and returns how many
/// projections that took.
async fn deliver_fields(
    provider: &EchoProvider,
    hub: &WebSocketHub,
    clients: &mut [(Connection, OutboundReceiver)],
    generation: u64,
    fields: &[&str],
) -> usize {
    let before = provider.calls();
    if generation > 1 {
        for (connection, _) in clients.iter() {
            connection.write_completed();
        }
        provider.publish();
        hub.wake();
    }
    for ((_, receiver), field) in clients.iter_mut().zip(fields) {
        let plan = [Filter::Field((*field).into())];
        assert_eq!(bounded!(echo_text(receiver)), echo(generation, &plan));
    }
    provider.calls() - before
}

#[tokio::test]
async fn plan_changes_and_departures_keep_one_projection_per_distinct_plan() {
    let provider = EchoProvider::new();
    let hub = WebSocketHub::new(Schema::V2, provider.clone());
    let plan = |field: &str| vec![Filter::Field(field.into())];
    let mut clients: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|field| {
            let (connection, receiver) = hub.connect();
            connection.set_filters(plan(field));
            (connection, receiver)
        })
        .collect();
    let runner = tokio::spawn({
        let hub = hub.clone();
        async move { bounded!(hub.run()) }
    });

    let fields = ["a", "b", "c"];
    assert_eq!(
        bounded!(deliver_fields(&provider, &hub, &mut clients, 1, &fields)),
        3
    );
    // Once b moves to c's plan, the two share one projection.
    clients[1].0.set_filters(plan("c"));
    let fields = ["a", "c", "c"];
    assert_eq!(
        bounded!(deliver_fields(&provider, &hub, &mut clients, 2, &fields)),
        2
    );
    // A newcomer joining a's plan shares it too.
    let (connection, receiver) = hub.connect();
    connection.set_filters(plan("a"));
    clients.push((connection, receiver));
    let fields = ["a", "c", "c", "a"];
    assert_eq!(
        bounded!(deliver_fields(&provider, &hub, &mut clients, 3, &fields)),
        2
    );
    // Departures leave every remaining client its own correct frame.
    let (departed, _) = clients.remove(1);
    departed.cleanup();
    drop(departed);
    let fields = ["a", "c", "a"];
    assert_eq!(
        bounded!(deliver_fields(&provider, &hub, &mut clients, 4, &fields)),
        2
    );

    hub.shutdown();
    bounded!(runner).unwrap();
}
