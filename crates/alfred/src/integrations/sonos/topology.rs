//! ZoneGroupTopology: `ZoneGroupState` XML → groups.

use crate::util::xml;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Member {
    pub uid: String,
    pub name: String,
    /// `http://<ip>:1400` (from the member's description Location).
    pub base: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    pub coordinator: String,
    /// Visible members, coordinator first.
    pub members: Vec<Member>,
}

impl Group {
    pub fn member(&self, uid: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.uid == uid)
    }
}

fn base_of(location: &str) -> String {
    url::Url::parse(location)
        .map(|u| {
            format!(
                "{}://{}",
                u.scheme(),
                u.host_str()
                    .map(|h| match u.port() {
                        Some(p) => format!("{h}:{p}"),
                        None => h.to_owned(),
                    })
                    .unwrap_or_default()
            )
        })
        .unwrap_or_default()
}

/// Parse `ZoneGroupState` (both the newer `<ZoneGroupState><ZoneGroups>` and
/// the older bare `<ZoneGroups>` forms). Invisible (bonded) members and
/// satellites are skipped.
pub fn parse(xml_text: &str) -> Vec<Group> {
    let Ok(root) = xml::parse_ci(xml_text) else { return vec![] };
    let groups = root.find_all("ZoneGroup");
    groups
        .into_iter()
        .filter_map(|g| {
            let coordinator = g.attr("Coordinator")?.to_owned();
            let mut members: Vec<Member> = g
                .children_named("ZoneGroupMember")
                .filter(|m| m.attr("Invisible") != Some("1"))
                .filter_map(|m| {
                    Some(Member {
                        uid: m.attr("UUID")?.to_owned(),
                        name: m.attr("ZoneName").unwrap_or("").to_owned(),
                        base: base_of(m.attr("Location").unwrap_or("")),
                    })
                })
                .collect();
            members.sort_by_key(|m| m.uid != coordinator);
            (!members.is_empty()).then_some(Group { coordinator, members })
        })
        .collect()
}

/// The group containing `uid`.
pub fn group_of(groups: &[Group], uid: &str) -> Option<Group> {
    groups.iter().find(|g| g.members.iter().any(|m| m.uid == uid)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zone_groups() {
        let g = parse(include_str!("fixtures/zone_group_state.xml"));
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].coordinator, "RINCON_000E58A0B1C201400");
        let names: Vec<&str> = g[0].members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Kitchen", "Living Room"], "coordinator first, invisible sub skipped");
        assert_eq!(g[0].members[1].base, "http://192.168.1.32:1400");
        let lr = group_of(&g, "RINCON_000E58A0B1C301400").unwrap();
        assert_eq!(lr.coordinator, "RINCON_000E58A0B1C201400");
        assert_eq!(group_of(&g, "RINCON_BEDROOM01400").unwrap().members.len(), 1);
        assert!(parse("junk").is_empty());
    }
}
