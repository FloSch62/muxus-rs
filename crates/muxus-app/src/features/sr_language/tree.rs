//! The SR Tree of an SR OS config (`client/src/components/sr-language/SrTreePanel.tsx`):
//! hardware, LAGs, routing instances and services, each with its admin state. A click goes to
//! where it is set.

use std::collections::HashSet;
use std::time::Duration;

use muxus_core::sr_language::{SrInventoryNode, SrInventoryState};
use serde_json::Value;

/// The tree follows typing, a moment after it stops.
pub const REFRESH: Duration = Duration::from_millis(400);

const ATTRIBUTE_LABELS: [(&str, &str); 17] = [
    ("name", "Name"),
    ("card-type", "Type"),
    ("mda-type", "Type"),
    ("xiom-type", "Type"),
    ("flavour", "Type"),
    ("description", "Description"),
    ("address", "Address"),
    ("far-end", "Far end"),
    ("delivery-type", "Delivery"),
    ("customer", "Customer"),
    ("breakout", "Breakout"),
    ("mode", "Mode"),
    ("encap-type", "Encapsulation"),
    ("mtu", "MTU"),
    ("ip-prefix", "Prefix"),
    ("block", "Block"),
    ("algorithm", "Algorithm"),
];

/// An attribute as the tooltip writes it; none for one that is empty.
fn attribute(node: &SrInventoryNode, key: &str) -> Option<String> {
    match node.attrs.as_ref()?.get(key)? {
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Bool(true) => Some("true".to_string()),
        _ => None,
    }
}

/// What hovering a node tells: its title, its attributes by name, its admin state.
pub fn describe(node: &SrInventoryNode) -> String {
    let mut lines = vec![attribute(node, "title").unwrap_or_else(|| node.label.clone())];
    for (key, label) in ATTRIBUTE_LABELS {
        if let Some(value) = attribute(node, key) {
            lines.push(format!("{label}: {value}"));
        }
    }
    if let Some(state) = node.state {
        lines.push(format!(
            "Admin state: {}",
            if state == SrInventoryState::Up {
                "enabled"
            } else {
                "disabled"
            }
        ));
    }
    lines.join("\n")
}

/// One row of the tree as it is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Where the node is among its siblings, from the root: what collapsing remembers.
    pub path: String,
    pub depth: usize,
    pub label: String,
    pub detail: Option<String>,
    pub state: Option<SrInventoryState>,
    /// Zero-based; negative for groups and for hardware only implied by a port.
    pub line: i32,
    pub has_children: bool,
    pub expanded: bool,
    pub tooltip: String,
}

/// The rows of the nodes that show: those under a collapsed node are left out.
pub fn rows(nodes: &[SrInventoryNode], collapsed: &HashSet<String>) -> Vec<Row> {
    fn walk(
        nodes: &[SrInventoryNode],
        parent: Option<&str>,
        depth: usize,
        collapsed: &HashSet<String>,
        out: &mut Vec<Row>,
    ) {
        for (index, node) in nodes.iter().enumerate() {
            let path = match parent {
                Some(parent) => format!("{parent}/{index}:{}", node.label),
                None => format!("{index}:{}", node.label),
            };
            let children = node.children.as_deref().unwrap_or(&[]);
            let expanded = !collapsed.contains(&path);
            out.push(Row {
                path: path.clone(),
                depth,
                label: node.label.clone(),
                detail: node.detail.clone().filter(|detail| !detail.is_empty()),
                state: node.state,
                line: node.line,
                has_children: !children.is_empty(),
                expanded,
                tooltip: describe(node),
            });
            if expanded {
                walk(children, Some(&path), depth + 1, collapsed, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, None, 0, collapsed, &mut out);
    out
}

/// The nodes of an answer; none of them for anything that is not a list (SR Linux has no
/// tree).
pub fn nodes_of(answer: Value) -> Vec<SrInventoryNode> {
    serde_json::from_value(answer).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn inventory() -> Vec<SrInventoryNode> {
        nodes_of(json!([
            {"label": "Hardware", "line": -1, "children": [
                {"label": "Card 1", "kind": "card", "line": -1,
                 "attrs": {"id": "1", "title": "Card 1", "card-type": "iom-1"},
                 "children": [
                    {"label": "1/1/c1", "kind": "port", "state": "up", "line": 2, "detail": "uplink",
                     "attrs": {"id": "1/1/c1", "title": "Port 1/1/c1", "description": "uplink", "mtu": 9000}}
                 ]}
            ]},
            {"label": "Services", "line": -1, "children": [
                {"label": "vprn 10", "state": "down", "line": 40}
            ]}
        ]))
    }

    #[test]
    fn a_tooltip_names_what_is_known_of_a_node() {
        let nodes = inventory();
        let card = &nodes[0].children.as_ref().unwrap()[0];
        assert_eq!(describe(card), "Card 1\nType: iom-1");
        let port = &card.children.as_ref().unwrap()[0];
        assert_eq!(
            describe(port),
            "Port 1/1/c1\nDescription: uplink\nMTU: 9000\nAdmin state: enabled"
        );
        let service = &nodes[1].children.as_ref().unwrap()[0];
        assert_eq!(describe(service), "vprn 10\nAdmin state: disabled");
    }

    #[test]
    fn rows_leave_out_what_a_collapsed_node_holds() {
        let nodes = inventory();
        let all = rows(&nodes, &HashSet::new());
        let labels: Vec<(&str, usize)> = all
            .iter()
            .map(|row| (row.label.as_str(), row.depth))
            .collect();
        assert_eq!(
            labels,
            [
                ("Hardware", 0),
                ("Card 1", 1),
                ("1/1/c1", 2),
                ("Services", 0),
                ("vprn 10", 1)
            ]
        );
        assert_eq!(all[1].path, "0:Hardware/0:Card 1");
        assert!(all[1].has_children && all[1].expanded);
        assert_eq!((all[2].line, all[2].detail.as_deref()), (2, Some("uplink")));
        let collapsed = HashSet::from(["0:Hardware/0:Card 1".to_string()]);
        let some = rows(&nodes, &collapsed);
        let labels: Vec<&str> = some.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, ["Hardware", "Card 1", "Services", "vprn 10"]);
        assert!(!some[1].expanded);
    }

    #[test]
    fn anything_but_a_list_is_no_tree() {
        assert!(nodes_of(Value::Null).is_empty());
        assert!(nodes_of(json!({"label": "x"})).is_empty());
    }
}
