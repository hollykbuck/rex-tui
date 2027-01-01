//! Wire additions in Rex 1.1.0-preview.2. API 64 adds block and flavor UI metadata,
//! plugin availability, `block_creator.list.generation`, `session.open_items`,
//! `server.plugin_restart`, and `data.connect.channel_nonce`.
use rexrs::api::{BlockMethod, Method, block_creator, data, server, session, viewer};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn round_trip<T: DeserializeOwned + Serialize>(value: &Value) {
    let decoded: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(&serde_json::to_value(decoded).unwrap(), value);
}

#[test]
fn generated_for_revision_64() {
    assert_eq!(rexrs::api::API_REVISION, 64);
}

const AVAILABILITY: &str = r#"{
    "state": "unavailable", "reason": "plugin_crashed",
    "message": "the plugin crashed", "retry_at": "2026-12-22T23:00:00Z"
}"#;

#[test]
fn block_metadata_carries_ui_drag_drop_and_availability() {
    let block = json!({
        "block_id": "block:1",
        "label": "Files",
        "creator_name": "com.superlogical.fs",
        "flavor": "com.superlogical.fs.browser",
        "placement": "placed",
        "window_id": "window:1",
        "layer_id": "layer:1",
        "host": "host:1",
        "owner": "client:1",
        "availability": serde_json::from_str::<Value>(AVAILABILITY).unwrap(),
        "ui": ["terminal", "future_kind"],
        "drag": true,
        "drop": ["file", "directory", "text/plain"]
    });
    let decoded: session::Block = serde_json::from_value(block.clone()).unwrap();
    assert_eq!(decoded.ui, ["terminal", "future_kind"]);
    assert_eq!(decoded.drag, Some(true));
    assert_eq!(decoded.drop, ["file", "directory", "text/plain"]);
    let availability = decoded.availability.as_ref().unwrap();
    assert_eq!(availability.state, "unavailable");
    assert_eq!(availability.reason, "plugin_crashed");
    assert_eq!(availability.message.as_deref(), Some("the plugin crashed"));
    assert_eq!(availability.retry_at.as_deref(), Some("2026-12-22T23:00:00Z"));
    round_trip::<session::Block>(&block);

    let layer_block = json!({
        "block_id": "block:1",
        "creator_name": "com.superlogical.viewer",
        "ui": ["terminal"],
        "drag": false
    });
    let decoded: session::LayerBlock = serde_json::from_value(layer_block.clone()).unwrap();
    assert_eq!(decoded.ui, ["terminal"]);
    assert_eq!(decoded.drag, Some(false));
    assert!(decoded.drop.is_empty());
    round_trip::<session::LayerBlock>(&layer_block);

    // An older server omits `ui`, `drag`, `drop`, and `availability`; null lists read empty.
    let old = json!({
        "block_id": "block:2",
        "label": "shell",
        "creator_name": "com.superlogical.terminal",
        "placement": "detached",
        "ui": null,
        "drop": null
    });
    let decoded: session::Block = serde_json::from_value(old).unwrap();
    assert!(decoded.ui.is_empty());
    assert_eq!(decoded.drag, None);
    assert!(decoded.drop.is_empty());
    assert!(decoded.availability.is_none());
}

#[test]
fn flavors_list_ui_drag_drop_and_open_claims() {
    let flavor = json!({
        "name": "file",
        "flavor": "com.superlogical.viewer.file",
        "title": "File Viewer",
        "description": "View a file.",
        "ui": ["terminal"],
        "drag": false,
        "drop": ["file", "directory", "text/plain"],
        "open": [
            {"types": ["text/csv", "text/plain"], "rank": "fallback", "many": true},
            {"types": ["image/*"]}
        ]
    });
    let decoded: block_creator::Flavor = serde_json::from_value(flavor.clone()).unwrap();
    assert_eq!(decoded.ui, ["terminal"]);
    assert_eq!(decoded.drag, Some(false));
    assert_eq!(decoded.drop, ["file", "directory", "text/plain"]);
    assert_eq!(decoded.open.len(), 2);
    assert_eq!(decoded.open[0].types, ["text/csv", "text/plain"]);
    assert_eq!(decoded.open[0].rank.as_deref(), Some("fallback"));
    assert_eq!(decoded.open[0].many, Some(true));
    assert_eq!(decoded.open[1].types, ["image/*"]);
    assert_eq!(decoded.open[1].rank, None);
    assert_eq!(decoded.open[1].many, None);
    round_trip::<block_creator::Flavor>(&flavor);

    let creator = json!({
        "name": "com.superlogical.fs",
        "title": "Filesystem",
        "description": "Browse files.",
        "flavors": [],
        "api": {"events": {}},
        "plugin": "fs",
        "availability": serde_json::from_str::<Value>(AVAILABILITY).unwrap()
    });
    let decoded: block_creator::Creator = serde_json::from_value(creator.clone()).unwrap();
    assert_eq!(decoded.plugin.as_deref(), Some("fs"));
    assert_eq!(decoded.availability.as_ref().unwrap().reason, "plugin_crashed");
    round_trip::<block_creator::Creator>(&creator);

    let list = json!({"creators": [], "generation": 7});
    let decoded: block_creator::ListResponse = serde_json::from_value(list.clone()).unwrap();
    assert_eq!(decoded.generation, Some(7));
    assert!(decoded.creators.is_empty());
    round_trip::<block_creator::ListResponse>(&list);
    assert_eq!(block_creator::List::NAME, "block_creator.list");
    assert_eq!(
        serde_json::to_value(block_creator::List::new()).unwrap(),
        json!({})
    );
}

