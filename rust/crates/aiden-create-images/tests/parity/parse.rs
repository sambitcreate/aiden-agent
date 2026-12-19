//! port-of: main/handlers/create-images/parse.test.ts
//!
//! JSON has no inherited keys, maps, dates or sparse arrays, so those refusals cannot be written here.

use std::fmt::Debug;

use aiden_create_images::ipc_types::{
    CreateWorkflowRequest, GalleryRequest, GetRunRequest, ImageActionRequest, ImportImageRequest,
    MutateWorkflowRequest, SAVE_ALL_MAX_IMAGES,
};
use aiden_create_images::parse::{
    InvalidRequest, parse_consent_request, parse_create_request, parse_empty_request, parse_gallery_request,
    parse_get_run_request, parse_image_action_request, parse_import_request, parse_list_runs_request,
    parse_mutate_request, parse_prepare_request, parse_run_request, parse_save_request, parse_workflow_request,
};
use aiden_create_images::templates::ImageWorkflowTemplate;
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

const ID: &str = "3f2b8c1e-9d4a-4b6f-8e2c-1a7d5b9c0e4f";

#[track_caller]
fn refuses<T: Debug>(parse: impl Fn(&Value) -> Result<T, InvalidRequest>, cases: impl IntoIterator<Item = Value>) {
    for value in cases {
        let refused = parse(&value).expect_err(&aiden_json::to_string(&value));
        assert_eq!(refused.to_string(), "Invalid Create Images request.");
    }
}

fn each(values: &[Value], request: impl Fn(&Value) -> Value) -> Vec<Value> {
    values.iter().map(request).collect()
}

/// ts: ids refuse Object.prototype names, blanks and whitespace, and accept generated ids
#[test]
fn ids_refuse_prototype_names_and_blanks_and_accept_generated_ids() {
    // `Object.getOwnPropertyNames(Object.prototype)`.
    let reserved = [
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
    ]
    .map(|name| json!(name));
    // Uppercase is refused: on a case-insensitive volume it would name the same file as the lowercase id.
    let upper = ID.to_uppercase();
    let more = [
        json!(""),
        json!(" "),
        json!(" \t "),
        json!(format!(" {ID}")),
        json!("../wf"),
        json!("a".repeat(129)),
        json!(7),
        json!(upper),
    ];
    for ids in [reserved.as_slice(), more.as_slice()] {
        refuses(parse_workflow_request, each(ids, |id| json!({ "workflowId": id })));
    }
    refuses(parse_run_request, [json!({ "runId": upper })]);
    refuses(parse_run_request, each(&reserved, |id| json!({ "runId": id })));
    refuses(
        parse_prepare_request,
        each(
            &reserved,
            |id| json!({ "workflowId": ID, "revision": 1, "scope": { "kind": "node-only", "nodeId": id } }),
        ),
    );
    for id in [ID, "constructor-2"] {
        assert_eq!(parse_workflow_request(&json!({ "workflowId": id })).unwrap(), id);
    }
}

/// ts: requests must be plain objects that own exactly their keys
#[test]
fn requests_must_be_objects_with_exactly_their_keys() {
    refuses(
        parse_workflow_request,
        [json!([ID]), Value::Null, json!(ID), json!({}), json!({ "workflowId": ID, "extra": 1 })],
    );
    refuses(
        |value| parse_empty_request(Some(value)),
        [json!([]), Value::Null, json!("1970-01-01T00:00:00.000Z"), json!({ "stray": 1 })],
    );
    parse_empty_request(None).unwrap();
    parse_empty_request(Some(&json!({}))).unwrap();
}

