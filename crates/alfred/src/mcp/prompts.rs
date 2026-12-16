//! MCP prompts: guided workflows the client can offer as slash commands.

use super::{Cx, RpcError};
use serde_json::{json, Value};

struct P {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    args: &'static [(&'static str, &'static str, bool)],
}

const PROMPTS: &[P] = &[
    P {
        name: "set_up_device",
        title: "Set up a device",
        description: "Find a new device on the network (or by brand) and add it, including pairing.",
        args: &[("device", "What the device is, e.g. 'LG TV in the living room'", false)],
    },
    P {
        name: "create_automation",
        title: "Create an automation",
        description: "Turn a plain-language rule into a validated automation.",
        args: &[("description", "The rule, e.g. 'turn on the porch light at sunset'", true)],
    },
    P {
        name: "heating_setup",
        title: "Set up heating",
        description: "Configure thermostats, schedules and the heating model room by room.",
        args: &[("rooms", "Rooms to cover (optional)", false)],
    },
    P {
        name: "energy_report",
        title: "Energy report",
        description: "Summarise energy use and suggest savings.",
        args: &[("period", "day | week | month (default week)", false)],
    },
    P {
        name: "troubleshoot_device",
        title: "Troubleshoot a device",
        description: "Diagnose an unavailable or misbehaving device.",
        args: &[("entity_id", "Entity to check", true)],
    },
];

pub fn list() -> Value {
    json!({ "prompts": PROMPTS.iter().map(|p| json!({
        "name": p.name, "title": p.title, "description": p.description,
        "arguments": p.args.iter().map(|(n, d, r)| json!({ "name": n, "description": d, "required": r })).collect::<Vec<_>>(),
    })).collect::<Vec<_>>() })
}

/// Argument values are user-supplied: quote them, never splice them into instructions.
fn arg(params: &Value, k: &str) -> Option<String> {
    params.get("arguments").and_then(|a| a.get(k)).and_then(Value::as_str).map(|s| s.chars().take(500).collect::<String>()).filter(|s| !s.trim().is_empty())
}

pub fn get(_cx: &Cx, params: &Value) -> Result<Value, RpcError> {
    let name = params.get("name").and_then(Value::as_str).ok_or_else(|| RpcError::params("name required"))?;
    let p = PROMPTS.iter().find(|p| p.name == name).ok_or_else(|| RpcError::params(format!("unknown prompt {name}")))?;
    for (n, _, required) in p.args {
        if *required && arg(params, n).is_none() {
            return Err(RpcError::params(format!("argument {n} is required")));
        }
    }
    let q = |k: &str| arg(params, k).map(|v| serde_json::to_string(&v).unwrap_or_default());
    let text = match name {
        "set_up_device" => format!(
            "Help me add a device to my Alfred home hub{}.\n\
             1. Call list_discovered to see devices found on the network; if mine is not there, call list_integrations with a query for its brand and describe_integration for the form.\n\
             2. Tell me which integration you will use and which details you need (IP, PIN, API key). Ask me for secrets; never guess them.\n\
             3. Use configure_discovered (or add_integration). If pairing needs me to press a button or accept a prompt on the device, tell me before you start.\n\
             4. Verify with get_entities, put the new entities in the right area with update_entity, and summarise in one line.",
            q("device").map(|d| format!(" (device: {d})")).unwrap_or_default()
        ),
        "create_automation" => format!(
            "Create an automation for this rule: {}.\n\
             1. Find the exact entity ids with search / get_entities.\n\
             2. Draft it and validate with create_automation dry_run=true.\n\
             3. Explain it to me in one or two sentences and wait for my OK.\n\
             4. Save it with create_automation, then confirm with explain_automation. Mention that undo_change can revert it.",
            q("description").unwrap_or_default()
        ),
        "heating_setup" => format!(
            "Help me set up heating{}.\n\
             1. List climate entities, temperature sensors and window sensors per area (get_entities domain=climate / sensor).\n\
             2. Check available heating services with list_services domain=heating and climate.\n\
             3. Propose per-room target temperatures and a weekday/weekend schedule; wait for my OK.\n\
             4. Apply it (schedule helpers / automations / heating services), verify, and summarise per room.",
            q("rooms").map(|r| format!(" for these rooms: {r}")).unwrap_or_default()
        ),
        "energy_report" => format!(
            "Write a short energy report for the last {}.\n\
             Use get_entities to find energy/power sensors (device_class energy or power), get_statistics for totals, and get_history for peaks.\n\
             Give: total use, the biggest consumers, unusual changes vs the previous period, and up to three concrete savings (offer to create automations for them).",
            arg(params, "period").filter(|p| ["day", "week", "month"].contains(&p.as_str())).unwrap_or_else(|| "week".into())
        ),
        "troubleshoot_device" => format!(
            "Troubleshoot the device behind entity {}.\n\
             1. get_state and get_history (24 h) for it; why for recent changes.\n\
             2. Find its integration (list_integrations configured_only=true) and look for errors in system_logs (query = its domain).\n\
             3. Explain the likely cause in plain words and propose a fix (reload via update_integration, re-pair, battery, network). Ask before changing anything.",
            q("entity_id").unwrap_or_default()
        ),
        _ => unreachable!(),
    };
    Ok(json!({ "description": p.description, "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] }))
}
