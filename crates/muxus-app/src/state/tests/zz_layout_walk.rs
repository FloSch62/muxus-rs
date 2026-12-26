//! tests/unit/client/zz-layout-walk.test.ts
//!
//! The walk draws from the generator the upstream test seeds for each of its 400 sequences
//! (mulberry32), so it takes the same steps here.

use std::collections::HashSet;

use super::fixtures::*;
use crate::state::pane_actions::choose_pane;
use crate::state::tab_groups::{SplitRequest, workspace_group_focus, workspace_root};
use crate::state::tab_state::TabsState;
use crate::state::workspace_layout::{
    PANE_DIRECTIONS, PaneTool, PersistableTab, RestoreWorkspaceOptions, WorkspaceLayout,
    panes_in_order, serialize_workspace,
};
use crate::state::workspace_snapshot::persistable_tab;

fn saved(state: &TabsState) -> WorkspaceLayout {
    let groups = state.groups.as_deref().expect("the one shared strip");
    let sessions: Vec<PersistableTab> = state
        .tabs
        .iter()
        .filter(|tab| tab.profile.is_some() && tab.tool != Some(PaneTool::New))
        .filter_map(persistable_tab)
        .collect();
    let root = workspace_root(groups, &state.root, state.stage.as_ref(), None);
    let mut layout = serialize_workspace(&root, &sessions, &state.active_pane_id, None);
    layout.group_focus = Some(workspace_group_focus(groups, state.stage.as_ref(), None));
    reread(&layout)
}

/// `random(seed)` of the upstream test.
struct Random(u32);

impl Random {
    /// The next number, from zero up to one.
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let seed = self.0;
        let mut t = (seed ^ (seed >> 15)).wrapping_mul(1 | seed);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    /// `Math.floor(rand() * count)`
    fn below(&mut self, count: usize) -> usize {
        (self.next() * count as f64).floor() as usize
    }

    fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        let index = self.below(items.len());
        items[index].clone()
    }
}

/// The last steps of a walk, for the message of a check that fails.
fn trace(log: &[String]) -> String {
    log[log.len().saturating_sub(12)..].join("\n")
}

// This runs after each of 20,000 actions. Only build a trace if a check fails.
fn check(state: &TabsState) -> Result<(), String> {
    let tabs = &state.tabs;
    if tabs.is_empty() {
        return Ok(());
    }
    let ensure = |holds: bool, message: &dyn Fn() -> String| {
        if holds { Ok(()) } else { Err(message()) }
    };
    let groups = state.groups.as_deref();
    ensure(groups.map(<[_]>::len) == Some(tabs.len()), &|| {
        "one pane per tab".to_owned()
    })?;
    let panes: HashSet<&str> = tabs.iter().map(|tab| tab.pane_id.as_str()).collect();
    ensure(panes.len() == tabs.len(), &|| {
        "pane ids are unique".to_owned()
    })?;
    for tab in tabs {
        let group = groups.and_then(|groups| groups.iter().find(|item| item.key == tab.id));
        ensure(
            group.is_some_and(|group| {
                group.focused == tab.id
                    && group.root.id == tab.pane_id
                    && group.root.active_tab_id.as_deref() == Some(tab.id.as_str())
            }),
            &|| format!("tab {} has its pane", tab.id),
        )?;
    }
    let Some(stage) = state.stage.as_ref() else {
        return Err("something is on screen".to_owned());
    };
    let slots: Vec<&str> = panes_in_order(stage)
        .into_iter()
        .map(|leaf| leaf.id.as_str())
        .collect();
    let distinct: HashSet<&str> = slots.iter().copied().collect();
    ensure(distinct.len() == slots.len(), &|| {
        "no tab is on screen twice".to_owned()
    })?;
    for id in &slots {
        ensure(tabs.iter().any(|tab| tab.id == *id), &|| {
            format!("slot {id} is an open tab")
        })?;
    }
    let canvas: Vec<Option<&str>> = panes_in_order(&state.root)
        .into_iter()
        .map(|leaf| leaf.active_tab_id.as_deref())
        .collect();
    let staged: Vec<Option<&str>> = slots.iter().map(|id| Some(*id)).collect();
    ensure(canvas == staged, &|| {
        format!("the canvas shows the stage: {canvas:?} is not {staged:?}")
    })?;
    ensure(
        state
            .active_id
            .as_deref()
            .is_some_and(|active| slots.contains(&active)),
        &|| "the tab in focus is on screen".to_owned(),
    )?;
    let focused = tabs
        .iter()
        .find(|tab| Some(tab.id.as_str()) == state.active_id.as_deref())
        .map(|tab| tab.pane_id.as_str());
    ensure(focused == Some(state.active_pane_id.as_str()), &|| {
        "the pane in focus is that tab’s".to_owned()
    })?;
    if let Some(zoomed) = &state.zoomed_pane_id {
        ensure(*zoomed == state.active_pane_id, &|| {
            "a pane that fills the window is the one in focus".to_owned()
        })?;
    }
    Ok(())
}

