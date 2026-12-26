//! What checking SR configs keeps on this computer
//! (`client/src/components/sr-language/SrLanguageDownloads.tsx`): the srpls program, the YANG
//! models of each release (removable), and the servers running now. The settings mount
//! [`SrLanguageDownloads`] under "Downloaded for checking".

use std::time::Duration;

use muxus_core::sr_language::{SrInstalledModels, SrLanguageId, SrLanguageStatus};
use muxus_session::Backend;
use muxus_ui::gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Render, SharedString, Styled, Task, Window,
    div, px,
};
use muxus_ui::theme::ActiveTheme;
use muxus_ui::widgets::Chip;
use muxus_ui::widgets::typography::{body2, caption, para, text};

/// The settings look again this often while they are open.
pub const REFRESH: Duration = Duration::from_secs(5);

pub fn megabytes(bytes: u64) -> String {
    format!("{} MB", (bytes as f64 / 1024. / 1024.).round())
}

/// What is known of the srpls program, and of the servers that run.
pub fn server_text(status: &SrLanguageStatus) -> String {
    let version = &status.server_version;
    let program = if !status.supported {
        "srpls has no build for this computer.".to_string()
    } else if status.server_installed {
        format!("srpls {version} is downloaded.")
    } else if let Some(previous) = status.previous_version.as_deref().filter(|v| !v.is_empty()) {
        format!(
            "srpls {previous} is downloaded: {version} replaces it the next time an SR config opens."
        )
    } else {
        format!(
            "srpls {version} is not downloaded yet: the editor offers it when an SR config opens."
        )
    };
    let running: Vec<String> = SrLanguageId::ALL
        .into_iter()
        .filter_map(|language| {
            let server = status.running.get(language).as_ref()?;
            let memory = match server.memory_bytes {
                Some(bytes) if bytes > 0 => format!(", {} of memory", megabytes(bytes)),
                _ => String::new(),
            };
            Some(format!("{} running{memory}", language.label()))
        })
        .collect();
    if running.is_empty() {
        program
    } else {
        format!("{program} {}.", running.join("; "))
    }
}

/// What the chip of a release's models says.
pub fn model_label(model: &SrInstalledModels) -> String {
    format!("{} · {}", model.version, megabytes(model.bytes))
}

pub fn models_note(status: &SrLanguageStatus) -> String {
    format!(
        "Models are kept in {}, which the Nokia SR VS Code extension uses too.",
        status.models_directory
    )
}

enum Known {
    Reading,
    Failed,
    Status(Box<SrLanguageStatus>),
}

/// The view of the settings.
pub struct SrLanguageDownloads {
    backend: Backend,
    known: Known,
    removing: bool,
    _refresh: Task<()>,
}

impl SrLanguageDownloads {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let refresh = cx.spawn(async move |this, cx| {
            loop {
                let Ok(read) = this.update(cx, |this, cx| this.read(cx)) else {
                    return;
                };
                read.await;
                cx.background_executor().timer(REFRESH).await;
            }
        });
        Self {
            backend,
            known: Known::Reading,
            removing: false,
            _refresh: refresh,
        }
    }

    /// What was read last; none while the first answer is out or after one failed.
    pub fn status(&self) -> Option<&SrLanguageStatus> {
        match &self.known {
            Known::Status(status) => Some(status),
            _ => None,
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let ask = self.backend.sr_language_status();
        cx.spawn(async move |this, cx| {
            let answer = ask.await;
            let _ = this.update(cx, |this, cx| {
                this.known = match answer {
                    Ok(status) => Known::Status(Box::new(status)),
                    Err(_) => Known::Failed,
                };
                cx.notify();
            });
        })
    }

    /// Remove the models of a release; they download again when a file asks for them.
    pub fn remove(&mut self, language: SrLanguageId, version: String, cx: &mut Context<Self>) {
        if self.removing {
            return;
        }
        self.removing = true;
        let remove = self
            .backend
            .sr_language_remove_models(language.as_str(), &version);
        cx.spawn(async move |this, cx| {
            let _ = remove.await;
            let Ok(read) = this.update(cx, |this, cx| {
                this.removing = false;
                cx.notify();
                this.read(cx)
            }) else {
                return;
            };
            read.await;
        })
        .detach();
        cx.notify();
    }
}

