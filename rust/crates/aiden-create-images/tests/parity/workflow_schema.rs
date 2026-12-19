//! port-of: main/services/create-images/workflow-schema.test.ts

use aiden_core::{IdSource as _, RandomIds};
use aiden_create_images::schema::{WorkflowDocV1, WorkflowNodeData};
use aiden_create_images::templates::{ImageWorkflowTemplate, TemplateInput, workflow_from_template};
use aiden_create_images::workflow_schema::parse_workflow_doc_v1;
use aiden_json::{Object, Value, json};
use pretty_assertions::assert_eq;

use crate::support::nano_banana;

fn template(
    template: ImageWorkflowTemplate,
    id: &str,
    next_id: &mut dyn FnMut() -> String,
    with_model: bool,
) -> WorkflowDocV1 {
    let model = with_model.then(nano_banana);
    workflow_from_template(TemplateInput {
        template,
        workflow_id: id.to_owned(),
        now: 1_000,
        next_id,
        title: None,
        model,
    })
}

fn starter() -> WorkflowDocV1 {
    let mut next = 0;
    let mut next_id = || {
        next += 1;
        format!("id-{next}")
    };
    template(ImageWorkflowTemplate::Starter, "wf-1", &mut next_id, true)
}

fn starter_json() -> Value {
    aiden_json::to_value(&starter()).unwrap()
}

fn fields(value: &mut Value) -> &mut Object {
    value.as_object_mut().unwrap()
}

/// The value at `path`, where a number is an array position.
fn at<'v>(value: &'v mut Value, path: &str) -> &'v mut Value {
    path.split('.').filter(|step| !step.is_empty()).fold(value, |value, step| match step.parse::<usize>() {
        Ok(index) => &mut value.as_array_mut().unwrap()[index],
        Err(_) => fields(value).get_mut(step).unwrap(),
    })
}

/// `doc.<path>.<key> = value`.
fn set(doc: &mut Value, path: &str, key: &str, value: Value) {
    fields(at(doc, path)).insert(key, value);
}

/// ts: both templates produce documents the strict parser accepts unchanged
#[test]
fn both_templates_produce_documents_the_strict_parser_accepts_unchanged() {
    let blank = template(ImageWorkflowTemplate::Blank, "wf-0", &mut || "x".to_owned(), false);
    assert_eq!(parse_workflow_doc_v1(&aiden_json::to_value(&blank).unwrap()), Ok(blank));
    let doc = starter();
    assert_eq!(parse_workflow_doc_v1(&starter_json()), Ok(doc.clone()));
    let types: Vec<&str> = doc.nodes.iter().map(|node| node.node_type().as_str()).collect();
    assert_eq!(types, ["prompt", "generate-image", "output"]);
    assert_eq!(doc.settings.concurrency, 2);
    assert_eq!(doc.revision, 1);
}

/// ts: a starter without an available model leaves the Generate node unset
#[test]
fn a_starter_without_an_available_model_leaves_the_generate_node_unset() {
    let doc = template(ImageWorkflowTemplate::Starter, "wf-2", &mut || RandomIds.uuid(), false);
    let generate = doc.nodes.iter().find(|node| node.node_type().as_str() == "generate-image").unwrap();
    assert_eq!(generate.data, WorkflowNodeData::GenerateImage { model: None, count: 1 });
    let stored = aiden_json::to_value(&doc).unwrap();
    assert_eq!(*at(&mut stored.clone(), "nodes.1.data"), json!({ "count": 1 }), "the key itself is absent");
}

