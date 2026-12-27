//! The installed WSL distributions, as every window sees them.
//!
//! In the TypeScript build one query holds the list (`useWslDistributions` of
//! `api/queries.ts`) and one mutation starts or stops a distribution (`useWslActions` of
//! `local-shell-launchers.ts`); the panel, the hosts tab and the settings all read the same
//! answer. Here the windows run in one process, so one GPUI entity holds it: [`WslFeed`].
//! What a distribution is among the hosts is told by [`crate::hosts::wsl`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use muxus_core::api::WslDistribution;
use muxus_local::profile::opens_wsl_distribution;
use muxus_session::Backend;
use muxus_ui::gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, Global, Image, ImageFormat, Img, ObjectFit,
    Styled, StyledImage, Task, img, px,
};

/// The list is read again this often (`refetchInterval`): a distribution started or
/// stopped elsewhere shows within it.
pub const WSL_REFRESH: Duration = Duration::from_secs(30);
/// A list this old is read again when a window asks for it (`staleTime`).
pub const WSL_FRESH: Duration = Duration::from_secs(10);

/// What is known of the distributions changed: the list, whether it could be read, or
/// which of them are being started or stopped.
#[derive(Clone, Copy, Debug)]
pub struct WslChanged;

/// Where the reading of the list stands (`isPending` and `isError` of the query).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WslReading {
    /// No answer yet.
    Pending,
    /// The last reading failed; a list read before it is still known.
    Failed,
    Ready,
}

