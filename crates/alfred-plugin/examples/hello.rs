//! Minimal Alfred plugin: a virtual switch, an uptime sensor and a custom service.
//!
//! ```sh
//! cargo build -p alfred-plugin --example hello
//! python3 sdk/testing/fake_hub.py crates/alfred-plugin/examples/hello \
//!     -e 'wait-entities 2' -e 'call switch.turn_on switch.rust_switch' -e 'call hello.greet {"name":"Ada"}'
//! ```

use std::time::{Duration, Instant};

use alfred_plugin::{Device, EntityConfig, Plugin, RpcError, ServiceDesc, INVALID_PARAMS};
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let plugin = Plugin::new();

    // Entity services: `switch.turn_on/turn_off/toggle` for switches we own.
    plugin.on_service("switch", "*", {
        let p = plugin.clone();
        move |call| {
            let p = p.clone();
            async move {
                for id in &call.entity_ids {
                    let cur = p
                        .get_state(id)
                        .await?
                        .and_then(|s| s["state"].as_str().map(str::to_string));
                    let new = match call.service.as_str() {
                        "turn_on" => "on",
                        "turn_off" => "off",
                        "toggle" if cur.as_deref() == Some("on") => "off",
                        "toggle" => "on",
                        other => {
                            return Err(RpcError::new(
                                INVALID_PARAMS,
                                format!("unsupported: switch.{other}"),
                            )
                            .into())
                        }
                    };
                    p.set_state(id, new, json!({})).await?;
                }
                Ok(json!({}))
            }
        }
    });

    // A plugin-specific service, announced to the hub in `initialize`.
    plugin.on_service_with(
        ServiceDesc::new("hello", "greet")
            .description("Say hello")
            .fields(json!({ "name": { "description": "Who to greet", "example": "Ada", "required": true } })),
        true,
        {
            let p = plugin.clone();
            move |call| {
                let p = p.clone();
                async move {
                    let name: String = call.get("name").unwrap_or_else(|| "world".into());
                    p.info(format!("greeting {name}"));
                    p.fire_event("hello_greeted", json!({ "name": name })).await?;
                    Ok(json!({ "greeting": format!("Hello, {name}!") }))
                }
            }
        },
    );

    plugin.on_shutdown(|| async { eprintln!("hello: bye") });

    plugin
        .run(|p, config| async move {
            let device = Device {
                id: "hello".into(),
                name: "Hello device".into(),
                manufacturer: Some("Alfred".into()),
                ..Default::default()
            };
            p.register_entity(
                EntityConfig::new("switch", "rust_switch", "Rust switch")
                    .device(device.clone())
                    .state("off"),
            )
            .await?;
            let uptime = p
                .register_entity(
                    EntityConfig::new("sensor", "uptime", "Hello uptime")
                        .device(device)
                        .attr("unit_of_measurement", "s")
                        .attr("device_class", "duration"),
                )
                .await?;

            p.subscribe(Some("state_changed"), |ev| async move {
                eprintln!("hello: saw state change of {}", ev["data"]["entity_id"]);
            })
            .await?;

            let interval = config.get("interval").and_then(|v| v.as_u64()).unwrap_or(5);
            let started = Instant::now();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(interval));
                loop {
                    tick.tick().await;
                    let _ = uptime.set(started.elapsed().as_secs(), json!({})).await;
                }
            });
            p.info("hello plugin ready");
            Ok(())
        })
        .await
}