impl Render for SrLanguageDownloads {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let p = theme.palette;
        let status = match &self.known {
            Known::Failed => {
                return text(
                    "Could not read what is downloaded.",
                    body2(),
                    p.text.secondary,
                )
                .into_any_element();
            }
            Known::Reading => {
                return text("Reading…", body2(), p.text.secondary).into_any_element();
            }
            Known::Status(status) => status,
        };
        let mut column = div().flex().flex_col().gap(px(8.)).child(para(
            server_text(status),
            body2(),
            p.text.secondary,
        ));
        for language in SrLanguageId::ALL {
            let models = status.models.get(language);
            let mut row = div().flex().items_center().flex_wrap().gap(px(6.)).child(
                div()
                    .min_w(px(72.))
                    .child(text(language.label(), body2(), p.text.primary)),
            );
            if models.is_empty() {
                row = row.child(text("No models", body2(), p.text.secondary));
            }
            let chips: Vec<AnyElement> = models
                .iter()
                .map(|model| {
                    let version = model.version.clone();
                    let id = SharedString::from(format!(
                        "sr-models-{}-{}",
                        language.as_str(),
                        model.version
                    ));
                    let mut chip = Chip::new(model_label(model));
                    if self.removing {
                        chip = chip.opacity(theme.palette.action.disabled_opacity);
                    } else {
                        chip = chip.on_delete(
                            id,
                            "CancelRounded",
                            None,
                            cx.listener(move |this, _, _, cx| {
                                this.remove(language, version.clone(), cx);
                            }),
                        );
                    }
                    chip.into_any_element()
                })
                .collect();
            column = column.child(row.children(chips));
        }
        column
            .child(para(models_note(status), caption(), p.text.secondary))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn status(value: serde_json::Value) -> SrLanguageStatus {
        let mut whole = json!({
            "serverVersion": "0.1.8",
            "serverInstalled": false,
            "supported": true,
            "modelsDirectory": "/home/me/.srpls/models",
            "models": {"sros": [], "srlinux": []},
            "running": {"sros": null, "srlinux": null}
        });
        for (key, value) in value.as_object().unwrap() {
            whole[key] = value.clone();
        }
        serde_json::from_value(whole).unwrap()
    }

    #[test]
    fn the_program_is_told_as_it_is_on_this_computer() {
        assert_eq!(
            server_text(&status(json!({"supported": false}))),
            "srpls has no build for this computer."
        );
        assert_eq!(
            server_text(&status(json!({"serverInstalled": true}))),
            "srpls 0.1.8 is downloaded."
        );
        assert_eq!(
            server_text(&status(json!({"previousVersion": "0.1.7"}))),
            "srpls 0.1.7 is downloaded: 0.1.8 replaces it the next time an SR config opens."
        );
        assert_eq!(
            server_text(&status(json!({}))),
            "srpls 0.1.8 is not downloaded yet: the editor offers it when an SR config opens."
        );
    }

    #[test]
    fn running_servers_follow_with_their_memory() {
        let text = server_text(&status(json!({
            "serverInstalled": true,
            "running": {
                "sros": {"pid": 7, "memoryBytes": 536_870_912u64},
                "srlinux": {"pid": 8}
            }
        })));
        assert_eq!(
            text,
            "srpls 0.1.8 is downloaded. SR OS running, 512 MB of memory; SR Linux running."
        );
    }

    #[test]
    fn models_are_named_with_their_size_in_whole_megabytes() {
        assert_eq!(megabytes(0), "0 MB");
        assert_eq!(megabytes(1_572_864), "2 MB");
        assert_eq!(megabytes(1_500_000), "1 MB");
        let model = SrInstalledModels {
            version: "25.10.R1".into(),
            bytes: 6_400_000,
        };
        assert_eq!(model_label(&model), "25.10.R1 · 6 MB");
        assert_eq!(
            models_note(&status(json!({}))),
            "Models are kept in /home/me/.srpls/models, which the Nokia SR VS Code extension uses too."
        );
    }
}