/// A `data:` URL image (the distributions' icons are `.ico` files).
pub fn data_url_image(url: &str) -> Option<Arc<Image>> {
    let (meta, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    let format = match mime {
        "image/x-icon" | "image/vnd.microsoft.icon" => ImageFormat::Ico,
        "image/png" => ImageFormat::Png,
        "image/bmp" => ImageFormat::Bmp,
        "image/svg+xml" => ImageFormat::Svg,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Each distribution's picture, by its name; the ones that ship none are left out.
pub fn distribution_pictures(distributions: &[WslDistribution]) -> HashMap<String, Arc<Image>> {
    distributions
        .iter()
        .filter_map(|distribution| {
            let image = data_url_image(distribution.icon.as_deref()?)?;
            Some((distribution.name.clone(), image))
        })
        .collect()
}

/// The picture of the installed distribution a shell launch starts, where it ships one
/// (`LocalShellIcon`): saved profiles and open tabs match by name. Whoever draws a local
/// shell draws this in the place of its icon.
pub fn local_shell_picture(
    shell: Option<&str>,
    args: Option<&[String]>,
    cx: &App,
) -> Option<Arc<Image>> {
    WslFeed::global(cx)?.read(cx).picture_of_launch(shell, args)
}

/// A distribution's picture as it is drawn in the place of an icon (the `<img>` of
/// `LocalShellIcon`): whole, in a square of `size`.
pub fn picture_icon(picture: Arc<Image>, size: f32) -> Img {
    img(picture)
        .size(px(size))
        .flex_none()
        .object_fit(ObjectFit::Contain)
}

/// The picture of a distribution listed as a host, by its name in any case
/// (`wslHostIcon`).
pub fn wsl_host_picture(name: &str, cx: &App) -> Option<Arc<Image>> {
    WslFeed::global(cx)?.read(cx).picture_of(name)
}

/// Ask which distributions run now, without waiting for the list to be read again by itself
/// (`refreshWslDistributions`): something was just started in one, a terminal in one opened
/// or ended, or one turned out to have stopped.
pub fn refresh_wsl_distributions(cx: &mut App) {
    if let Some(feed) = WslFeed::global(cx) {
        feed.update(cx, |feed, cx| feed.read(cx));
    }
}

/// The shared list of distributions (see the module docs).
pub struct WslFeed {
    backend: Backend,
    distributions: Vec<WslDistribution>,
    /// Each distribution's picture, decoded once.
    pictures: HashMap<String, Arc<Image>>,
    /// An answer came at least once.
    read: bool,
    /// The last reading failed.
    failed: bool,
    /// How many requests to start or stop each distribution are under way, by its name in
    /// lower case.
    pending: BTreeMap<String, usize>,
    read_at: Option<Instant>,
    reading: bool,
    watching: bool,
}

impl EventEmitter<WslChanged> for WslFeed {}

struct GlobalWsl(Entity<WslFeed>);

impl Global for GlobalWsl {}

impl WslFeed {
    /// The feed of this process, made when it is first asked for.
    pub fn of(backend: &Backend, cx: &mut App) -> Entity<WslFeed> {
        if let Some(existing) = Self::global(cx) {
            return existing;
        }
        let backend = backend.clone();
        let entity = cx.new(|_| WslFeed {
            backend,
            distributions: Vec::new(),
            pictures: HashMap::new(),
            read: false,
            failed: false,
            pending: BTreeMap::new(),
            read_at: None,
            reading: false,
            watching: false,
        });
        cx.set_global(GlobalWsl(entity.clone()));
        entity
    }

    pub fn global(cx: &App) -> Option<Entity<WslFeed>> {
        cx.try_global::<GlobalWsl>().map(|global| global.0.clone())
    }

    /// The distributions as they were last listed.
    pub fn distributions(&self) -> &[WslDistribution] {
        &self.distributions
    }

    /// The installed distribution a shell launch starts (`useWslDistribution`).
    pub fn distribution_started_by(
        &self,
        shell: Option<&str>,
        args: Option<&[String]>,
    ) -> Option<&WslDistribution> {
        self.distributions
            .iter()
            .find(|distribution| opens_wsl_distribution(shell, args, &distribution.name))
    }

    /// Every distribution's picture, by its name.
    pub fn pictures(&self) -> &HashMap<String, Arc<Image>> {
        &self.pictures
    }

    /// The picture a distribution ships, by its name in any case.
    pub fn picture_of(&self, name: &str) -> Option<Arc<Image>> {
        let wanted = name.to_lowercase();
        self.pictures
            .iter()
            .find(|(name, _)| name.to_lowercase() == wanted)
            .map(|(_, image)| image.clone())
    }

    /// The picture of the distribution a shell launch starts.
    pub fn picture_of_launch(
        &self,
        shell: Option<&str>,
        args: Option<&[String]>,
    ) -> Option<Arc<Image>> {
        let distribution = self.distribution_started_by(shell, args)?;
        self.pictures.get(&distribution.name).cloned()
    }

    pub fn reading(&self) -> WslReading {
        if self.failed {
            WslReading::Failed
        } else if self.read {
            WslReading::Ready
        } else {
            WslReading::Pending
        }
    }

    /// An answer came at least once: before it nothing is known of any distribution.
    pub fn is_read(&self) -> bool {
        self.read
    }

    /// The distributions being started or stopped, by their names in lower case.
    pub fn pending(&self) -> BTreeSet<String> {
        self.pending.keys().cloned().collect()
    }

    /// `useWslActionPending`.
    pub fn is_pending(&self, name: &str) -> bool {
        self.pending.contains_key(&name.to_lowercase())
    }

    /// Read the list now, and again every while; started once.
    pub fn watch(&mut self, cx: &mut Context<Self>) {
        if self.watching {
            return;
        }
        self.watching = true;
        self.read(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WSL_REFRESH).await;
                if this.update(cx, |this, cx| this.read(cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Read the list unless it was read a moment ago: a view of it came up, or a window
    /// came to the front (`refetchOnMount` and `refetchOnWindowFocus` under `staleTime`).
    pub fn read_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.read_at.is_none_or(|at| at.elapsed() >= WSL_FRESH) {
            self.read(cx);
        }
    }

    /// Read the list now. One reading at a time: a second question while one is under way
    /// gets the same answer.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        self.reading = true;
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = backend.wsl_distributions().await;
            let _ = this.update(cx, |this, cx| {
                this.reading = false;
                match result {
                    Ok(response) => this.publish(response.distributions, cx),
                    Err(_) => {
                        this.read_at = Some(Instant::now());
                        if !this.failed {
                            this.failed = true;
                            cx.emit(WslChanged);
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// A list of the distributions reaches every view of them (`setQueryData`).
    pub fn publish(&mut self, distributions: Vec<WslDistribution>, cx: &mut Context<Self>) {
        self.read_at = Some(Instant::now());
        let changed = !self.read || self.failed || self.distributions != distributions;
        self.read = true;
        self.failed = false;
        if changed {
            // A picture is decoded again only when it changed.
            let pictures = |list: &[WslDistribution]| -> Vec<(String, Option<String>)> {
                list.iter()
                    .map(|distribution| (distribution.name.clone(), distribution.icon.clone()))
                    .collect()
            };
            if pictures(&self.distributions) != pictures(&distributions) {
                self.pictures = distribution_pictures(&distributions);
            }
            self.distributions = distributions;
            cx.emit(WslChanged);
            cx.notify();
        }
    }

    /// Start a distribution and keep it running, or stop it with everything in it
    /// (`useWslActions`; whoever stops one asks first). While the request is under way the
    /// distribution is pending; its answer is the new list. A failure is handed back to be
    /// said, and the list is read again.
    pub fn run(
        &mut self,
        name: &str,
        start: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let key = name.to_lowercase();
        *self.pending.entry(key.clone()).or_insert(0) += 1;
        cx.emit(WslChanged);
        cx.notify();
        let backend = self.backend.clone();
        let name = name.to_string();
        cx.spawn(async move |this, cx| {
            let result = if start {
                backend.wsl_start(&name).await
            } else {
                backend.wsl_stop(&name).await
            };
            this.update(cx, |this, cx| {
                if let Some(count) = this.pending.get_mut(&key) {
                    *count -= 1;
                    if *count == 0 {
                        this.pending.remove(&key);
                    }
                }
                cx.emit(WslChanged);
                cx.notify();
                match result {
                    Ok(response) => {
                        this.publish(response.distributions, cx);
                        Ok(())
                    }
                    Err(error) => {
                        this.read(cx);
                        Err(error.message)
                    }
                }
            })
            .unwrap_or(Ok(()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_icon_data_urls() {
        // A 1x1 PNG.
        let url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let image = data_url_image(url).expect("decodes");
        assert_eq!(image.format, ImageFormat::Png);
        assert!(data_url_image("data:text/plain;base64,aGk=").is_none());
        assert!(data_url_image("https://example.test/icon.ico").is_none());
    }

    #[test]
    fn pictures_are_kept_by_the_name_of_their_distribution() {
        let distribution = |name: &str, icon: Option<&str>| WslDistribution {
            name: name.into(),
            is_default: false,
            running: None,
            kept: None,
            sessions: None,
            icon: icon.map(str::to_string),
        };
        let pictures = distribution_pictures(&[
            distribution("Ubuntu", Some("data:image/png;base64,iVBORw0KGgo=")),
            distribution("Debian", None),
            distribution("Odd", Some("https://example.test/icon.ico")),
        ]);
        assert_eq!(pictures.keys().collect::<Vec<_>>(), ["Ubuntu"]);
    }
}
