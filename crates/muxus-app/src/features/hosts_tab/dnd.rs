//! Where a drag over the hosts tab lands, worked out from the boxes on screen
//! so the line that is drawn is exactly where the drop lands. Port of
//! `hitTest` in `components/hosts/useHostsDnd.ts`.

use super::navigation::ItemRect;
use super::sections::SectionDropTarget;

/// How far from the top or bottom edge a drag starts scrolling the list.
pub const SCROLL_EDGE: f32 = 56.;
pub const SCROLL_STEP: f32 = 18.;

/// Cards flow in a grid and take a vertical line; table rows take a horizontal one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostsLayout {
    Cards,
    Rows,
}

/// A section as painted: its box and the boxes of its hosts, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SectionBoxes {
    pub key: String,
    pub rect: ItemRect,
    pub items: Vec<(String, ItemRect)>,
}

/// Where the insertion line is drawn, relative to the content's origin.
pub type DropIndicator = ItemRect;

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub target: SectionDropTarget,
    pub indicator: Option<DropIndicator>,
}

/// The section under the pointer and the place among its hosts the pointer is
/// closest to. `origin` is the top-left of the content the line is drawn in.
pub fn hit_test(
    sections: &[SectionBoxes],
    origin: (f32, f32),
    x: f32,
    y: f32,
    layout: HostsLayout,
) -> Option<Hit> {
    let section = sections
        .iter()
        .find(|section| y >= section.rect.top && y <= section.rect.bottom())?;
    let section_key = section.key.clone();
    let items = &section.items;
    let (Some(first), Some(last)) = (items.first(), items.last()) else {
        return Some(Hit {
            target: SectionDropTarget {
                section_key,
                before_key: None,
            },
            indicator: None,
        });
    };
    let (origin_left, origin_top) = origin;

    if layout == HostsLayout::Rows {
        let next = items
            .iter()
            .find(|(_, rect)| y < rect.top + rect.height / 2.);
        let edge = next.map_or(last.1.bottom(), |(_, rect)| rect.top);
        return Some(Hit {
            target: SectionDropTarget {
                section_key,
                before_key: next.map(|(key, _)| key.clone()),
            },
            indicator: Some(ItemRect {
                left: first.1.left - origin_left,
                top: edge - origin_top - 1.,
                width: first.1.width,
                height: 2.,
            }),
        });
    }

    // Cards wrap: find the row of cards the pointer is level with, then the gap
    // in that row it is nearest to.
    let mut rows: Vec<Vec<&(String, ItemRect)>> = Vec::new();
    for item in items {
        match rows.last_mut() {
            Some(row) if (row[0].1.top - item.1.top).abs() < 2. => row.push(item),
            _ => rows.push(vec![item]),
        }
    }
    let level = rows
        .iter()
        .position(|row| y <= row[0].1.bottom() + 4.)
        .unwrap_or(rows.len() - 1);
    let row = &rows[level];
    let gap = if row.len() > 1 {
        row[1].1.left - row[0].1.right()
    } else {
        8.
    };
    if let Some((key, rect)) = row
        .iter()
        .map(|item| (&item.0, item.1))
        .find(|(_, rect)| x < rect.left + rect.width / 2.)
    {
        return Some(Hit {
            target: SectionDropTarget {
                section_key,
                before_key: Some(key.clone()),
            },
            indicator: Some(ItemRect {
                left: rect.left - origin_left - gap / 2. - 1.,
                top: rect.top - origin_top,
                width: 2.,
                height: rect.height,
            }),
        });
    }
    // Past the last card of a row: before the first card of the next one.
    let last = row[row.len() - 1].1;
    Some(Hit {
        target: SectionDropTarget {
            section_key,
            before_key: rows.get(level + 1).map(|next| next[0].0.clone()),
        },
        indicator: Some(ItemRect {
            left: last.right() - origin_left + gap / 2. - 1.,
            top: last.top - origin_top,
            width: 2.,
            height: last.height,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: f32, top: f32, width: f32, height: f32) -> ItemRect {
        ItemRect {
            left,
            top,
            width,
            height,
        }
    }

    fn card(key: &str, left: f32, top: f32) -> (String, ItemRect) {
        (key.into(), rect(left, top, 100., 52.))
    }

    fn sections() -> Vec<SectionBoxes> {
        vec![
            SectionBoxes {
                key: "lab".into(),
                rect: rect(0., 0., 400., 40.),
                items: Vec::new(),
            },
            SectionBoxes {
                key: "web".into(),
                rect: rect(0., 40., 400., 160.),
                // Two rows: a, b, c then d.
                items: vec![
                    card("a", 0., 80.),
                    card("b", 108., 80.),
                    card("c", 216., 80.),
                    card("d", 0., 140.),
                ],
            },
        ]
    }

    fn landing(hit: Option<Hit>) -> Option<(String, Option<String>)> {
        hit.map(|hit| (hit.target.section_key, hit.target.before_key))
    }

    #[test]
    fn an_empty_section_takes_the_drop_at_its_end_without_a_line() {
        let hit = hit_test(&sections(), (0., 0.), 10., 20., HostsLayout::Cards).unwrap();
        assert_eq!(hit.target.section_key, "lab");
        assert_eq!(hit.target.before_key, None);
        assert_eq!(hit.indicator, None);
        assert_eq!(
            hit_test(&sections(), (0., 0.), 10., 300., HostsLayout::Cards),
            None
        );
    }

    #[test]
    fn cards_land_in_the_gap_nearest_the_pointer_on_its_row() {
        let at = |x, y| landing(hit_test(&sections(), (0., 0.), x, y, HostsLayout::Cards));
        let web = |before: Option<&str>| Some(("web".to_string(), before.map(Into::into)));
        assert_eq!(at(10., 100.), web(Some("a")));
        assert_eq!(at(170., 100.), web(Some("c")));
        // Past the last card of the first row: before the first of the next.
        assert_eq!(at(390., 100.), web(Some("d")));
        assert_eq!(at(390., 160.), web(None));
        // Above the first row (the heading) counts as that row.
        assert_eq!(at(10., 50.), web(Some("a")));
        let hit = hit_test(&sections(), (0., 40.), 170., 100., HostsLayout::Cards).unwrap();
        assert_eq!(hit.indicator, Some(rect(211., 40., 2., 52.)));
    }

    #[test]
    fn rows_land_before_the_first_row_below_the_pointers_middle() {
        let rows = vec![SectionBoxes {
            key: "web".into(),
            rect: rect(0., 0., 400., 100.),
            items: vec![
                ("a".into(), rect(0., 32., 400., 32.)),
                ("b".into(), rect(0., 64., 400., 32.)),
            ],
        }];
        let hit = hit_test(&rows, (0., 0.), 5., 70., HostsLayout::Rows).unwrap();
        assert_eq!(hit.target.before_key.as_deref(), Some("b"));
        assert_eq!(hit.indicator, Some(rect(0., 63., 400., 2.)));
        let hit = hit_test(&rows, (0., 0.), 5., 90., HostsLayout::Rows).unwrap();
        assert_eq!(hit.target.before_key, None);
        assert_eq!(hit.indicator, Some(rect(0., 95., 400., 2.)));
    }
}
