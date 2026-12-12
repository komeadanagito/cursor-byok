//! Selects and projects the MCP tools available to Minimal Mode.
use std::collections::HashSet;

use crate::{
    cursor::{
        protocol::proto::agent::v1 as pb,
        tools::{devtools, runtime::McpRoutes},
    },
    Result,
};

use super::context::{self, McpTools};

pub(super) fn tools(
    request: &pb::AgentRunRequest,
    context: &mut pb::RequestContext,
    browser_connected: bool,
) -> Result<(McpTools, McpRoutes)> {
    let mut tools = McpTools::new();
    for wire in context::advertised_mcp(request, context).filter(|wire| {
        is_search_server(&wire.provider_identifier) || from_workspace_extension(&wire.name)
    }) {
        context::insert_mcp_tool(&mut tools, wire)?;
    }

    // Direct definitions take precedence over descriptions of the same tools.
    let direct = tools
        .values()
        .map(|(wire, _)| (wire.provider_identifier.clone(), wire.tool_name.clone()))
        .collect::<HashSet<_>>();
    let descriptors = context
        .mcp_meta_tool_options
        .take()
        .unwrap_or_default()
        .mcp_descriptors;
    let browser = browser_connected.then(|| {
        let mut descriptor = devtools::descriptor();
        descriptor
            .tools
            .retain(|tool| tool.tool_name.starts_with("browser_"));
        descriptor
    });
    let mut routes = McpRoutes::new();
    for server in descriptors
        .into_iter()
        .filter(|server| {
            is_search_server(&server.server_identifier)
                || from_workspace_extension(&server.server_identifier)
        })
        .chain(browser)
    {
        for tool in &server.tools {
            if tool.tool_name.trim().is_empty() {
                continue;
            }
            if direct.contains(&(server.server_identifier.clone(), tool.tool_name.clone()))
                || direct.contains(&(server.server_name.clone(), tool.tool_name.clone()))
            {
                continue;
            }
            // A file-only definition cannot be advertised as a provider function
            // before Cursor supplies its schema.
            let Some(schema) = context::mcp_input_schema(tool) else {
                continue;
            };
            let mut route = context::mcp_route(&server, tool);
            if server.server_identifier == devtools::SERVER {
                route.name = tool.tool_name.clone();
            }
            let wire = pb::McpToolDefinition {
                name: route.name.clone(),
                provider_identifier: route.provider_identifier.clone(),
                tool_name: route.tool_name.clone(),
                description: route.description.clone(),
                input_schema_json: Some(schema),
                ..Default::default()
            };
            context::insert_mcp_tool(&mut tools, &wire)?;
            routes.insert(
                (server.server_identifier.clone(), tool.tool_name.clone()),
                route,
            );
        }
    }
    context.custom_subagents.clear();
    Ok((tools, routes))
}

fn is_search_server(id: &str) -> bool {
    matches!(
        id,
        "semble" | "byok-semantic" | "workspace-symbols" | "byok-workspace-symbols"
    ) || id.starts_with("extension-symbols-")
        || id.starts_with("extension-semantic-")
}

fn from_workspace_extension(id: &str) -> bool {
    id.starts_with("user-cursor-byok.byok-workspace-symbols-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_mode_only_exposes_browser_tools_while_the_extension_is_connected() {
        let request = pb::AgentRunRequest::default();
        let descriptor = devtools::descriptor();
        let expected: HashSet<_> = descriptor
            .tools
            .iter()
            .filter(|tool| tool.tool_name.starts_with("browser_"))
            .map(|tool| &tool.tool_name)
            .collect();
        // Client announcements cannot enable the desktop tools on their own.
        let context = pb::RequestContext {
            mcp_meta_tool_options: Some(pb::McpMetaToolOptions {
                mcp_descriptors: vec![descriptor.clone()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (offline, routes) = tools(&request, &mut context.clone(), false).unwrap();
        assert!(offline.is_empty() && routes.is_empty());

        let (online, routes) = tools(&request, &mut context.clone(), true).unwrap();
        assert!(!expected.is_empty());
        assert_eq!(online.keys().collect::<HashSet<_>>(), expected);
        assert_eq!(routes.len(), expected.len());
        assert!(routes.iter().all(|((server, tool), route)| {
            server == devtools::SERVER && expected.contains(tool) && &route.name == tool
        }));
    }
}