/// ts: revisions, limits and consent ids are bounded
#[test]
fn revisions_limits_and_consent_ids_are_bounded() {
    let save = |revision: &Value| json!({ "workflowId": ID, "baseRevision": revision, "document": {} });
    let unsafe_integer = 9_007_199_254_740_992_i64;
    refuses(
        parse_save_request,
        each(&[json!(0), json!(-1), json!(1.5), json!("1"), Value::Null, json!(unsafe_integer)], save),
    );
    assert_eq!(parse_save_request(&save(&json!(1))).unwrap().base_revision, 1);
    let list = |limit: &Value| json!({ "workflowId": ID, "limit": limit });
    refuses(parse_list_runs_request, each(&[json!(0), json!(51), json!(1.5), Value::Null, json!("5")], list));
    assert_eq!([1, 50].map(|limit| parse_list_runs_request(&list(&json!(limit))).unwrap().limit), [1, 50]);
    let consent = |id: &Value| json!({ "consentId": id });
    refuses(
        parse_consent_request,
        each(
            &[json!("a".repeat(15)), json!("a".repeat(65)), json!(format!("{}!", "a".repeat(20))), json!(16)],
            consent,
        ),
    );
    for id in ["a".repeat(16), "b".repeat(64)] {
        assert_eq!(parse_consent_request(&consent(&json!(id))).unwrap(), id);
    }
}

/// ts: get-run takes a run id or a workflow id, never both
#[test]
fn get_run_takes_a_run_id_or_a_workflow_id() {
    let id = ID.to_owned();
    assert_eq!(parse_get_run_request(&json!({ "runId": ID })), Ok(GetRunRequest::Run { run_id: id.clone() }));
    assert_eq!(parse_get_run_request(&json!({ "workflowId": ID })), Ok(GetRunRequest::Workflow { workflow_id: id }));
    refuses(
        parse_get_run_request,
        [json!({ "runId": ID, "workflowId": ID }), json!({}), json!({ "runId": "toString" })],
    );
}

/// ts: titles follow the schema rule: single line, not blank, trimmed in main
#[test]
fn titles_follow_the_schema_rule() {
    let long = "t".repeat(121);
    let titles = ["a\0b", "Bikes\u{7}", "x\u{1b}[31m", "y\u{7f}", "   ", "", &long];
    let titles: Vec<Value> = titles.iter().map(|title| json!(title)).chain([json!(3)]).collect();
    refuses(parse_create_request, each(&titles, |title| json!({ "template": "blank", "title": title })));
    let rename = |title: &Value| json!({ "op": "rename", "workflowId": ID, "title": title });
    refuses(parse_mutate_request, each(&titles, rename));
    assert_eq!(
        parse_create_request(&json!({ "template": "starter", "title": "  Bikes  " })),
        Ok(CreateWorkflowRequest { template: ImageWorkflowTemplate::Starter, title: Some("Bikes".to_owned()) })
    );
    let longest = "t".repeat(120);
    assert_eq!(
        parse_mutate_request(&rename(&json!(format!("\t{longest} ")))),
        Ok(MutateWorkflowRequest::Rename { workflow_id: ID.to_owned(), title: longest })
    );
    refuses(
        parse_create_request,
        [json!({ "template": "gallery" }), json!({ "template": "blank", "title": "x", "extra": 1 })],
    );
    refuses(
        parse_mutate_request,
        [json!({ "op": "archive", "workflowId": ID }), json!({ "op": "delete", "workflowId": ID, "title": "x" })],
    );
}

/// ts: imports take the dialog or bounded bytes of a supported type
#[test]
fn imports_take_the_dialog_or_bounded_bytes() {
    let png = || Some(vec![1, 2, 3]);
    let bytes = |name: &str, mime_type: &str| json!({ "source": "bytes", "name": name, "mimeType": mime_type });
    assert_eq!(parse_import_request(&json!({ "source": "dialog" }), None), Ok(ImportImageRequest::Dialog));
    let listed = json!({ "source": "bytes", "name": "x.png", "mimeType": "image/png", "data": [1, 2, 3] });
    for (value, data) in [
        (json!({ "source": "dialog", "name": "x.png" }), None),
        (bytes("x.gif", "image/gif"), png()),
        (listed, None),
        (bytes("x.png", "image/png"), None),
        (bytes("x.png", "image/png"), Some(Vec::new())),
        (bytes(&"n".repeat(256), "image/png"), png()),
        (json!({ "source": "url", "url": "https://example.com/x.png" }), None),
    ] {
        refuses(|value| parse_import_request(value, data.clone()), [value]);
    }
    assert!(matches!(
        parse_import_request(&bytes("x.webp", "image/webp"), png()),
        Ok(ImportImageRequest::Bytes { data, .. }) if data == [1, 2, 3]
    ));
}

