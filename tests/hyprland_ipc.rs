use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use tempfile::tempdir;

use material_showcase::error::ShowcaseError;
use material_showcase::hyprland::{
    CssGaps, DispatchCommand, HyprlandClient, HyprlandEvent, HyprlandProtocol, HyprlandSockets,
    HyprlandVersion,
};

fn load_fixture_map(name: &str) -> HashMap<String, String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let raw = fs::read_to_string(path).unwrap();
    let val: Value = serde_json::from_str(&raw).unwrap();
    val.as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect()
}

struct MockHyprland {
    sockets: HyprlandSockets,
    received_dispatches: Arc<Mutex<Vec<String>>>,
    _dir: tempfile::TempDir,
}

impl MockHyprland {
    fn start(
        responses: HashMap<String, String>,
        dispatch_reply: &'static str,
        events: Vec<String>,
    ) -> Self {
        let dir = tempdir().unwrap();
        let cmd_sock = dir.path().join(".socket.sock");
        let ev_sock = dir.path().join(".socket2.sock");

        let cmd_listener = UnixListener::bind(&cmd_sock).unwrap();
        let ev_listener = UnixListener::bind(&ev_sock).unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let received_clone = Arc::clone(&received);

        thread::spawn(move || {
            for conn in cmd_listener.incoming() {
                let Ok(mut stream) = conn else { break };
                let mut req = String::new();
                let _ = stream.read_to_string(&mut req);
                let reply = if req.starts_with("dispatch ") {
                    received_clone.lock().unwrap().push(req);
                    dispatch_reply.to_string()
                } else {
                    responses
                        .get(&req)
                        .cloned()
                        .unwrap_or_else(|| "unknown request".to_string())
                };
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
        });

        thread::spawn(move || {
            if let Ok((mut stream, _)) = ev_listener.accept() {
                for line in events {
                    let _ = stream.write_all(line.as_bytes());
                    let _ = stream.write_all(b"\n");
                }
                let _ = stream.flush();
            }
        });

        Self {
            sockets: HyprlandSockets::new(cmd_sock, ev_sock),
            received_dispatches: received,
            _dir: dir,
        }
    }
}

#[test]
fn hyprland_0_57_2_lua_protocol_roundtrip() {
    let mock = MockHyprland::start(
        load_fixture_map("hyprland_0_57_2.json"),
        "ok",
        vec![
            "workspacev2>>7,7".to_string(),
            "openwindow>>55b4302f8ff0,7,showcase-clock,Material 3 Clock".to_string(),
            "movewindowv2>>55b4302f8ff0,8,8".to_string(),
            "monitoraddedv2>>1,DP-1,External".to_string(),
            "configreloaded>>".to_string(),
        ],
    );

    let client = HyprlandClient::connect(mock.sockets.clone()).unwrap();
    assert_eq!(
        client.version(),
        HyprlandVersion {
            major: 0,
            minor: 57,
            patch: 2
        }
    );
    assert_eq!(client.protocol(), HyprlandProtocol::LuaApi);

    let monitors = client.monitors().unwrap();
    assert_eq!(monitors.len(), 1);
    assert_eq!(monitors[0].name, "eDP-1");
    assert_eq!(monitors[0].reserved, [0, 40, 0, 0]);
    assert_eq!(monitors[0].active_workspace.active_id(), Some(7));
    // Hyprland 0.57.2 omits `id` on empty specialWorkspace
    assert_eq!(monitors[0].special_workspace.active_id(), None);

    let ws = client.active_workspace().unwrap();
    assert_eq!(ws.id, 7);
    assert_eq!(ws.tiled_layout.as_deref(), Some("dwindle"));

    let clients = client.clients().unwrap();
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0].class, "showcase-clock");
    assert_eq!(clients[0].fullscreen, 0);

    // Empty `{}` activewindow returns Ok(None)
    assert!(client.active_window().unwrap().is_none());

    // Exact CSS gaps & border_size from 0.57.2
    let opts = client.layout_options().unwrap();
    assert_eq!(
        opts.gaps_in,
        CssGaps {
            top: 4,
            right: 4,
            bottom: 4,
            left: 4
        }
    );
    assert_eq!(
        opts.gaps_out,
        CssGaps {
            top: 5,
            right: 5,
            bottom: 5,
            left: 5
        }
    );
    assert_eq!(opts.border_size, 1);
    assert_eq!(opts.default_layout, "dwindle");

    // Lua API dispatch verification
    client
        .dispatch(&DispatchCommand::CloseWindow("0x55b4302f8ff0".to_string()))
        .unwrap();
    client
        .dispatch(&DispatchCommand::FocusWindow("0x55b4302f8ff0".to_string()))
        .unwrap();

    let sent = mock.received_dispatches.lock().unwrap().clone();
    assert_eq!(
        sent[0],
        r#"dispatch hl.dsp.window.close({ window = "address:0x55b4302f8ff0" })"#
    );
    assert_eq!(
        sent[1],
        r#"dispatch hl.dsp.focus({ window = "address:0x55b4302f8ff0" })"#
    );

    // Event stream parsing
    let mut stream = client
        .open_event_stream(Some(Duration::from_secs(2)))
        .unwrap();
    let mut events = Vec::new();
    while let Some(ev) = stream.next_event().unwrap() {
        events.push(ev);
    }
    assert_eq!(events.len(), 5);
    assert_eq!(
        events[0],
        HyprlandEvent::WorkspaceV2 {
            id: 7,
            name: "7".to_string()
        }
    );
    assert_eq!(
        events[3],
        HyprlandEvent::MonitorAdded {
            name: "DP-1".to_string()
        }
    );
    assert_eq!(events[4], HyprlandEvent::ConfigReloaded);
}

