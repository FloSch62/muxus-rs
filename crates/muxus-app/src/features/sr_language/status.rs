//! What the editor's status bar says about an SR config file
//! (`client/src/components/sr-language/SrLanguageStatus.tsx`): the language, the release it
//! is checked against, and what the language server is doing.

use muxus_core::sr_language::{
    SrConfigFormat, SrDocumentState, SrDownloadWhat, SrLanguageId, SrServerState, SrServerStatus,
};

/// About what one release's models cost to download, for the offer.
pub fn model_download(language: SrLanguageId) -> &'static str {
    match language {
        SrLanguageId::Sros => "6 MB",
        SrLanguageId::Srlinux => "1.5 MB",
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1024. / 1024.)
}

fn download_text(server: &SrServerState) -> Option<String> {
    let download = server.download.as_ref()?;
    let amount = match download.total {
        Some(total) if total > 0 => {
            format!(
                "{} %",
                (download.received as f64 / total as f64 * 100.).round()
            )
        }
        _ => megabytes(download.received),
    };
    Some(match download.what {
        SrDownloadWhat::Server => {
            let verb = if server.updating_from.is_some() {
                "Updating"
            } else {
                "Downloading"
            };
            format!("{verb} srpls {amount}")
        }
        SrDownloadWhat::Models => format!(
            "Downloading {} models {amount}",
            download.version.as_deref().unwrap_or("")
        ),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Ok,
    Warn,
    Busy,
}

/// The status bar item: its text, what its tooltip and menu explain, and its tone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub text: String,
    pub detail: String,
    pub tone: Tone,
}

fn summary(text: impl Into<String>, detail: impl Into<String>, tone: Tone) -> Summary {
    Summary {
        text: text.into(),
        detail: detail.into(),
        tone,
    }
}

pub fn summarize(
    language: SrLanguageId,
    enabled: bool,
    server: Option<&SrServerState>,
    document: Option<&SrDocumentState>,
) -> Summary {
    let label = language.label();
    if !enabled {
        return summary(
            label,
            "Checking SR configs is off in Settings.",
            Tone::Normal,
        );
    }
    let Some(server) = server else {
        return summary(label, "Connecting to the language server…", Tone::Busy);
    };
    if let Some(downloading) = download_text(server) {
        return summary(format!("{label} · {downloading}"), downloading, Tone::Busy);
    }
    match server.status {
        SrServerStatus::Unsupported => {
            return summary(label, "srpls has no build for this computer.", Tone::Normal);
        }
        SrServerStatus::Missing => {
            return summary(
                format!("{label} · Set up checking"),
                server.message.clone().unwrap_or_else(|| {
                    format!(
                        "Completions and checks against the YANG models of each {label} release need the srpls language server."
                    )
                }),
                if server.message.is_some() {
                    Tone::Warn
                } else {
                    Tone::Normal
                },
            );
        }
        SrServerStatus::Installing => {
            return match &server.updating_from {
                Some(from) => summary(
                    format!("{label} · Updating srpls…"),
                    format!("Downloading the srpls release this Muxus uses, in place of {from}."),
                    Tone::Busy,
                ),
                None => summary(
                    format!("{label} · Downloading srpls…"),
                    "Downloading srpls…",
                    Tone::Busy,
                ),
            };
        }
        SrServerStatus::Starting => {
            return summary(
                format!("{label} · Starting…"),
                "Starting srpls…",
                Tone::Busy,
            );
        }
        SrServerStatus::Failed => {
            return summary(
                format!("{label} · Checker stopped"),
                server
                    .message
                    .clone()
                    .unwrap_or_else(|| "srpls stopped.".to_string()),
                Tone::Warn,
            );
        }
        SrServerStatus::Running | SrServerStatus::Stopped => {}
    }
    let Some(document) = document else {
        return summary(label, "Waiting for srpls…", Tone::Busy);
    };
    if document.format == Some(SrConfigFormat::Classic) {
        return summary(
            format!("{label} classic CLI"),
            "Classic CLI: outline, folding and highlighting only, no checks against YANG models.",
            Tone::Normal,
        );
    }
    let version = document.version.as_deref().unwrap_or("");
    let models_loaded = document.models_loaded == Some(true);
    if document.loading_models == Some(true) {
        return summary(
            format!("{label} · Loading {version} models…"),
            format!("srpls is reading the {version} YANG models."),
            Tone::Busy,
        );
    }
    if document.finding_models == Some(true) && !models_loaded {
        return summary(
            format!("{label} · Finding {version} models…"),
            "Reading the releases Nokia published models for.",
            Tone::Busy,
        );
    }
    if !models_loaded {
        if version.is_empty() {
            return summary(label, "No release to check against: pick one.", Tone::Warn);
        }
        return summary(
            format!("{label} {version} · No models"),
            if document
                .download_version
                .as_deref()
                .is_some_and(|v| !v.is_empty())
            {
                format!("The YANG models of {version} are not on this computer.")
            } else {
                format!(
                    "Nokia published no YANG models for {version}, or the list could not be read."
                )
            },
            Tone::Warn,
        );
    }
    if let Some(loaded) = document.loaded_version.as_deref()
        && !loaded.is_empty()
        && loaded != version
    {
        return summary(
            format!("{label} {version} ({loaded} models)"),
            format!(
                "Checked with the models of {loaded}: those of {version} are not on this computer."
            ),
            Tone::Warn,
        );
    }
    let message = match server.message.as_deref() {
        Some(message) if !message.is_empty() => format!(" {message}"),
        _ => String::new(),
    };
    summary(
        format!("{label} {version}"),
        format!("Checked against the {version} YANG models.{message}"),
        Tone::Ok,
    )
}

/// The releases of the "Check against release…" menu: those on this computer and those Nokia
/// published, each once, newest first (numbers in them compared as numbers).
pub fn release_choices(installed: &[String], available: &[String]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for version in installed.iter().chain(available) {
        if !all.contains(version) {
            all.push(version.clone());
        }
    }
    all.sort_by(|left, right| compare_numeric(right, left));
    all
}

/// `localeCompare` with `numeric: true`, for release names: runs of digits compare by value.
fn compare_numeric(left: &str, right: &str) -> std::cmp::Ordering {
    let parts = |text: &str| -> Vec<Result<u64, String>> {
        let mut parts = Vec::new();
        let mut run = String::new();
        let mut digits = false;
        for c in text.chars() {
            if c.is_ascii_digit() != digits && !run.is_empty() {
                parts.push(if digits {
                    Ok(run.parse().unwrap_or(u64::MAX))
                } else {
                    Err(run.to_lowercase())
                });
                run.clear();
            }
            digits = c.is_ascii_digit();
            run.push(c);
        }
        if !run.is_empty() {
            parts.push(if digits {
                Ok(run.parse().unwrap_or(u64::MAX))
            } else {
                Err(run.to_lowercase())
            });
        }
        parts
    };
    let (left, right) = (parts(left), parts(right));
    for (a, b) in left.iter().zip(&right) {
        let order = match (a, b) {
            (Ok(a), Ok(b)) => a.cmp(b),
            (Err(a), Err(b)) => a.cmp(b),
            // Digits sort before letters.
            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        };
        if order != std::cmp::Ordering::Equal {
            return order;
        }
    }
    left.len().cmp(&right.len())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn server(value: serde_json::Value) -> SrServerState {
        let mut value = value;
        value["serverVersion"] = json!("0.1.8");
        serde_json::from_value(value).unwrap()
    }

    fn document(value: serde_json::Value) -> SrDocumentState {
        serde_json::from_value(value).unwrap()
    }

    fn text(
        server_state: serde_json::Value,
        document_state: Option<serde_json::Value>,
    ) -> (String, Tone) {
        let server = server(server_state);
        let document = document_state.map(document);
        let summary = summarize(SrLanguageId::Sros, true, Some(&server), document.as_ref());
        (summary.text, summary.tone)
    }

    #[test]
    fn says_what_the_server_is_doing() {
        let off = summarize(SrLanguageId::Srlinux, false, None, None);
        assert_eq!(
            off,
            summary(
                "SR Linux",
                "Checking SR configs is off in Settings.",
                Tone::Normal
            )
        );
        let connecting = summarize(SrLanguageId::Sros, true, None, None);
        assert_eq!(
            connecting,
            summary("SR OS", "Connecting to the language server…", Tone::Busy)
        );
        assert_eq!(
            text(json!({"status": "unsupported"}), None),
            ("SR OS".into(), Tone::Normal)
        );
        assert_eq!(
            text(json!({"status": "missing"}), None),
            ("SR OS · Set up checking".into(), Tone::Normal)
        );
        assert_eq!(
            text(
                json!({"status": "missing", "message": "The download stopped."}),
                None
            ),
            ("SR OS · Set up checking".into(), Tone::Warn)
        );
        assert_eq!(
            text(json!({"status": "installing"}), None),
            ("SR OS · Downloading srpls…".into(), Tone::Busy)
        );
        assert_eq!(
            text(
                json!({"status": "installing", "updatingFrom": "0.1.7"}),
                None
            ),
            ("SR OS · Updating srpls…".into(), Tone::Busy)
        );
        assert_eq!(
            text(json!({"status": "starting"}), None),
            ("SR OS · Starting…".into(), Tone::Busy)
        );
        assert_eq!(
            text(json!({"status": "failed"}), None),
            ("SR OS · Checker stopped".into(), Tone::Warn)
        );
        assert_eq!(
            text(json!({"status": "running"}), None),
            ("SR OS".into(), Tone::Busy)
        );
    }

    #[test]
    fn says_how_far_a_download_is() {
        let progress = |download: serde_json::Value| {
            text(json!({"status": "installing", "download": download}), None).0
        };
        assert_eq!(
            progress(json!({"what": "server", "received": 3930204, "total": 7860408})),
            "SR OS · Downloading srpls 50 %"
        );
        assert_eq!(
            progress(json!({"what": "server", "received": 1572864})),
            "SR OS · Downloading srpls 1.5 MB"
        );
        assert_eq!(
            progress(json!({"what": "models", "version": "25.10.R1", "received": 1, "total": 3})),
            "SR OS · Downloading 25.10.R1 models 33 %"
        );
        let updating = server(json!({
            "status": "installing",
            "updatingFrom": "0.1.7",
            "download": {"what": "server", "received": 10, "total": 10}
        }));
        assert_eq!(
            summarize(SrLanguageId::Sros, true, Some(&updating), None).detail,
            "Updating srpls 100 %"
        );
    }

    #[test]
    fn says_what_a_file_is_checked_against() {
        let running = json!({"status": "running"});
        let of = |state: serde_json::Value| text(running.clone(), Some(state));
        assert_eq!(
            of(json!({"format": "classic"})),
            ("SR OS classic CLI".into(), Tone::Normal)
        );
        assert_eq!(
            of(json!({"version": "25.10.R1", "loadingModels": true})),
            ("SR OS · Loading 25.10.R1 models…".into(), Tone::Busy)
        );
        assert_eq!(
            of(json!({"version": "25.10.R1", "findingModels": true, "modelsLoaded": false})),
            ("SR OS · Finding 25.10.R1 models…".into(), Tone::Busy)
        );
        assert_eq!(of(json!({"format": "brace"})), ("SR OS".into(), Tone::Warn));
        assert_eq!(
            of(json!({"version": "25.10.R1", "modelsMissing": true})),
            ("SR OS 25.10.R1 · No models".into(), Tone::Warn)
        );
        assert_eq!(
            of(json!({"version": "25.10.R2", "loadedVersion": "25.10.R1", "modelsLoaded": true})),
            ("SR OS 25.10.R2 (25.10.R1 models)".into(), Tone::Warn)
        );
        assert_eq!(
            of(json!({"version": "25.10.R1", "loadedVersion": "25.10.R1", "modelsLoaded": true})),
            ("SR OS 25.10.R1".into(), Tone::Ok)
        );
        let missing = document(json!({"version": "9.9", "modelsMissing": true}));
        let known =
            document(json!({"version": "9.9", "modelsMissing": true, "downloadVersion": "9.9"}));
        let server = server(running.clone());
        assert_eq!(
            summarize(SrLanguageId::Sros, true, Some(&server), Some(&missing)).detail,
            "Nokia published no YANG models for 9.9, or the list could not be read."
        );
        assert_eq!(
            summarize(SrLanguageId::Sros, true, Some(&server), Some(&known)).detail,
            "The YANG models of 9.9 are not on this computer."
        );
    }

    #[test]
    fn lists_releases_once_newest_first() {
        let list = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        assert_eq!(
            release_choices(
                &list(&["24.10.R2", "25.10.R1"]),
                &list(&["25.10.R1", "24.10.R10", "24.10.R2", "25.3.R1"])
            ),
            list(&["25.10.R1", "25.3.R1", "24.10.R10", "24.10.R2"])
        );
    }
}
