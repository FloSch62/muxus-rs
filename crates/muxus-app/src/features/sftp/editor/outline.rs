//! A file's outline: the symbols a language server names in it (Monaco's `DocumentSymbol`),
//! which Go to Symbol lists and sticky scroll keeps the lines of.

/// Monaco's `SymbolKind`, by its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolKind(pub u8);

impl SymbolKind {
    pub const FILE: Self = Self(0);
    pub const MODULE: Self = Self(1);
    pub const CLASS: Self = Self(4);
    pub const METHOD: Self = Self(5);
    pub const PROPERTY: Self = Self(6);
    pub const STRING: Self = Self(14);
    pub const STRUCT: Self = Self(22);
    /// The last kind Monaco knows.
    pub const TYPE_PARAMETER: Self = Self(25);

    /// The glyph of the kind (`SymbolKinds.toIcon`): the name of its codicon among the
    /// icons. A kind Monaco does not know is a property.
    pub fn icon(self) -> &'static str {
        match self.0 {
            0 => "CodiconSymbolFile",
            1..=3 | 18 => "CodiconSymbolNamespace",
            4 => "CodiconSymbolClass",
            5 | 8 | 11 => "CodiconSymbolMethod",
            7 => "CodiconSymbolField",
            9 => "CodiconSymbolEnum",
            10 => "CodiconSymbolInterface",
            12 => "CodiconSymbolVariable",
            13 => "CodiconSymbolConstant",
            14 => "CodiconSymbolString",
            15 => "CodiconSymbolNumeric",
            16 | 20 => "CodiconSymbolBoolean",
            17 => "CodiconSymbolArray",
            19 => "CodiconSymbolKey",
            21 => "CodiconSymbolEnumMember",
            22 => "CodiconSymbolStructure",
            23 => "CodiconSymbolEvent",
            24 => "CodiconSymbolOperator",
            25 => "CodiconSymbolParameter",
            _ => "CodiconSymbolProperty",
        }
    }

    /// The heading of the kind's group when Go to Symbol sorts by kind ("@:"), for `count`
    /// symbols.
    pub fn group_label(self, count: usize) -> String {
        format!("{} ({count})", self.group_name())
    }

    /// The heading with the count's place still in it, as Monaco compares the headings.
    pub fn group_label_template(self) -> String {
        format!("{} ({{0}})", self.group_name())
    }

    fn group_name(self) -> &'static str {
        match self.0 {
            0 => "files",
            1 => "modules",
            2 => "namespaces",
            3 => "packages",
            4 => "classes",
            5 => "methods",
            7 => "fields",
            8 => "constructors",
            9 => "enumerations",
            10 => "interfaces",
            11 => "functions",
            12 => "variables",
            13 => "constants",
            14 => "strings",
            15 => "numbers",
            16 => "booleans",
            17 => "arrays",
            18 => "objects",
            19 => "keys",
            21 => "enumeration members",
            22 => "structs",
            23 => "events",
            24 => "operators",
            25 => "type parameters",
            _ => "properties",
        }
    }
}

/// A place in the text as a language server counts it: a zero-based line and the bytes
/// into it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub line: usize,
    pub column: usize,
}

/// One symbol of the outline, with the symbols inside it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub detail: String,
    pub kind: u8,
    /// All of it, from its first character to its last.
    pub range: (Place, Place),
    /// What names it: where the cursor goes.
    pub selection: (Place, Place),
    pub children: Vec<Symbol>,
}

/// A symbol in the list Go to Symbol shows: on its own, with the name of what it is in.
#[derive(Clone, Debug, PartialEq)]
pub struct ListedSymbol {
    pub name: String,
    pub detail: String,
    pub kind: SymbolKind,
    pub container: String,
    pub range: (Place, Place),
    pub selection: (Place, Place),
}

/// The outline as one list in the order of the text (`OutlineModel.asListOfDocumentSymbols`):
/// by where a symbol starts, and of two that start together the one that ends later first.
pub fn listed(symbols: &[Symbol]) -> Vec<ListedSymbol> {
    fn flatten(bucket: &mut Vec<ListedSymbol>, entries: &[Symbol], container: &str) {
        for entry in entries {
            bucket.push(ListedSymbol {
                name: entry.name.clone(),
                detail: entry.detail.clone(),
                kind: SymbolKind(entry.kind),
                container: container.to_string(),
                range: entry.range,
                selection: entry.selection,
            });
            flatten(bucket, &entry.children, &entry.name);
        }
    }
    let mut roots: Vec<&Symbol> = symbols.iter().collect();
    roots.sort_by_key(|symbol| symbol.range.0);
    let mut bucket = Vec::new();
    for root in roots {
        flatten(&mut bucket, std::slice::from_ref(root), "");
    }
    bucket.sort_by(|a, b| a.range.0.cmp(&b.range.0).then(b.range.1.cmp(&a.range.1)));
    bucket
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(name: &str, lines: (usize, usize), children: Vec<Symbol>) -> Symbol {
        let range = (
            Place {
                line: lines.0,
                column: 0,
            },
            Place {
                line: lines.1,
                column: 0,
            },
        );
        Symbol {
            name: name.into(),
            kind: 22,
            range,
            selection: range,
            children,
            ..Symbol::default()
        }
    }

    #[test]
    fn the_list_is_in_the_order_of_the_text_with_what_holds_each() {
        let outline = [
            symbol("log", (9, 12), vec![]),
            symbol(
                "configure",
                (1, 8),
                vec![
                    symbol("router Base", (5, 7), vec![symbol("bgp", (6, 6), vec![])]),
                    symbol("port 1/1/c1", (2, 4), vec![]),
                ],
            ),
        ];
        let list: Vec<(String, String)> = listed(&outline)
            .into_iter()
            .map(|symbol| (symbol.name, symbol.container))
            .collect();
        let named = |name: &str, container: &str| (name.to_string(), container.to_string());
        assert_eq!(
            list,
            [
                named("configure", ""),
                named("port 1/1/c1", "configure"),
                named("router Base", "configure"),
                named("bgp", "router Base"),
                named("log", ""),
            ]
        );
    }

    #[test]
    fn a_kind_has_monacos_glyph_and_heading() {
        assert_eq!(SymbolKind::STRUCT.icon(), "CodiconSymbolStructure");
        assert_eq!(SymbolKind::PROPERTY.icon(), "CodiconSymbolProperty");
        assert_eq!(SymbolKind(11).icon(), "CodiconSymbolMethod");
        assert_eq!(SymbolKind(99).icon(), "CodiconSymbolProperty");
        assert_eq!(SymbolKind::STRUCT.group_label(3), "structs (3)");
        assert_eq!(SymbolKind::PROPERTY.group_label(12), "properties (12)");
    }
}