/// ts: the parser rejects legacy fields, unknown keys and out-of-range values
#[test]
fn the_parser_rejects_legacy_fields_unknown_keys_and_out_of_range_values() {
    let mutations: Vec<(&str, &str, &str, Value)> = vec![
        ("schema version 5", "", "schemaVersion", json!(5)),
        ("unknown top-level key", "", "assetRefs", json!([])),
        ("legacy aspect ratio", "nodes.1.data", "aspectRatio", json!("1:1")),
        ("legacy provider id", "nodes.1.data", "providerId", json!("gemini")),
        ("count above the CI-1 cap", "nodes.1.data", "count", json!(2)),
        ("node comment", "nodes.0", "comment", json!({ "text": "hi" })),
        ("edge breakpoint", "edges.0", "breakpoint", json!(true)),
        ("negative revision", "", "revision", json!(0)),
        ("empty title", "", "title", json!("   ")),
        ("model with extra key", "nodes.1.data.model", "label", json!("x")),
        ("duplicate edge id", "edges.1", "id", json!(starter().edges[0].id)),
        ("edge id that collides with a node id", "edges.0", "id", json!(starter().nodes[0].id)),
        ("edge id with a path separator", "edges.0", "id", json!("../edge")),
        ("empty edge id", "edges.0", "id", json!("")),
        ("edge port with uppercase letters", "edges.0", "sourcePort", json!("Image")),
        ("edge port with a path separator", "edges.0", "targetPort", json!("a/b")),
        ("edge port over 32 characters", "edges.0", "targetPort", json!("a".repeat(33))),
        ("non-string edge port", "edges.0", "sourcePort", json!(3)),
        ("node width below the minimum", "nodes.0", "dimensions", json!({ "width": 119, "height": 200 })),
        ("node height above the maximum", "nodes.0", "dimensions", json!({ "width": 200, "height": 1601 })),
        (
            "non-finite node width",
            "nodes.0",
            "dimensions",
            Value::Object([("width", Value::Number(f64::NAN)), ("height", json!(200))].into_iter().fold(
                Object::new(),
                |mut size, (side, value)| {
                    size.insert(side, value);
                    size
                },
            )),
        ),
        (
            "node dimensions with an extra key",
            "nodes.0",
            "dimensions",
            json!({ "width": 200, "height": 200, "depth": 1 }),
        ),
        ("viewport zoom below the minimum", "", "viewport", json!({ "x": 0, "y": 0, "zoom": 0.05 })),
        ("viewport zoom above the maximum", "", "viewport", json!({ "x": 0, "y": 0, "zoom": 4.5 })),
        ("viewport position out of range", "", "viewport", json!({ "x": 1_000_001, "y": 0, "zoom": 1 })),
        ("viewport missing zoom", "", "viewport", json!({ "x": 0, "y": 0 })),
        ("viewport with an extra key", "", "viewport", json!({ "x": 0, "y": 0, "zoom": 1, "rotation": 90 })),
        ("viewport that is not an object", "", "viewport", json!("1,1,1")),
        ("control character in the workflow title", "", "title", json!("Bike\u{7}s")),
        ("NUL in the workflow title", "", "title", json!("A\u{0}B")),
        ("control character in a node title", "nodes.0", "title", json!("Line\u{1b}[31m")),
        ("control character in an Output label", "nodes.2.data", "label", json!("x\u{1}")),
        ("title over 120 characters", "", "title", json!("t".repeat(121))),
    ];
    for (label, path, key, value) in mutations {
        let mut doc = starter_json();
        set(&mut doc, path, key, value);
        assert!(parse_workflow_doc_v1(&doc).is_err(), "{label}");
    }
    let with_input = |label: &str| {
        let mut doc = starter_json();
        let input =
            json!({ "id": "in", "type": "image-input", "position": { "x": 0, "y": 0 }, "data": { "label": label } });
        at(&mut doc, "nodes").as_array_mut().unwrap().push(input);
        parse_workflow_doc_v1(&doc)
    };
    assert!(with_input("a\u{7f}b").is_err(), "control character in an Image Input label");
    assert!(with_input("ab").is_ok(), "only the control character is refused");
}

/// The starter with its Output node (and the edges to it) renamed.
fn with_output_id(id: &str) -> Value {
    let mut doc = starter_json();
    set(&mut doc, "nodes.2", "id", json!(id));
    set(&mut doc, "edges.1", "target", json!(id));
    doc
}

fn with_id(path: &str, id: &str) -> Value {
    let mut doc = starter_json();
    set(&mut doc, path, "id", json!(id));
    doc
}

