//! A download saved to a file the user picked (port of `electron/src/download-file.ts`).
//!
//! It is written beside the picked file under a temporary name and takes the picked name only
//! once every byte is on disk. Until then a file of that name stays as it was, so a download
//! that fails or is cancelled costs nothing.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use muxus_session::{ApiError, ApiResult};

use super::download::DownloadSink;

/// A download on its way to `target`.
#[derive(Debug)]
pub struct PendingDownload {
    /// Where the download ends up.
    pub target: PathBuf,
    /// The file beside it that takes the bytes until then.
    pub partial: PathBuf,
    file: File,
}

#[cfg(unix)]
fn mode_of(existing: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    existing
        .is_file()
        .then(|| existing.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn mode_of(_existing: &std::fs::Metadata) -> Option<u32> {
    None
}

/// `wx`: a new file, with `mode` where the system has modes.
fn create_new(path: &Path, mode: Option<u32>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode.unwrap_or(0o666));
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

fn random_suffix() -> String {
    let mut bytes = [0u8; 4];
    getrandom(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(".{hex}.part")
}

/// Random bytes without a dependency of their own: the standard library seeds its hashers
/// from the system.
fn getrandom(bytes: &mut [u8]) {
    use std::hash::{BuildHasher, Hasher};
    for chunk in bytes.chunks_mut(8) {
        let random = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
            .to_le_bytes();
        chunk.copy_from_slice(&random[..chunk.len()]);
    }
}

/// Starts a download to `picked` without touching a file of that name.
pub fn begin_download(picked: &Path) -> io::Result<PendingDownload> {
    // A picked link is written through, as saving over it would.
    let target = std::fs::canonicalize(picked).unwrap_or_else(|_| picked.to_path_buf());
    // A replaced file keeps its permissions: a private file stays private.
    let mode = std::fs::metadata(&target)
        .ok()
        .and_then(|existing| mode_of(&existing));
    let suffix = random_suffix();
    let mut name = target.as_os_str().to_owned();
    name.push(&suffix);
    let mut partial = PathBuf::from(name);
    let file = match create_new(&partial, mode) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::InvalidFilename => {
            // The picked name already fills what the file system allows.
            partial = target
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join(format!("download{suffix}"));
            create_new(&partial, mode)?
        }
        Err(error) => return Err(error),
    };
    // The open applied the umask, which the replaced file may not have had. File systems
    // without permissions keep their own.
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(mode));
    }
    Ok(PendingDownload {
        target,
        partial,
        file,
    })
}

impl PendingDownload {
    pub fn write(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.file.write_all(chunk).map_err(|error| {
            if error.kind() == io::ErrorKind::WriteZero {
                io::Error::other("The download could not be written.")
            } else {
                error
            }
        })
    }

    /// Gives a complete download its picked name, replacing a file of that name.
    pub fn commit(self) -> io::Result<()> {
        let Self {
            target,
            partial,
            file,
        } = self;
        // On disk before it takes the name, so a crash cannot leave the name on an empty file.
        // Some network and virtual file systems cannot flush a file.
        let flushed = file.sync_all().or_else(|error| match error.kind() {
            io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported => Ok(()),
            _ => Err(error),
        });
        drop(file);
        let committed = flushed.and_then(|()| std::fs::rename(&partial, &target));
        if committed.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        committed
    }

    /// Drops what a download received; a file of the picked name stays as it was.
    pub fn discard(self) {
        let Self { partial, file, .. } = self;
        drop(file);
        let _ = std::fs::remove_file(partial);
    }
}

/// Temporary files that exist, for the sweep when the app quits.
#[derive(Clone, Default)]
pub struct Partials(Arc<Mutex<HashSet<PathBuf>>>);

impl Partials {
    /// The temporary files of every download of the app.
    pub fn shared() -> Self {
        static SHARED: OnceLock<Partials> = OnceLock::new();
        SHARED.get_or_init(Self::default).clone()
    }

    fn files(&self) -> std::sync::MutexGuard<'_, HashSet<PathBuf>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// When the app quits there is no time left to wait for the files to close
    /// (`removePartialsSync`). What cannot be removed is left behind under its temporary name.
    pub fn remove_all(&self) {
        for partial in self.files().drain() {
            let _ = std::fs::remove_file(partial);
        }
    }

    pub fn len(&self) -> usize {
        self.files().len()
    }

    pub fn is_empty(&self) -> bool {
        self.files().is_empty()
    }
}

/// A download whose destination was picked in the save dialog (`PickedDownloads`). Nothing is
/// created until bytes arrive, so a download the host refuses creates nothing; dropped before
/// it is finished, as when its window closes, it leaves no half-written file behind.
pub struct PickedDownload {
    target: PathBuf,
    file: Option<PendingDownload>,
    partials: Partials,
}

