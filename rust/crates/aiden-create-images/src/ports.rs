//! Port of `renderer/shared/images/ports.ts`: node ports, graph validation and run order.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::schema::{
    IMAGE_WORKFLOW_LIMITS, ImageNodeType, WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData,
};

/// `ImagePortKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImagePortKind {
    /// Prompt text.
    Text,
    /// One image.
    Image,
    /// Any number of images.
    Images,
}

/// `ImagePortDefinition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImagePortDefinition {
    /// Port id, as edges name it.
    pub id: &'static str,
    /// What flows through it.
    pub kind: ImagePortKind,
    /// Its name on the node.
    pub label: &'static str,
    /// A run needs a connection here.
    pub required: bool,
    /// Most connections it takes.
    pub max_connections: Option<usize>,
}

/// Where a node's work happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageNodeLane {
    /// Resolved inline.
    Local,
    /// Sends one paid request.
    Provider,
}

/// `ImageNodeDefinition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageNodeDefinition {
    /// The node type.
    pub node_type: ImageNodeType,
    /// Its display name.
    pub title: &'static str,
    /// Where its work happens.
    pub lane: ImageNodeLane,
    /// Input ports.
    pub inputs: &'static [ImagePortDefinition],
    /// Output ports.
    pub outputs: &'static [ImagePortDefinition],
}

const fn port(id: &'static str, kind: ImagePortKind, label: &'static str) -> ImagePortDefinition {
    ImagePortDefinition { id, kind, label, required: false, max_connections: None }
}

/// `IMAGE_NODE_DEFINITIONS`.
pub static IMAGE_NODE_DEFINITIONS: [ImageNodeDefinition; 4] = [
    ImageNodeDefinition {
        node_type: ImageNodeType::Prompt,
        title: "Prompt",
        lane: ImageNodeLane::Local,
        inputs: &[],
        outputs: &[port("text", ImagePortKind::Text, "Prompt")],
    },
    ImageNodeDefinition {
        node_type: ImageNodeType::ImageInput,
        title: "Image Input",
        lane: ImageNodeLane::Local,
        inputs: &[],
        outputs: &[port("image", ImagePortKind::Image, "Image")],
    },
    ImageNodeDefinition {
        node_type: ImageNodeType::GenerateImage,
        title: "Generate Image",
        lane: ImageNodeLane::Provider,
        inputs: &[
            ImagePortDefinition {
                required: true,
                max_connections: Some(1),
                ..port("prompt", ImagePortKind::Text, "Prompt")
            },
            ImagePortDefinition {
                max_connections: Some(IMAGE_WORKFLOW_LIMITS.max_references),
                ..port("references", ImagePortKind::Images, "References")
            },
        ],
        outputs: &[port("images", ImagePortKind::Images, "Images")],
    },
    ImageNodeDefinition {
        node_type: ImageNodeType::Output,
        title: "Output",
        lane: ImageNodeLane::Local,
        inputs: &[ImagePortDefinition {
            required: true,
            max_connections: Some(1),
            ..port("images", ImagePortKind::Images, "Images")
        }],
        outputs: &[],
    },
];

/// `IMAGE_NODE_DEFINITIONS[type]`; its `inputs` and `outputs` are `imageNodePorts`.
pub fn image_node_definition(node_type: ImageNodeType) -> &'static ImageNodeDefinition {
    match node_type {
        ImageNodeType::Prompt => &IMAGE_NODE_DEFINITIONS[0],
        ImageNodeType::ImageInput => &IMAGE_NODE_DEFINITIONS[1],
        ImageNodeType::GenerateImage => &IMAGE_NODE_DEFINITIONS[2],
        ImageNodeType::Output => &IMAGE_NODE_DEFINITIONS[3],
    }
}

/// `imageNodePorts`: the definition carrying both port lists.
pub fn image_node_ports(node_type: ImageNodeType) -> &'static ImageNodeDefinition {
    image_node_definition(node_type)
}

/// `isImagePortCompatible`.
pub fn is_image_port_compatible(source: ImagePortKind, target: ImagePortKind) -> bool {
    source == target || (source == ImagePortKind::Image && target == ImagePortKind::Images)
}

/// `WorkflowGraphIssueCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkflowGraphIssueCode {
    /// An end names no node.
    UnknownNode,
    /// An end names no port.
    UnknownPort,
    /// An end names a port of the other direction.
    InvalidDirection,
    /// The kinds do not match.
    IncompatiblePort,
    /// The same connection twice.
    DuplicateConnection,
    /// Too many connections into one port.
    ConnectionLimit,
    /// A node connected to itself.
    SelfLoop,
    /// A cycle.
    Cycle,
    /// A required input has no connection.
    MissingRequiredInput,
    /// An Image Input has no image.
    MissingAsset,
    /// A Prompt is blank.
    MissingPrompt,
    /// A Generate node has no model.
    MissingModel,
}

