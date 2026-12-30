//! A small screen (`firmware/esphome/screens/presence-128x64.yaml`): the room's name and temperature,
//! and the temperature outside. The board shows them with its clock.

use super::proto::{enc, id, ExecuteServiceArgument, ExecuteServiceRequest, ListEntitiesServicesResponse};
use super::{outlook, panel, AbortOnDrop, Shared};
use std::sync::Arc;
use std::time::Duration;

const ACTION: &str = "alfred_badge";
const ARGS: [&str; 3] = ["name", "inside", "outside"];
/// Rooms and names have no event of their own here, and temperatures change slowly.
const RECHECK: Duration = Duration::from_secs(10);

pub(super) fn on_connected(sh: &Arc<Shared>, actions: &[ListEntitiesServicesResponse], device: &str) -> Option<AbortOnDrop> {
    let key = actions.iter().find(|a| a.name == ACTION && a.args.iter().map(|x| x.name.as_str()).eq(ARGS))?.key;
    let (me, device) = (Arc::downgrade(sh), device.to_owned());
    Some(AbortOnDrop(tokio::spawn(async move {
        let mut shown = None;
        loop {
            let Some(sh) = me.upgrade() else { return };
            let (_, name, in_room) = panel::room_of(&sh.hub, &device);
            let texts = [name, panel::room_temperature(&sh.hub, &in_room), outlook::outside(&sh.hub)];
            if shown.as_ref() != Some(&texts) {
                let args = texts.iter().map(|t| ExecuteServiceArgument { string_: t.clone(), ..Default::default() }).collect();
                if sh.send(id::EXECUTE_SERVICE, &enc(&ExecuteServiceRequest { key, args })).await.is_err() {
                    return;
                }
                shown = Some(texts);
            }
            drop(sh);
            tokio::time::sleep(RECHECK).await;
        }
    })))
}
