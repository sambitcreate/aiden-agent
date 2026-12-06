//! port-of: main/services/mcp-tool-identity.test.ts

use aiden_mcp::identity::{
    McpAgentTool, McpAgentToolIdentity, McpToolNamingServer, assert_unique_mcp_agent_tool_names,
    has_mcp_agent_tool_name_shape, is_codemode_identifier, mark_mcp_agent_tool, mcp_agent_tool_identity,
    mcp_agent_tool_name, mcp_agent_tool_names, mcp_scoped_agent_tool_name,
};
use regex::Regex;

fn github() -> McpToolNamingServer {
    McpToolNamingServer::new("srv-github", "GitHub")
}

fn linear() -> McpToolNamingServer {
    McpToolNamingServer::new("srv-linear", "Linear")
}

fn inventory(tools: &[&str]) -> Vec<String> {
    tools.iter().map(|tool| (*tool).to_owned()).collect()
}

/// ts: plain names are <server>__<tool> and already valid codemode identifiers
#[test]
fn plain_names_are_server_tool_and_already_valid_codemode_identifiers() {
    let names = mcp_agent_tool_names(
        &github(),
        &[github(), linear()],
        &inventory(&["create_issue", "list-repos", "search.code"]),
    );
    assert_eq!(names.get("create_issue").unwrap(), "github__create_issue");
    assert_eq!(names.get("list-repos").unwrap(), "github__list_repos");
    assert_eq!(names.get("search.code").unwrap(), "github__search_code");
    for name in names.values() {
        assert_eq!(is_codemode_identifier(name), true, "{name}");
    }
    // A server name starting with a digit still yields a script identifier.
    let digits =
        mcp_agent_tool_name(&McpToolNamingServer::new("x", "1Password"), "get item", &[], &inventory(&["get item"]));
    assert_eq!(digits, "mcp_1password__get_item");
    assert_eq!(is_codemode_identifier(&digits), true);
}

/// ts: tools that sanitize to one name all get stable suffixes, whatever the inventory order
#[test]
fn tools_that_sanitize_to_one_name_all_get_stable_suffixes_whatever_the_inventory_order() {
    let forward = mcp_agent_tool_names(&github(), &[github()], &inventory(&["a-b", "a_b", "a.b", "other"]));
    let reverse = mcp_agent_tool_names(&github(), &[github()], &inventory(&["other", "a.b", "a_b", "a-b"]));
    let mut forward_sorted: Vec<_> = forward.iter().collect();
    let mut reverse_sorted: Vec<_> = reverse.iter().collect();
    forward_sorted.sort();
    reverse_sorted.sort();
    assert_eq!(forward_sorted, reverse_sorted);
    let collided: Vec<_> = ["a-b", "a_b", "a.b"].iter().map(|tool| forward.get(*tool).unwrap().clone()).collect();
    let unique: std::collections::BTreeSet<_> = collided.iter().collect();
    assert_eq!(unique.len(), 3);
    let shape = Regex::new(r"^github__a_b_[0-9a-f]{8}$").unwrap();
    for name in &collided {
        assert!(shape.is_match(name), "{name}");
    }
    assert_eq!(forward.get("other").unwrap(), "github__other");
}

/// ts: an unrelated tool joining the inventory never renames existing tools
#[test]
fn an_unrelated_tool_joining_the_inventory_never_renames_existing_tools() {
    let before = mcp_agent_tool_names(&github(), &[github()], &inventory(&["create_issue", "a-b"]));
    let after = mcp_agent_tool_names(&github(), &[github()], &inventory(&["create_issue", "a-b", "late_tool"]));
    assert_eq!(after.get("create_issue"), before.get("create_issue"));
    assert_eq!(after.get("a-b"), before.get("a-b"));
}

/// ts: long names are cut to 64 characters with a suffix bound to the exact raw tool
#[test]
fn long_names_are_cut_to_64_characters_with_a_suffix_bound_to_the_exact_raw_tool() {
    let first = "y".repeat(100);
    let second = format!("{}z", "y".repeat(99));
    let long = McpToolNamingServer::new("long", "x".repeat(200));
    let names = mcp_agent_tool_names(&long, &[], &[first.clone(), second.clone()]);
    for name in names.values() {
        assert!(name.chars().count() <= 64, "{name}");
        assert_eq!(is_codemode_identifier(name), true, "{name}");
    }
    assert_ne!(names.get(&first), names.get(&second));
    let alone = mcp_agent_tool_names(&long, &[], std::slice::from_ref(&first));
    assert_eq!(alone.get(&first), names.get(&first));
}

