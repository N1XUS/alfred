//! Inclusion / exclusion state machine driven by controller events and the
//! user's answers (security classes to grant, the S2 DSK PIN). Pure: the
//! runtime sends the commands, this only tracks where the flow is so the UI
//! can poll it.

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Inclusion {
    #[default]
    Idle,
    /// Controller is in inclusion mode, waiting for the device.
    Including {
        strategy: String,
    },
    /// A node answered; the controller is adding it.
    NodeFound {
        node_id: Option<u32>,
    },
    /// S2: the device asks for these security classes; the user picks which to grant.
    GrantSecurityClasses {
        requested: Vec<i64>,
        client_side_auth: bool,
    },
    /// S2 Authenticated / Access Control: the user enters the first 5 DSK digits.
    ValidateDsk {
        dsk: String,
    },
    /// Answer sent, key exchange running.
    Securing,
    /// Node added; the interview continues in the background.
    Added {
        node_id: u32,
        low_security: bool,
        low_security_reason: Option<String>,
    },
    Failed {
        reason: String,
    },
    Excluding,
    Removed {
        node_id: u32,
    },
}

/// Inclusion strategy names → zwave-js `InclusionStrategy`.
pub fn strategy(name: &str) -> Option<i64> {
    Some(match name {
        "default" | "" => 0,
        "smart_start" => 1,
        "insecure" | "no_security" | "none" => 2,
        "s0" | "security_s0" => 3,
        "s2" | "security_s2" => 4,
        _ => return None,
    })
}

fn lowsec_reason(v: &Value) -> Option<String> {
    let r = v.get("lowSecurityReason")?;
    Some(match r.as_i64() {
        Some(0) => "Security bootstrapping canceled".into(),
        Some(1) => "No S0 network key configured".into(),
        Some(2) => "No S2 network keys configured".into(),
        Some(3) => "Security key exchange failed (timeout)".into(),
        Some(4) => "The user rejected the security classes".into(),
        Some(5) => "Wrong DSK PIN".into(),
        Some(n) => format!("reason {n}"),
        None => r.as_str()?.to_owned(),
    })
}

impl Inclusion {
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Idle | Self::Added { .. } | Self::Failed { .. } | Self::Removed { .. })
    }

    /// Feed one controller event. Returns true when the state changed.
    pub fn on_event(&mut self, event: &str, ev: &Value) -> bool {
        let node_id = |v: &Value| v.get("node").and_then(|n| n.get("nodeId").or_else(|| n.get("id"))).and_then(Value::as_u64).map(|n| n as u32);
        let next = match event {
            "inclusion started" => match self {
                Self::Including { .. } => return false,
                _ => {
                    let s = match ev.get("strategy").and_then(Value::as_i64) {
                        Some(1) => "smart_start",
                        Some(2) => "insecure",
                        Some(3) => "s0",
                        Some(4) => "s2",
                        Some(_) => "default",
                        None if ev.get("secure").and_then(Value::as_bool) == Some(false) => "insecure",
                        None => "default",
                    };
                    Self::Including { strategy: s.into() }
                }
            },
            "node found" => Self::NodeFound { node_id: node_id(ev) },
            "grant security classes" => {
                let req = ev.get("requested").unwrap_or(&Value::Null);
                let classes = req.get("securityClasses").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
                Self::GrantSecurityClasses { requested: classes, client_side_auth: req.get("clientSideAuth").and_then(Value::as_bool).unwrap_or(false) }
            }
            "validate dsk and enter pin" => Self::ValidateDsk { dsk: ev.get("dsk").and_then(Value::as_str).unwrap_or_default().to_owned() },
            "node added" => {
                let Some(id) = node_id(ev) else { return false };
                let res = ev.get("result").unwrap_or(&Value::Null);
                Self::Added {
                    node_id: id,
                    low_security: res.get("lowSecurity").and_then(Value::as_bool).unwrap_or(false),
                    low_security_reason: lowsec_reason(res),
                }
            }
            "inclusion failed" => Self::Failed { reason: "Inclusion failed".into() },
            "inclusion aborted" => Self::Failed { reason: "Inclusion aborted".into() },
            // The controller leaves inclusion mode after adding a node: keep the result.
            "inclusion stopped" => match self {
                Self::Including { .. } => Self::Idle,
                _ => return false,
            },
            "exclusion started" => Self::Excluding,
            "exclusion failed" => Self::Failed { reason: "Exclusion failed".into() },
            "exclusion stopped" => match self {
                Self::Excluding => Self::Idle,
                _ => return false,
            },
            "node removed" => match self {
                Self::Excluding | Self::Idle => match node_id(ev) {
                    Some(id) => Self::Removed { node_id: id },
                    None => return false,
                },
                _ => return false,
            },
            _ => return false,
        };
        if *self == next {
            return false;
        }
        *self = next;
        true
    }

    /// Validate a security-class grant against what was requested.
    pub fn check_grant(&self, classes: &[i64]) -> Result<(), String> {
        match self {
            Self::GrantSecurityClasses { requested, .. } => match classes.iter().find(|c| !requested.contains(c)) {
                Some(c) => Err(format!("security class {c} was not requested by the device")),
                None => Ok(()),
            },
            _ => Err("no security classes are being requested".into()),
        }
    }

    /// The DSK PIN is the first 5 digits of the device DSK (on its label).
    pub fn check_pin(&self, pin: &str) -> Result<(), String> {
        if !matches!(self, Self::ValidateDsk { .. }) {
            return Err("no DSK PIN is being requested".into());
        }
        if pin.len() != 5 || !pin.chars().all(|c| c.is_ascii_digit()) {
            return Err("the PIN is the 5 digits printed before the DSK on the device label".into());
        }
        Ok(())
    }
}