impl PickedDownload {
    /// Remembers the picked path. Nothing is created yet.
    pub fn new(target: impl Into<PathBuf>) -> Self {
        Self::with(target, Partials::shared())
    }

    pub fn with(target: impl Into<PathBuf>, partials: Partials) -> Self {
        Self {
            target: target.into(),
            file: None,
            partials,
        }
    }

    pub fn target(&self) -> &Path {
        &self.target
    }

    fn file(&mut self) -> io::Result<&mut PendingDownload> {
        if self.file.is_none() {
            let file = begin_download(&self.target)?;
            self.partials.files().insert(file.partial.clone());
            self.file = Some(file);
        }
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("The download is no longer open."))
    }

    pub fn write(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.file()?.write(chunk)
    }

    /// Every byte has arrived: puts the file in place and answers its path.
    pub fn finish(mut self) -> io::Result<PathBuf> {
        // An empty remote file arrives without a single write.
        self.file()?;
        let Some(file) = self.file.take() else {
            return Err(io::Error::other("The download is no longer open."));
        };
        let (target, partial) = (file.target.clone(), file.partial.clone());
        let committed = file.commit();
        // Renamed on success, removed on failure.
        self.partials.files().remove(&partial);
        committed.map(|()| target)
    }

    /// Drops what was received; a file of the picked name stays as it was.
    pub fn cancel(mut self) {
        self.discard();
    }

    fn discard(&mut self) {
        if let Some(file) = self.file.take() {
            let partial = file.partial.clone();
            file.discard();
            self.partials.files().remove(&partial);
        }
    }
}

impl Drop for PickedDownload {
    fn drop(&mut self) {
        self.discard();
    }
}

/// What work on a download, done elsewhere, hands back: the download, unless it is finished,
/// and where it was saved once it is.
pub type SinkOutcome = (Option<PickedDownload>, io::Result<Option<PathBuf>>);

/// Work on a download for [`PickedSink`]'s `run`.
pub type SinkWork = Box<dyn FnOnce() -> SinkOutcome + Send>;

/// A [`PickedDownload`] as the place a download's bytes go, written where `run` runs its work:
/// off the UI thread in the app. Dropped before it finished, it leaves nothing behind.
pub struct PickedSink<Run> {
    download: Option<PickedDownload>,
    saved: Option<PathBuf>,
    /// The name that failures are told with ("Could not save big.iso: …").
    name: Option<String>,
    run: Run,
}

impl<Run, Done> PickedSink<Run>
where
    Run: Fn(SinkWork) -> Done,
    Done: Future<Output = SinkOutcome>,
{
    pub fn new(download: PickedDownload, run: Run) -> Self {
        Self {
            download: Some(download),
            saved: None,
            name: None,
            run,
        }
    }

    /// Failures name the file, as a download saved where the user picked does.
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Where the finished download is.
    pub fn saved(&self) -> Option<&Path> {
        self.saved.as_deref()
    }

    fn failure(&self, error: &io::Error) -> ApiError {
        ApiError::internal(match &self.name {
            Some(name) => format!("Could not save {name}: {error}"),
            None => error.to_string(),
        })
    }

    fn open(&mut self) -> ApiResult<PickedDownload> {
        self.download
            .take()
            .ok_or_else(|| self.failure(&io::Error::other("The download is no longer open.")))
    }
}