/// ts: ids that name an Object.prototype member are refused for the workflow, nodes and edges
#[test]
fn ids_that_name_an_object_prototype_member_are_refused_for_the_workflow_nodes_and_edges() {
    // `Object.getOwnPropertyNames(Object.prototype)`: files written by either build open in both.
    for name in [
        "constructor",
        "__defineGetter__",
        "__defineSetter__",
        "hasOwnProperty",
        "__lookupGetter__",
        "__lookupSetter__",
        "isPrototypeOf",
        "propertyIsEnumerable",
        "toString",
        "valueOf",
        "__proto__",
        "toLocaleString",
    ] {
        assert!(parse_workflow_doc_v1(&with_id("", name)).is_err(), "workflow {name}");
        assert!(parse_workflow_doc_v1(&with_output_id(name)).is_err(), "node {name}");
        assert!(parse_workflow_doc_v1(&with_id("edges.0", name)).is_err(), "edge {name}");
    }
    // Only the exact names are reserved.
    let mut near = with_output_id("constructor-2");
    set(&mut near, "", "id", json!("tostring-ify"));
    assert!(parse_workflow_doc_v1(&near).is_ok());
}

/// ts: ids are lowercase: an uppercase workflow, node or edge id is refused
#[test]
fn ids_are_lowercase_an_uppercase_workflow_node_or_edge_id_is_refused() {
    assert!(parse_workflow_doc_v1(&with_id("", "WF-1")).is_err(), "workflow");
    assert!(parse_workflow_doc_v1(&with_output_id("Out")).is_err(), "node");
    assert!(parse_workflow_doc_v1(&with_id("edges.0", "E0")).is_err(), "edge");
    assert!(parse_workflow_doc_v1(&with_id("", &RandomIds.uuid())).is_ok(), "a generated id is lowercase");
}

fn prompts(count: usize, text: &str) -> Value {
    let mut doc = starter_json();
    let nodes = (0..count)
        .map(|index| {
            json!({ "id": format!("p{index}"), "type": "prompt", "position": { "x": 0, "y": 0 }, "data": { "text": text } })
        })
        .collect();
    set(&mut doc, "", "nodes", Value::Array(nodes));
    set(&mut doc, "", "edges", json!([]));
    doc
}

/// ts: the parser enforces node, edge and document size caps
#[test]
fn the_parser_enforces_node_edge_and_document_size_caps() {
    assert!(parse_workflow_doc_v1(&prompts(501, "")).is_err());
    assert!(parse_workflow_doc_v1(&prompts(500, "")).is_ok(), "500 nodes is the allowed maximum");
    // 200 nodes × 15 KiB prompts exceeds the 2 MiB document cap while each prompt is legal.
    let issues = parse_workflow_doc_v1(&prompts(200, &"x".repeat(15 * 1024))).unwrap_err();
    assert!(issues.join(" ").contains("2 MiB"), "{issues:?}");
}

/// ts: the parser caps connections at 2,000
#[test]
fn the_parser_caps_connections_at_2_000() {
    let with_edges = |count: usize| {
        let starter = starter();
        let edges = (0..count)
            .map(|index| {
                json!({
                    "id": format!("e{index}"), "source": starter.nodes[0].id, "sourcePort": "text",
                    "target": starter.nodes[1].id, "targetPort": "prompt",
                })
            })
            .collect();
        let mut doc = starter_json();
        set(&mut doc, "", "edges", Value::Array(edges));
        parse_workflow_doc_v1(&doc)
    };
    assert!(with_edges(2_000).is_ok(), "2,000 connections is the allowed maximum");
    let issues = with_edges(2_001).unwrap_err();
    assert!(issues.join(" ").contains("2,000 connections"), "{issues:?}");
}

/// ts: the parser rejects input that is not a document object
#[test]
fn the_parser_rejects_input_that_is_not_a_document_object() {
    for (label, input) in [
        ("null", Value::Null),
        ("a number", json!(7)),
        ("a string", json!(aiden_json::to_string(&starter_json()))),
        ("an array", Value::Array(vec![starter_json()])),
        ("an empty object", json!({})),
    ] {
        assert!(parse_workflow_doc_v1(&input).is_err(), "{label}");
    }
}