#[test]
fn keeps_every_tab_placeable_through_any_sequence_of_actions() {
    let mut state = grouped();
    let mut drops = 0;
    let mut most = 0;
    let mut zoomed_drops = 0;
    for seed in 1..=400 {
        state.restore(
            &WorkspaceLayout::default(),
            RestoreWorkspaceOptions::default(),
        );
        state.set_grouped(true);
        let mut rand = Random(seed);
        let mut log: Vec<String> = vec![format!("seed {seed}")];
        for step in 0..50 {
            let tabs = state.tabs.clone();
            let active_id = state.active_id.clone().unwrap_or_default();
            let on_screen: Vec<String> = state.stage.as_ref().map_or_else(Vec::new, |stage| {
                panes_in_order(stage)
                    .into_iter()
                    .map(|leaf| leaf.id.clone())
                    .collect()
            });
            let action = if tabs.is_empty() { 0 } else { rand.below(15) };
            let name = rand.pick(&["a", "b", "c"]);
            let tab = (!tabs.is_empty()).then(|| rand.pick(&tabs));
            let tab_id = tab.map(|tab| tab.id).unwrap_or_default();
            let direction = rand.pick(&PANE_DIRECTIONS);
            let pane_of_tab = |id: &str| {
                tabs.iter()
                    .find(|item| item.id == id)
                    .map(|item| item.pane_id.clone())
            };
            match action {
                0 => {
                    log.push(format!("open {name}"));
                    state.open_pane(host(name), None, None, None);
                }
                1 => {
                    log.push(format!("open {name} {} of focus", direction.as_str()));
                    let split = SplitRequest {
                        source: active_id.clone(),
                        direction,
                    };
                    state.open_pane(host(name), None, Some(split), None);
                }
                2 => {
                    log.push(format!("close {tab_id}"));
                    state.close(&tab_id);
                }
                3 | 4 => {
                    log.push(format!("click {tab_id}"));
                    state.activate(&tab_id);
                }
                5 => {
                    let id = rand.pick(&on_screen);
                    log.push(format!("focus pane of {id}"));
                    state.focus_pane(&pane_of_tab(&id).expect("the tab on screen"));
                }
                6..=8 => {
                    let beside_id = rand.pick(&on_screen);
                    if beside_id != tab_id {
                        let beside = pane_of_tab(&beside_id).expect("the tab on screen");
                        log.push(format!(
                            "drop {tab_id} {} of {beside_id}",
                            direction.as_str()
                        ));
                        drops += 1;
                        if state.zoomed_pane_id.is_some() {
                            zoomed_drops += 1;
                        }
                        most = most.max(tabs.len());
                        assert!(
                            state.place_tab_beside(&tab_id, &beside, direction),
                            "the drop lands\n{}",
                            trace(&log)
                        );
                        let now: Vec<&str> = state.stage.as_ref().map_or_else(Vec::new, |stage| {
                            panes_in_order(stage)
                                .into_iter()
                                .map(|leaf| leaf.id.as_str())
                                .collect()
                        });
                        assert!(
                            now.contains(&tab_id.as_str()) && now.contains(&beside_id.as_str()),
                            "both are on screen\n{}",
                            trace(&log)
                        );
                    }
                }
                9 => {
                    let id = rand.pick(&on_screen);
                    log.push(format!("hide {id}"));
                    state.hide_panes(&[&id]);
                }
                10 => {
                    log.push(format!("show alone {tab_id}"));
                    state.show_alone(&[&tab_id]);
                }
                11 => {
                    log.push("zoom".to_owned());
                    state.toggle_zoom(None);
                }
                12 => {
                    log.push("reload".to_owned());
                    let layout = saved(&state);
                    state.restore(&layout, RestoreWorkspaceOptions::default());
                }
                13 => {
                    log.push(format!("ask {} of focus", direction.as_str()));
                    choose_pane(&mut state, Some(&active_id), direction);
                    let asking = state
                        .tabs
                        .iter()
                        .find(|item| {
                            Some(item.id.as_str()) == state.active_id.as_deref()
                                && item.tool == Some(PaneTool::New)
                        })
                        .cloned();
                    if let Some(asking) = asking
                        && rand.next() < 0.6
                    {
                        log.push(format!("fill with {name}"));
                        let split = SplitRequest {
                            source: asking
                                .new_pane
                                .as_ref()
                                .map_or_else(|| active_id.clone(), |new| new.source.clone()),
                            direction,
                        };
                        state.open_pane(host(name), None, Some(split), Some(&asking.id));
                    }
                }
                _ => {
                    log.push("close pane in focus".to_owned());
                    let pane = state.active_pane_id.clone();
                    state.close_pane(&pane);
                }
            }
            if let Err(cause) = check(&state) {
                panic!(
                    "Layout failed at seed {seed}, step {step}: {cause}\n{}",
                    trace(&log)
                );
            }
        }
    }
    assert!(drops > 1000, "{drops} drops");
    assert!(
        zoomed_drops > 50,
        "{zoomed_drops} drops with a pane that fills the window"
    );
    assert!(most > 8, "{most} tabs at most");
}
