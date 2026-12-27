//! Go to path (`client/src/components/sr-language/SrGoToPathDialog.tsx`): jump to a path
//! written flat, as `/configure router "Base" interface "system"`, in a file written in
//! braces: the way large configs are read.

use muxus_ui::widgets::autocomplete::fold;
use serde::Deserialize;
use serde_json::Value;

/// A large config holds tens of thousands of paths: the list shows the first matches.
pub const MATCH_LIMIT: usize = 200;

/// A configured path and the line (zero-based) it is on.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PathEntry {
    pub line: i32,
    pub path: String,
}

/// The paths of an answer, one entry per path: the first line it is on.
pub fn unique_paths(answer: Option<Value>) -> Vec<PathEntry> {
    let entries: Vec<PathEntry> = answer
        .and_then(|answer| serde_json::from_value(answer).ok())
        .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .filter(|entry| seen.insert(entry.path.clone()))
        .collect()
}

/// The first paths that hold what was typed, whatever its case and its accents (MUI's
/// `createFilterOptions` with a limit; it does not trim).
pub fn matching<'a>(paths: &'a [PathEntry], input: &str) -> Vec<&'a PathEntry> {
    let needle = fold(input);
    paths
        .iter()
        .filter(|entry| fold(&entry.path).contains(&needle))
        .take(MATCH_LIMIT)
        .collect()
}

/// The entry of a path typed in full.
pub fn known<'a>(paths: &'a [PathEntry], input: &str) -> Option<&'a PathEntry> {
    let typed = input.trim();
    paths.iter().find(|entry| entry.path == typed)
}

/// The line srpls found for a path; none when the file has no such path.
pub fn found_line(answer: &Value) -> Option<i32> {
    let line = answer.get("line")?.as_i64()?;
    (line >= 0).then_some(line as i32)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn each_path_is_listed_once_at_its_first_line() {
        let paths = unique_paths(Some(json!([
            {"line": 1, "path": "/configure"},
            {"line": 2, "path": "/configure port 1/1/c1"},
            {"line": 9, "path": "/configure port 1/1/c1"},
            {"line": 3, "path": "/configure port 1/1/c1 admin-state"}
        ])));
        assert_eq!(paths.len(), 3);
        assert_eq!(
            paths[1],
            PathEntry {
                line: 2,
                path: "/configure port 1/1/c1".into()
            }
        );
        assert!(unique_paths(None).is_empty());
        assert!(unique_paths(Some(Value::Null)).is_empty());
    }

    #[test]
    fn typing_narrows_the_list_and_a_whole_path_is_known() {
        let paths = unique_paths(Some(json!([
            {"line": 1, "path": "/configure"},
            {"line": 2, "path": "/configure port 1/1/c1"},
            {"line": 3, "path": "/configure router \"Base\""}
        ])));
        let found: Vec<i32> = matching(&paths, "PORT")
            .iter()
            .map(|entry| entry.line)
            .collect();
        assert_eq!(found, [2]);
        assert_eq!(matching(&paths, "").len(), 3);
        assert_eq!(
            known(&paths, "  /configure port 1/1/c1 ").map(|entry| entry.line),
            Some(2)
        );
        assert_eq!(known(&paths, "/configure port"), None);
        let many: Vec<PathEntry> = (0..500)
            .map(|line| PathEntry {
                line,
                path: format!("/configure x {line}"),
            })
            .collect();
        assert_eq!(matching(&many, "x").len(), MATCH_LIMIT);
    }

    #[test]
    fn a_line_below_zero_is_no_such_path() {
        assert_eq!(found_line(&json!({"exact": true, "line": 4})), Some(4));
        assert_eq!(found_line(&json!({"exact": false, "line": -1})), None);
        assert_eq!(found_line(&Value::Null), None);
    }
}