#[test]
fn open_items_request_and_response() {
    assert_eq!(session::OpenItems::NAME, "session.open_items");
    let request = session::OpenItems::new(
        "session:1",
        [session::Item::new("file")
            .name("report.csv")
            .path("/home/m/report.csv")
            .size(48211)],
    )
    .index(0)
    .opener("block:1")
    .with("com.superlogical.viewer.file")
    .direction(rexrs::api::Direction::Horizontal)
    .idempotency_key("open-1");
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        json!({
            "session_id": "session:1",
            "items": [{
                "kind": "file",
                "name": "report.csv",
                "path": "/home/m/report.csv",
                "size": 48211
            }],
            "index": 0,
            "opener": "block:1",
            "with": "com.superlogical.viewer.file",
            "direction": "horizontal",
            "idempotency_key": "open-1"
        })
    );
    let response = json!({
        "block_id": "block:2",
        "flavor": "com.example.table.grid",
        "mime": "text/csv",
        "revision": 412
    });
    let decoded: session::OpenItemsResponse = serde_json::from_value(response.clone()).unwrap();
    assert_eq!(decoded.block_id.as_deref(), Some("block:2"));
    assert_eq!(decoded.flavor, "com.example.table.grid");
    assert_eq!(decoded.mime, "text/csv");
    assert_eq!(decoded.revision, 412);
    round_trip::<session::OpenItemsResponse>(&response);
}

#[test]
fn plugin_restart_and_status_plugins() {
    assert_eq!(server::PluginRestart::NAME, "server.plugin_restart");
    let request = server::PluginRestart::new("notes");
    assert_eq!(serde_json::to_value(&request).unwrap(), json!({"name": "notes"}));
    assert_eq!(
        serde_json::to_value(rexrs::api::Empty::default()).unwrap(),
        json!({})
    );

    let plugin = json!({
        "name": "notes",
        "availability": serde_json::from_str::<Value>(AVAILABILITY).unwrap(),
        "pid": 42,
        "version": "1.2.0",
        "restarts": 2,
        "last_error": {
            "message": "the plugin crashed",
            "plugin_message": "settings rejected",
            "at": "2026-12-22T22:00:00Z"
        },
        "creators": ["com.example.notes"],
        "update_pending": true
    });
    let status = json!({
        "pid": 7, "instance_id": "fixture", "host_id": "fixture-host",
        "started_at": "2026-12-22T20:00:00Z", "exit_empty": false,
        "session_count": 0, "config": {"generation": 1, "hash": ""},
        "plugins": [plugin],
        "plugins_generation": 3,
        "network_plugins": [{
            "network": "foo",
            "addresses": ["foo://studio"],
            "state": "running",
            "address": "studio.foo",
            "error": "no address available"
        }]
    });
    let decoded: server::StatusResponse = serde_json::from_value(status).unwrap();
    assert_eq!(decoded.plugins_generation, Some(3));
    let decoded_plugin = &decoded.plugins[0];
    assert_eq!(decoded_plugin.name, "notes");
    assert_eq!(decoded_plugin.restarts, Some(2));
    assert_eq!(decoded_plugin.creators, ["com.example.notes"]);
    assert_eq!(decoded_plugin.update_pending, Some(true));
    let last_error = decoded_plugin.last_error.as_ref().unwrap();
    assert_eq!(last_error.plugin_message.as_deref(), Some("settings rejected"));
    assert!(decoded_plugin.availability.is_some());
    let network = &decoded.network_plugins[0];
    assert_eq!(network.network, "foo");
    assert_eq!(network.state, "running");
    assert_eq!(network.address.as_deref(), Some("studio.foo"));
    assert_eq!(network.error.as_deref(), Some("no address available"));
    assert!(network.auth_url.is_none());

    // The same plugin metadata appears in session.status.
    let session_status = json!({
        "pid": 7, "instance_id": "fixture", "host_id": "fixture-host",
        "started_at": "2026-12-22T20:00:00Z", "exit_empty": false,
        "session_count": 0, "config": {"generation": 1, "hash": ""},
        "plugins": [{"name": "notes"}],
        "plugins_generation": 1
    });
    let decoded: session::ServerStatus = serde_json::from_value(session_status).unwrap();
    assert_eq!(decoded.plugins[0].name, "notes");
    assert_eq!(decoded.plugins_generation, Some(1));
}

#[test]
fn data_connect_accepts_a_channel_nonce() {
    assert_eq!(data::Connect::NAME, "data.connect");
    let plain = data::Connect::new("session:1", "block:1", "terminal");
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("channel_nonce")
            .is_none()
    );
    let request =
        data::Connect::new("session:1", "block:1", "terminal").channel_nonce("18446744073709551615");
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        json!({
            "session_id": "session:1",
            "block_id": "block:1",
            "data_ref_id": "terminal",
            "channel_nonce": "18446744073709551615"
        })
    );
}

#[test]
fn viewer_block_methods_are_generated() {
    let open = viewer::Open::new()
        .items([viewer::OpenItem::new("file").path("/home/m/report.csv")])
        .index(0);
    let request = open.on("session:1", "block:1");
    assert_eq!(<viewer::Open as BlockMethod>::NAME, "com.superlogical.viewer.open");
    assert_eq!(rexrs::api::BlockRequest::<viewer::Open>::NAME, "com.superlogical.viewer.open");
    let value = serde_json::to_value(&request).unwrap();
    assert_eq!(value["block_id"], "block:1");
    let open_request = viewer::Open::new()
        .items([viewer::OpenItem::new("file").path("/home/m/report.csv")]);
    assert_eq!(
        serde_json::to_value(&open_request).unwrap(),
        json!({"items": [{"kind": "file", "path": "/home/m/report.csv"}]})
    );
    round_trip::<viewer::OpenResponse>(&json!({"declined": true}));
    round_trip::<viewer::OpenResponse>(&json!({}));
}