impl WorkflowGraphIssueCode {
    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownNode => "unknown_node",
            Self::UnknownPort => "unknown_port",
            Self::InvalidDirection => "invalid_direction",
            Self::IncompatiblePort => "incompatible_port",
            Self::DuplicateConnection => "duplicate_connection",
            Self::ConnectionLimit => "connection_limit",
            Self::SelfLoop => "self_loop",
            Self::Cycle => "cycle",
            Self::MissingRequiredInput => "missing_required_input",
            Self::MissingAsset => "missing_asset",
            Self::MissingPrompt => "missing_prompt",
            Self::MissingModel => "missing_model",
        }
    }
}

/// `WorkflowGraphIssue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowGraphIssue {
    /// The problem.
    pub code: WorkflowGraphIssueCode,
    /// User-facing text.
    pub message: String,
    /// The node it is about.
    pub node_id: Option<String>,
    /// The connection it is about.
    pub edge_id: Option<String>,
    /// The port it is about.
    pub port_id: Option<String>,
}

impl WorkflowGraphIssue {
    fn new(code: WorkflowGraphIssueCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), node_id: None, edge_id: None, port_id: None }
    }

    fn node(mut self, id: &str) -> Self {
        self.node_id = Some(id.to_owned());
        self
    }

    fn edge(mut self, id: &str) -> Self {
        self.edge_id = Some(id.to_owned());
        self
    }

    fn port(mut self, id: &str) -> Self {
        self.port_id = Some(id.to_owned());
        self
    }
}

fn find(ports: &'static [ImagePortDefinition], id: &str) -> Option<&'static ImagePortDefinition> {
    ports.iter().find(|port| port.id == id)
}

fn structurally_valid_edges<'a>(
    document: &'a WorkflowDocV1,
    issues: &mut Vec<WorkflowGraphIssue>,
) -> Vec<&'a WorkflowEdge> {
    use WorkflowGraphIssueCode as Code;
    let nodes: HashMap<&str, &WorkflowNode> = document.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let mut seen = HashSet::new();
    let mut incoming: HashMap<(&str, &str), usize> = HashMap::new();
    let mut valid = Vec::new();
    for edge in &document.edges {
        let (Some(source), Some(target)) = (nodes.get(edge.source.as_str()), nodes.get(edge.target.as_str())) else {
            issues.push(
                WorkflowGraphIssue::new(Code::UnknownNode, "This connection points at a node that no longer exists.")
                    .edge(&edge.id),
            );
            continue;
        };
        if source.id == target.id {
            issues.push(
                WorkflowGraphIssue::new(Code::SelfLoop, "A node cannot connect to itself.")
                    .edge(&edge.id)
                    .node(&source.id),
            );
            continue;
        }
        let source_ports = image_node_definition(source.node_type());
        let Some(source_port) = find(source_ports.outputs, &edge.source_port) else {
            let issue = if find(source_ports.inputs, &edge.source_port).is_some() {
                WorkflowGraphIssue::new(Code::InvalidDirection, "Connections start from an output port.")
            } else {
                WorkflowGraphIssue::new(Code::UnknownPort, "That output port does not exist.")
            };
            issues.push(issue.edge(&edge.id).node(&source.id).port(&edge.source_port));
            continue;
        };
        let target_ports = image_node_definition(target.node_type());
        let Some(target_port) = find(target_ports.inputs, &edge.target_port) else {
            let issue = if find(target_ports.outputs, &edge.target_port).is_some() {
                WorkflowGraphIssue::new(Code::InvalidDirection, "Connections end at an input port.")
            } else {
                WorkflowGraphIssue::new(Code::UnknownPort, "That input port does not exist.")
            };
            issues.push(issue.edge(&edge.id).node(&target.id).port(&edge.target_port));
            continue;
        };
        if !is_image_port_compatible(source_port.kind, target_port.kind) {
            let message = format!("{} cannot connect to {}.", source_port.label, target_port.label);
            issues.push(WorkflowGraphIssue::new(Code::IncompatiblePort, message).edge(&edge.id));
            continue;
        }
        if !seen.insert((&edge.source, &edge.source_port, &edge.target, &edge.target_port)) {
            issues.push(
                WorkflowGraphIssue::new(Code::DuplicateConnection, "This connection already exists.").edge(&edge.id),
            );
            continue;
        }
        let count = incoming.entry((&target.id, target_port.id)).or_default();
        *count += 1;
        if let Some(max) = target_port.max_connections.filter(|max| *count > *max) {
            let message =
                format!("{} accepts at most {max} connection{}.", target_port.label, if max == 1 { "" } else { "s" });
            issues.push(
                WorkflowGraphIssue::new(Code::ConnectionLimit, message)
                    .edge(&edge.id)
                    .node(&target.id)
                    .port(target_port.id),
            );
            continue;
        }
        valid.push(edge);
    }
    valid
}