impl<Run, Done> DownloadSink for PickedSink<Run>
where
    Run: Fn(SinkWork) -> Done,
    Done: Future<Output = SinkOutcome>,
{
    async fn write(&mut self, bytes: Vec<u8>) -> ApiResult<()> {
        let mut download = self.open()?;
        let (download, written) = (self.run)(Box::new(move || {
            let written = download.write(&bytes);
            (Some(download), written.map(|()| None))
        }))
        .await;
        self.download = download;
        written.map(|_| ()).map_err(|error| self.failure(&error))
    }

    async fn finish(&mut self) -> ApiResult<()> {
        let download = self.open()?;
        let (_, saved) = (self.run)(Box::new(move || {
            let saved = download.finish();
            // As a browser marks what it downloads.
            if let Ok(file) = &saved {
                super::local_open::mark_as_downloaded(file);
            }
            (None, saved.map(Some))
        }))
        .await;
        self.saved = saved.map_err(|error| self.failure(&error))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/electron/download-file.test.ts. Short writes and a file system that
    //! makes no progress are `write_all`'s; a window reaching only its own downloads has no
    //! counterpart, since no window names a download by id.

    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn leaves_a_file_of_that_name_alone_until_every_byte_is_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("report.txt");
        std::fs::write(&target, "old").unwrap();

        let mut download = begin_download(&target).unwrap();
        download.write(b"new ").unwrap();
        download.write(b"report").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(names(dir.path()).len(), 2);
        assert!(download.partial.to_string_lossy().ends_with(".part"));

        download.commit().unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new report");
        assert_eq!(names(dir.path()), ["report.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("key.pem");
        std::fs::write(&target, "old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();

        let mut download = begin_download(&target).unwrap();
        download.write(b"new").unwrap();
        download.commit().unwrap();

        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_picked_link_is_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.txt");
        std::fs::write(&real, "old").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let mut download = begin_download(&link).unwrap();
        download.write(b"new").unwrap();
        download.commit().unwrap();

        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
    }

    #[test]
    fn keeps_the_old_file_and_removes_its_own_when_the_download_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("report.txt");
        std::fs::write(&target, "old").unwrap();

        let mut download = begin_download(&target).unwrap();
        download.write(b"half").unwrap();
        download.discard();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(names(dir.path()), ["report.txt"]);
    }

    #[test]
    fn creates_nothing_under_a_new_name_when_the_download_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut download = begin_download(&dir.path().join("new.bin")).unwrap();
        download.write(b"half").unwrap();
        download.discard();
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn saves_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("empty.txt");
        begin_download(&target).unwrap().commit().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"");
    }

    #[test]
    fn removes_its_own_file_and_reports_why_when_the_name_cannot_be_taken() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("taken");
        let mut download = begin_download(&target).unwrap();
        download.write(b"bytes").unwrap();
        // A folder took the name meanwhile, with something in it.
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inside"), "x").unwrap();

        assert!(download.commit().is_err());
        assert_eq!(names(dir.path()), ["taken"]);
    }

    #[test]
    fn creates_nothing_until_bytes_arrive_then_saves_under_the_picked_name() {
        let dir = tempfile::tempdir().unwrap();
        let partials = Partials::default();
        let target = dir.path().join("report.txt");
        let mut download = PickedDownload::with(&target, partials.clone());
        assert!(names(dir.path()).is_empty());

        download.write(b"one ").unwrap();
        assert_eq!(names(dir.path()).len(), 1);
        assert_eq!(partials.len(), 1);
        download.write(b"two").unwrap();

        assert_eq!(download.finish().unwrap(), target.canonicalize().unwrap());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "one two");
        assert_eq!(names(dir.path()), ["report.txt"]);
        assert!(partials.is_empty());
    }

    #[test]
    fn saves_an_empty_remote_file_that_never_sent_a_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("empty.txt");
        PickedDownload::with(&target, Partials::default())
            .finish()
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"");
    }

    #[test]
    fn keeps_the_file_a_cancelled_download_was_to_replace() {
        let dir = tempfile::tempdir().unwrap();
        let partials = Partials::default();
        let target = dir.path().join("report.txt");
        std::fs::write(&target, "old").unwrap();
        let mut download = PickedDownload::with(&target, partials.clone());
        download.write(b"half").unwrap();

        download.cancel();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(names(dir.path()), ["report.txt"]);
        assert!(partials.is_empty());
    }

    #[test]
    fn forgets_a_pick_the_host_refused_before_sending_anything() {
        let dir = tempfile::tempdir().unwrap();
        PickedDownload::with(dir.path().join("report.txt"), Partials::default()).cancel();
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn drops_the_unfinished_download_of_a_closed_window() {
        let dir = tempfile::tempdir().unwrap();
        let partials = Partials::default();
        let mut download = PickedDownload::with(dir.path().join("a.bin"), partials.clone());
        download.write(b"half").unwrap();
        drop(download);
        assert!(names(dir.path()).is_empty());
        assert!(partials.is_empty());
    }

    #[test]
    fn reports_a_folder_it_cannot_write_to() {
        let dir = tempfile::tempdir().unwrap();
        let mut download =
            PickedDownload::with(dir.path().join("missing/report.txt"), Partials::default());
        assert!(download.write(b"bytes").is_err());
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn sweeps_unfinished_files_when_the_app_quits() {
        let dir = tempfile::tempdir().unwrap();
        let partials = Partials::default();
        let mut first = PickedDownload::with(dir.path().join("a.bin"), partials.clone());
        let mut second = PickedDownload::with(dir.path().join("b.bin"), partials.clone());
        first.write(b"half").unwrap();
        second.write(b"half").unwrap();
        assert_eq!(names(dir.path()).len(), 2);

        partials.remove_all();

        assert!(names(dir.path()).is_empty());
        assert!(partials.is_empty());
        // Nothing is left for the downloads to remove.
        drop((first, second));
    }
}
