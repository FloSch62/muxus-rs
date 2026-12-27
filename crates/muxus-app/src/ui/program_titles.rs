//! The name the far end gives a tab (`attachProgramTitle` of `terminal/program-title.ts` and
//! its use in `components/terminal/terminal-session.ts`): a Telnet or SSH session opened by
//! its address is called what its console server or its shell's prompt says it is. The
//! titles are taken up at most every 200ms, the last one, and the name of a session is
//! forgotten when the next one of the tab starts to speak.

use std::collections::HashMap;

use muxus_app::model::SessionProfile;
use muxus_app::state::tab_titles::takes_program_title;
use muxus_app::state::tabs::TabPatch;
use muxus_term::program_title::{
    PROGRAM_TITLE_INTERVAL, ProgramTitles, TitleSession, name_from_title,
};
use muxus_ui::gpui_kit::{Context, Task};

use crate::ui::shell::AppShell;

/// The titles of one terminal that wait to be taken up.
#[derive(Default)]
struct TitleWatch {
    titles: ProgramTitles,
    /// The view whose titles these are: a reconnect replaces it.
    generation: u64,
    _timer: Option<Task<()>>,
}

/// The titles the terminals of a window set, by tab.
#[derive(Default)]
pub struct ProgramTitleState {
    watches: HashMap<String, TitleWatch>,
}

impl AppShell {
    /// A program set the title of a tab's terminal (`term.onTitleChange`).
    pub(crate) fn on_program_title(&mut self, tab_id: &str, title: &str, cx: &mut Context<Self>) {
        let Some(generation) = self
            .terminals
            .get(tab_id)
            .map(|terminal| terminal.generation)
        else {
            return;
        };
        let watch = self
            .strip
            .titles
            .watches
            .entry(tab_id.to_owned())
            .or_default();
        if watch.generation != generation {
            // What a view that is gone was told is not this one's.
            *watch = TitleWatch {
                generation,
                ..Default::default()
            };
        }
        if !watch.titles.set(title) {
            return;
        }
        let tab = tab_id.to_owned();
        watch._timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PROGRAM_TITLE_INTERVAL).await;
            let _ = this.update(cx, |this, cx| this.program_title_due(&tab, generation, cx));
        }));
    }

    /// The titles of a terminal were collected for long enough: the last one names the tab,
    /// where the tab takes a name from the far end.
    fn program_title_due(&mut self, tab_id: &str, generation: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.tab(tab_id) else {
            self.strip.titles.watches.remove(tab_id);
            return;
        };
        let watch = self.strip.titles.watches.get_mut(tab_id);
        let Some(title) = watch
            .filter(|watch| watch.generation == generation)
            .and_then(|watch| watch.titles.take())
        else {
            return;
        };
        let kind = match &tab.profile {
            Some(SessionProfile::Ssh(_)) => TitleSession::Ssh,
            Some(SessionProfile::Telnet(_)) => TitleSession::Telnet,
            _ => return,
        };
        // Until the OpenSSH configuration is read an alias cannot be told from an address.
        let ssh = &self.catalog.ssh;
        let hosts = (!ssh.path.is_empty()).then_some(ssh.hosts.as_slice());
        if !takes_program_title(tab, hosts) {
            return;
        }
        if let Some(name) = name_from_title(kind, &title)
            && self.show_program_title(tab_id, Some(name).filter(|name| !name.is_empty()))
        {
            self.tabs_changed(cx);
        }
    }

    /// `showProgramTitle`: true when the tab is called something else now.
    fn show_program_title(&mut self, tab_id: &str, name: Option<String>) -> bool {
        if self
            .tabs
            .tab(tab_id)
            .is_none_or(|tab| tab.program_title == name)
        {
            return false;
        }
        self.tabs.update(
            tab_id,
            TabPatch {
                program_title: Some(name),
                ..Default::default()
            },
        );
        true
    }

    /// The first output of a session arrived. Only now is the name the far end of the last
    /// session gave the tab forgotten: while a host cannot be reached, its tab keeps its name.
    /// True when the tab is called something else now.
    pub(crate) fn session_output_began(&mut self, tab_id: &str) -> bool {
        if let Some(watch) = self.strip.titles.watches.get_mut(tab_id) {
            watch.titles.reset();
            watch._timer = None;
        }
        self.show_program_title(tab_id, None)
    }
}