/// Kahn's algorithm. Ready nodes leave in document order, so plans are deterministic. Returns the
/// order and the positions of the nodes left in a cycle.
fn kahn(document: &WorkflowDocV1, edges: &[&WorkflowEdge]) -> (Vec<usize>, Vec<usize>) {
    let index: HashMap<&str, usize> =
        document.nodes.iter().enumerate().map(|(position, node)| (node.id.as_str(), position)).collect();
    let mut indegree = vec![0_usize; document.nodes.len()];
    let mut outgoing = vec![Vec::new(); document.nodes.len()];
    for edge in edges {
        if let (Some(source), Some(target)) = (index.get(edge.source.as_str()), index.get(edge.target.as_str())) {
            indegree[*target] += 1;
            outgoing[*source].push(*target);
        }
    }
    let mut ready: BTreeSet<usize> =
        indegree.iter().enumerate().filter(|(_, degree)| **degree == 0).map(|(position, _)| position).collect();
    let mut order = Vec::new();
    while let Some(current) = ready.pop_first() {
        order.push(current);
        for target in &outgoing[current] {
            indegree[*target] -= 1;
            if indegree[*target] == 0 {
                ready.insert(*target);
            }
        }
    }
    let remaining =
        indegree.iter().enumerate().filter(|(_, degree)| **degree > 0).map(|(position, _)| position).collect();
    (order, remaining)
}

fn cycle_issues(document: &WorkflowDocV1, remaining: &[usize]) -> Vec<WorkflowGraphIssue> {
    remaining
        .iter()
        .map(|position| {
            WorkflowGraphIssue::new(WorkflowGraphIssueCode::Cycle, "Cycles are not supported in image workflows.")
                .node(&document.nodes[*position].id)
        })
        .collect()
}

/// `topologicalWorkflowOrder`: node ids in run order, or every structural issue.
pub fn topological_workflow_order(document: &WorkflowDocV1) -> Result<Vec<String>, Vec<WorkflowGraphIssue>> {
    let mut issues = Vec::new();
    let edges = structurally_valid_edges(document, &mut issues);
    let (order, remaining) = kahn(document, &edges);
    issues.extend(cycle_issues(document, &remaining));
    if issues.is_empty() {
        Ok(order.into_iter().map(|position| document.nodes[position].id.clone()).collect())
    } else {
        Err(issues)
    }
}

/// The options of `validateWorkflowGraph`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkflowGraphOptions {
    /// Also check what a run needs.
    pub for_run: bool,
    /// Limits the run checks to these nodes.
    pub node_ids: Option<HashSet<String>>,
}

/// `validateWorkflowGraph`.
pub fn validate_workflow_graph(document: &WorkflowDocV1, options: &WorkflowGraphOptions) -> Vec<WorkflowGraphIssue> {
    use WorkflowGraphIssueCode as Code;
    let mut issues = Vec::new();
    let edges = structurally_valid_edges(document, &mut issues);
    issues.extend(cycle_issues(document, &kahn(document, &edges).1));
    if !options.for_run {
        return issues;
    }
    let incoming: HashSet<(&str, &str)> =
        edges.iter().map(|edge| (edge.target.as_str(), edge.target_port.as_str())).collect();
    for node in &document.nodes {
        if options.node_ids.as_ref().is_some_and(|ids| !ids.contains(&node.id)) {
            continue;
        }
        let definition = image_node_definition(node.node_type());
        for input in definition.inputs {
            if input.required && !incoming.contains(&(node.id.as_str(), input.id)) {
                let message = format!("{} needs a {} connection.", definition.title, input.label);
                issues.push(WorkflowGraphIssue::new(Code::MissingRequiredInput, message).node(&node.id).port(input.id));
            }
        }
        let missing = match &node.data {
            WorkflowNodeData::Prompt { text } if text.trim().is_empty() => {
                Some((Code::MissingPrompt, "Write a prompt before running."))
            }
            WorkflowNodeData::ImageInput { asset_id: None, .. } => {
                Some((Code::MissingAsset, "Choose an image before running."))
            }
            WorkflowNodeData::GenerateImage { model: None, .. } => Some((Code::MissingModel, "Choose an image model.")),
            _ => None,
        };
        if let Some((code, message)) = missing {
            issues.push(WorkflowGraphIssue::new(code, message).node(&node.id));
        }
    }
    issues
}