/// ts: servers whose prefixes collide are each disambiguated by their own id
#[test]
fn servers_whose_prefixes_collide_are_each_disambiguated_by_their_own_id() {
    let work = McpToolNamingServer::new("github-work", "GitHub");
    let personal = McpToolNamingServer::new("github-personal", "github");
    let configured = vec![work.clone(), personal.clone(), linear()];
    let work_name = mcp_agent_tool_name(&work, "create_issue", &configured, &inventory(&["create_issue"]));
    let personal_name = mcp_agent_tool_name(&personal, "create_issue", &configured, &inventory(&["create_issue"]));
    assert_ne!(work_name, personal_name);
    let shape = Regex::new(r"^github_[0-9a-f]{6}__create_issue$").unwrap();
    assert!(shape.is_match(&work_name), "{work_name}");
    assert_eq!(
        mcp_agent_tool_name(
            &work,
            "create_issue",
            &[linear(), personal.clone(), work.clone()],
            &inventory(&["create_issue"])
        ),
        work_name
    );
    assert_eq!(mcp_agent_tool_name(&linear(), "x", &configured, &inventory(&["x"])), "linear__x");
}

/// ts: a separator inside a server name cannot alias another server's tool
#[test]
fn a_separator_inside_a_server_name_cannot_alias_another_servers_tool() {
    let nested = McpToolNamingServer::new("one", "a__b");
    let plain = McpToolNamingServer::new("two", "a");
    let configured = vec![nested.clone(), plain.clone()];
    assert_ne!(
        mcp_agent_tool_name(&nested, "c", &configured, &inventory(&["c"])),
        mcp_agent_tool_name(&plain, "b__c", &configured, &inventory(&["b__c"]))
    );
}

/// ts: scoped (subagent) names need no inventory and never collide across approved subsets
#[test]
fn scoped_subagent_names_need_no_inventory_and_never_collide_across_approved_subsets() {
    let server = McpToolNamingServer::new("docs", "docs");
    assert_eq!(mcp_scoped_agent_tool_name(&server, "publish", &[]), "docs__publish");
    let hyphen = mcp_scoped_agent_tool_name(&server, "a-b", &[]);
    let underscore = mcp_scoped_agent_tool_name(&server, "a_b", &[]);
    assert_eq!(underscore, "docs__a_b");
    let shape = Regex::new(r"^docs__a_b_[0-9a-f]{8}$").unwrap();
    assert!(shape.is_match(&hyphen), "{hyphen}");
    let tools = [
        McpAgentTool { name: hyphen, ..McpAgentTool::default() },
        McpAgentTool { name: underscore, ..McpAgentTool::default() },
    ];
    assert!(assert_unique_mcp_agent_tool_names(tools.iter()).is_ok());
}

/// ts: built tools carry their real MCP identity through object copies
#[test]
fn built_tools_carry_their_real_mcp_identity_through_object_copies() {
    let tool = mark_mcp_agent_tool(
        McpAgentTool { name: "github__create_issue".to_owned(), ..McpAgentTool::default() },
        McpAgentToolIdentity { server_id: github().id, tool_name: "create_issue".to_owned() },
    );
    let copied = tool.clone();
    assert_eq!(
        mcp_agent_tool_identity(&copied),
        Some(&McpAgentToolIdentity { server_id: "srv-github".to_owned(), tool_name: "create_issue".to_owned() })
    );
    assert_eq!(mcp_agent_tool_identity(&McpAgentTool { name: "a__b".to_owned(), ..McpAgentTool::default() }), None);
    let error = assert_unique_mcp_agent_tool_names([&tool, &copied]).unwrap_err();
    assert!(error.to_lowercase().contains("identity collision"), "{error}");
}

/// ts: every name a connection's tool can get keeps the MCP shape without the server list
#[test]
fn every_name_a_connections_tool_can_get_keeps_the_mcp_shape_without_the_server_list() {
    let odd = vec![
        github(),
        McpToolNamingServer::new("srv-empty", "   "),
        McpToolNamingServer::new("srv-digits", "123 Tools"),
        McpToolNamingServer::new("srv-underscores", "__weird__name__"),
        McpToolNamingServer::new("srv-long", "a".repeat(80)),
    ];
    for server in &odd {
        for tool in ["", "x", "create-issue", "Create Issue", &"b".repeat(90), "__"] {
            let names = [
                mcp_agent_tool_name(server, tool, &odd, &inventory(&["create_issue", tool])),
                mcp_scoped_agent_tool_name(server, tool, &odd),
            ];
            for name in names {
                assert_eq!(has_mcp_agent_tool_name_shape(&name), true, "{} / {tool} -> {name}", server.name);
            }
        }
    }
    for built_in in ["read_file", "web_fetch", "browser_snapshot", "subagent", "bot_memory"] {
        assert_eq!(has_mcp_agent_tool_name_shape(built_in), false, "{built_in}");
    }
}