/// ts: the gallery takes nothing or one workflow id
#[test]
fn the_gallery_takes_nothing_or_one_workflow_id() {
    assert_eq!(parse_gallery_request(None), Ok(GalleryRequest::default()));
    assert_eq!(parse_gallery_request(Some(&json!({}))), Ok(GalleryRequest::default()));
    assert_eq!(
        parse_gallery_request(Some(&json!({ "workflowId": ID }))),
        Ok(GalleryRequest { workflow_id: Some(ID.to_owned()) })
    );
    refuses(
        |value| parse_gallery_request(Some(value)),
        [
            json!({ "workflowId": "" }),
            json!({ "workflowId": "toString" }),
            json!({ "workflowId": ID, "limit": 5 }),
            json!({ "all": true }),
            json!([]),
            Value::Null,
            json!(ID),
        ],
    );
}

/// ts: image actions name images by asset id only, with exact keys per op
#[test]
fn image_actions_name_images_by_asset_id_only() {
    let asset = "a".repeat(64);
    let asset_id = asset.clone();
    for (op, parsed) in [
        ("view", ImageActionRequest::View { asset_id: asset_id.clone() }),
        ("save-as", ImageActionRequest::SaveAs { asset_id: asset_id.clone() }),
        ("copy", ImageActionRequest::Copy { asset_id: asset_id.clone() }),
        ("reveal", ImageActionRequest::Reveal { asset_id: asset_id.clone() }),
        ("drag", ImageActionRequest::Drag { asset_id }),
    ] {
        assert_eq!(parse_image_action_request(&json!({ "op": op, "assetId": asset })), Ok(parsed));
        refuses(
            parse_image_action_request,
            [
                json!({ "op": op }),
                json!({ "op": op, "assetId": asset, "path": "/tmp/x.png" }),
                json!({ "op": op, "assetId": asset.to_uppercase() }),
                json!({ "op": op, "assetId": "a".repeat(63) }),
                json!({ "op": op, "assetId": format!("../{}", "a".repeat(61)) }),
                json!({ "op": op, "assetIds": [asset] }),
            ],
        );
    }
    assert_eq!(parse_image_action_request(&json!({ "op": "reveal-folder" })), Ok(ImageActionRequest::RevealFolder));
    let saved_id = "0f8b1c2d-3e4f-4a5b-8c6d-7e8f9a0b1c2d";
    assert_eq!(
        parse_image_action_request(&json!({ "op": "reveal-saved", "savedId": saved_id })),
        Ok(ImageActionRequest::RevealSaved { saved_id: saved_id.to_owned() })
    );
    let many: Vec<String> = (0..SAVE_ALL_MAX_IMAGES).map(|index| format!("{index:064x}")).collect();
    assert_eq!(
        parse_image_action_request(&json!({ "op": "save-all", "assetIds": many })),
        Ok(ImageActionRequest::SaveAll { asset_ids: many.clone() })
    );
    let too_many: Vec<&String> = many.iter().chain([&asset]).collect();
    refuses(
        parse_image_action_request,
        [
            json!({ "op": "reveal-folder", "assetId": asset }),
            json!({ "op": "reveal-saved" }),
            json!({ "op": "reveal-saved", "savedId": "/Users/me/Downloads/a.png" }),
            json!({ "op": "reveal-saved", "savedId": saved_id, "assetId": asset }),
            json!({ "op": "save-all", "assetIds": [] }),
            json!({ "op": "save-all", "assetIds": too_many }),
            json!({ "op": "save-all", "assetIds": [asset, "nope"] }),
            json!({ "op": "save-all", "assetIds": [asset, null, asset] }),
            json!({ "op": "save-all", "assetIds": asset }),
            json!({ "op": "save-all", "assetIds": [asset], "folder": "/tmp" }),
            json!({ "op": "delete", "assetId": asset }),
            json!({ "assetId": asset }),
        ],
    );
}
