//! port-of: main/services/mcp-dependents.test.ts

use std::collections::BTreeMap;

use aiden_mcp::dependents::{
    BotConnection, BotConnectorBinding, McpDependent, ScheduledTaskScope, bots_granting_mcp_server,
    scheduled_tasks_using_mcp_server,
};

/// ts: schedules depend on a server through exact ids or main-owned bindings, not by name
#[test]
fn schedules_depend_on_a_server_through_exact_ids_or_main_owned_bindings_not_by_name() {
    let tasks = vec![
        ScheduledTaskScope {
            id: "t1".to_owned(),
            name: "Morning digest".to_owned(),
            mcp_server_ids: Some(vec!["linear".to_owned(), "notion".to_owned()]),
            mcp_server_bindings: None,
        },
        ScheduledTaskScope {
            id: "t2".to_owned(),
            name: "Bound".to_owned(),
            mcp_server_ids: None,
            mcp_server_bindings: Some(vec!["linear".to_owned()]),
        },
        ScheduledTaskScope {
            id: "t3".to_owned(),
            name: "Unrelated".to_owned(),
            mcp_server_ids: Some(vec!["notion".to_owned()]),
            mcp_server_bindings: None,
        },
        // Legacy tasks without a scope inherit every enabled server; they name none.
        ScheduledTaskScope { id: "t4".to_owned(), name: "Legacy".to_owned(), ..ScheduledTaskScope::default() },
    ];
    assert_eq!(
        scheduled_tasks_using_mcp_server("linear", &tasks),
        vec![
            McpDependent { id: "t1".to_owned(), name: "Morning digest".to_owned() },
            McpDependent { id: "t2".to_owned(), name: "Bound".to_owned() },
        ]
    );
    assert_eq!(scheduled_tasks_using_mcp_server("missing", &tasks), Vec::<McpDependent>::new());
}

/// ts: only Bots whose Custom binding includes one of the server's connections depend on it
#[tokio::test]
async fn only_bots_whose_custom_binding_includes_one_of_the_servers_connections_depend_on_it() {
    let mut bindings: BTreeMap<String, Option<BotConnectorBinding>> = BTreeMap::new();
    bindings.insert(
        "custom".to_owned(),
        Some(BotConnectorBinding {
            connections: vec![
                BotConnection { source_id: "linear".to_owned() },
                BotConnection { source_id: "gmail".to_owned() },
            ],
        }),
    );
    bindings.insert(
        "other".to_owned(),
        Some(BotConnectorBinding { connections: vec![BotConnection { source_id: "gmail".to_owned() }] }),
    );
    bindings.insert("full".to_owned(), None);
    let bots = vec![
        McpDependent { id: "custom".to_owned(), name: "Planner".to_owned() },
        McpDependent { id: "other".to_owned(), name: "Mailer".to_owned() },
        McpDependent { id: "full".to_owned(), name: "Everything".to_owned() },
    ];
    let dependents = bots_granting_mcp_server("linear", &bots, |id| {
        let binding = bindings.get(&id).cloned().flatten();
        async move { binding }
    })
    .await;
    assert_eq!(dependents, vec![McpDependent { id: "custom".to_owned(), name: "Planner".to_owned() }]);
}