#[test]
fn hyprland_0_45_0_legacy_hyprlang_protocol_roundtrip() {
    let mock = MockHyprland::start(load_fixture_map("hyprland_0_45_0.json"), "ok", vec![]);

    let client = HyprlandClient::connect(mock.sockets.clone()).unwrap();
    assert_eq!(
        client.version(),
        HyprlandVersion {
            major: 0,
            minor: 45,
            patch: 0
        }
    );
    assert_eq!(client.protocol(), HyprlandProtocol::LegacyHyprlang);

    let monitors = client.monitors().unwrap();
    assert_eq!(monitors[0].name, "DP-1");
    assert_eq!(monitors[0].special_workspace.active_id(), None);

    // Legacy bool fullscreen deserializes cleanly
    let active = client
        .active_window()
        .unwrap()
        .expect("active window present");
    assert_eq!(active.address, "0xdeadbeef");
    assert_eq!(active.fullscreen, 1);

    // Legacy `int` + `custom` 2-value CSS gap parsing
    let opts = client.layout_options().unwrap();
    assert_eq!(
        opts.gaps_in,
        CssGaps {
            top: 5,
            right: 5,
            bottom: 5,
            left: 5
        }
    );
    assert_eq!(
        opts.gaps_out,
        CssGaps {
            top: 8,
            right: 12,
            bottom: 8,
            left: 12
        }
    );
    assert_eq!(opts.border_size, 2);
    assert_eq!(opts.default_layout, "master");

    // Legacy dispatch syntax verification
    client
        .dispatch(&DispatchCommand::CloseWindow("0xdeadbeef".to_string()))
        .unwrap();
    client
        .dispatch(&DispatchCommand::LayoutMsg("preselect r".to_string()))
        .unwrap();

    let sent = mock.received_dispatches.lock().unwrap().clone();
    assert_eq!(sent[0], "dispatch closewindow address:0xdeadbeef");
    assert_eq!(sent[1], "dispatch layoutmsg preselect r");
}

#[test]
fn rejects_unsupported_old_hyprland_version() {
    let responses = HashMap::from([(
        "j/version".to_string(),
        r#"{"version":"0.30.0","tag":"v0.30.0","branch":""}"#.to_string(),
    )]);
    let mock = MockHyprland::start(responses, "ok", vec![]);
    let err = HyprlandClient::connect(mock.sockets.clone()).unwrap_err();
    assert!(matches!(
        err,
        ShowcaseError::UnsupportedHyprlandVersion { .. }
    ));
}

#[test]
fn reports_compositor_dispatch_failure_explicitly() {
    let mock = MockHyprland::start(
        load_fixture_map("hyprland_0_57_2.json"),
        "Invalid dispatcher",
        vec![],
    );
    let client = HyprlandClient::connect(mock.sockets.clone()).unwrap();
    let err = client
        .dispatch(&DispatchCommand::FocusWindow("0x1".to_string()))
        .unwrap_err();
    assert!(matches!(err, ShowcaseError::HyprlandCommandFailed { .. }));
}

#[test]
fn handles_missing_env_vars_and_unavailable_sockets_cleanly() {
    let err_runtime = HyprlandSockets::from_lookup(|_| None).unwrap_err();
    assert!(matches!(
        err_runtime,
        ShowcaseError::HyprlandEnvMissing {
            var: "XDG_RUNTIME_DIR"
        }
    ));

    let err_sig = HyprlandSockets::from_lookup(|k| {
        if k == "XDG_RUNTIME_DIR" {
            Some("/run/user/1000".to_string())
        } else {
            None
        }
    })
    .unwrap_err();
    assert!(matches!(
        err_sig,
        ShowcaseError::HyprlandEnvMissing {
            var: "HYPRLAND_INSTANCE_SIGNATURE"
        }
    ));

    let dir = tempdir().unwrap();
    let missing_sockets = HyprlandSockets::new(
        dir.path().join("nonexistent.sock"),
        dir.path().join("nonexistent2.sock"),
    );
    let err_sock = HyprlandClient::connect(missing_sockets).unwrap_err();
    assert!(matches!(
        err_sock,
        ShowcaseError::HyprlandSocketUnavailable { .. }
    ));
}
