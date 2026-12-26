//! This computer's files behind the surface of an SFTP session, so the file operations list,
//! read and write them with the code that serves a remote host (port of
//! `server/src/local/local-files.ts` and `shared/src/local-files.ts`).
//!
//! Paths are the file browser's (see [`local_browser_path`]), and failures are the SFTP
//! statuses those operations already tell apart.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use russh_sftp::protocol::{File, FileAttributes, OpenFlags, SftpHandle, StatusCode};

use super::fs::{SftpError, SftpResult};

/// The id the file operations know this computer's own files by, beside the ids of live SSH
/// connections. A connection id is ten characters, so the two never meet.
pub const LOCAL_FILES_CONNECTION: &str = "local";

/// The server name Windows shares the distributions' files under.
pub const WSL_SHARE: &str = "wsl.localhost";
/// The folder beside the drives that holds the installed WSL distributions.
pub const WSL_BROWSER_ROOT: &str = "/wsl.localhost";

const DIRECTORY_MODE: u32 = 0o040755;
/// How many entries of a folder are examined at once.
const STAT_CONCURRENCY: usize = 64;

fn is_separator(c: char) -> bool {
    c == '\\' || c == '/'
}

/// The distribution and its own path behind `\\wsl.localhost\<name>\…` (or `\\wsl$`); `None` for
/// any other path.
pub fn wsl_share_parts(native_path: &str) -> Option<(String, String)> {
    let mut chars = native_path.chars();
    if !(chars.next().is_some_and(is_separator) && chars.next().is_some_and(is_separator)) {
        return None;
    }
    let rest = chars.as_str();
    let lower = rest.to_ascii_lowercase();
    let after = ["wsl$", WSL_SHARE]
        .iter()
        .find_map(|share| lower.starts_with(share).then(|| &rest[share.len()..]))
        .filter(|after| after.starts_with(is_separator))?;
    let after = after.trim_start_matches(is_separator);
    let end = after.find(is_separator).unwrap_or(after.len());
    let distribution = &after[..end];
    if distribution.is_empty() {
        return None;
    }
    let parts: Vec<&str> = after[end..]
        .split(is_separator)
        .filter(|part| !part.is_empty())
        .collect();
    Some((distribution.to_string(), format!("/{}", parts.join("/"))))
}

/// `C` of a path that starts `C:`, `C:\` or `C:/`.
fn windows_drive(path: &str) -> Option<char> {
    let mut chars = path.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    if chars.next() != Some(':') {
        return None;
    }
    match chars.next() {
        None => Some(letter),
        Some(next) if is_separator(next) => Some(letter),
        Some(_) => None,
    }
}

/// A path of this computer as the file browser writes it: always with `/` separators and one
/// root. On Windows `C:\Users\me` is `/C:/Users/me`, a drive is `/C:` and `/` lists the
/// drives. The files of a WSL distribution are below `/wsl.localhost/<name>`. `None` for a path
/// the browser cannot show: a relative one or another network share.
pub fn local_browser_path(native_path: &str, windows: bool) -> Option<String> {
    if !windows {
        return native_path
            .starts_with('/')
            .then(|| native_path.to_string());
    }
    let Some(drive) = windows_drive(native_path) else {
        let (distribution, path) = wsl_share_parts(native_path)?;
        let inside = if path == "/" { "" } else { &path };
        return Some(format!("{WSL_BROWSER_ROOT}/{distribution}{inside}"));
    };
    let mut parts = vec![format!("{}:", drive.to_ascii_uppercase())];
    parts.extend(
        native_path[2..]
            .split(is_separator)
            .filter(|part| !part.is_empty())
            .map(str::to_string),
    );
    Some(format!("/{}", parts.join("/")))
}

/// The path the operating system knows a browser path by. `None` on Windows for a path that
/// names no drive or distribution, the lists of them included.
pub fn local_native_path(browser_path: &str, windows: bool) -> Option<String> {
    if !windows {
        return Some(browser_path.to_string());
    }
    let drive = browser_path.strip_prefix('/').and_then(|rest| {
        let mut chars = rest.chars();
        let letter = chars.next().filter(char::is_ascii_alphabetic)?;
        (chars.next() == Some(':') && matches!(chars.next(), None | Some('/'))).then_some(letter)
    });
    let Some(drive) = drive else {
        let inside = browser_path.strip_prefix(WSL_BROWSER_ROOT)?;
        if !inside.starts_with('/') {
            return None;
        }
        let mut parts = inside.split('/').filter(|part| !part.is_empty());
        let distribution = parts.next()?;
        // The root of a share keeps its last separator, as the root of a drive does.
        return Some(format!(
            "\\\\{WSL_SHARE}\\{distribution}\\{}",
            parts.collect::<Vec<_>>().join("\\")
        ));
    };
    let rest: Vec<&str> = browser_path[3..]
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    Some(format!(
        "{}:\\{}",
        drive.to_ascii_uppercase(),
        rest.join("\\")
    ))
}

fn status(code: StatusCode, message: impl Into<String>) -> SftpError {
    SftpError::Status {
        code,
        message: message.into(),
    }
}

fn no_such_file() -> SftpError {
    status(StatusCode::NoSuchFile, "No such file")
}

/// A file system failure as the SFTP status a server would answer with.
fn file_error(error: std::io::Error) -> SftpError {
    use std::io::ErrorKind;
    let message = match error.kind() {
        ErrorKind::NotFound => return no_such_file(),
        ErrorKind::PermissionDenied => {
            return status(StatusCode::PermissionDenied, "Permission denied");
        }
        ErrorKind::AlreadyExists => "A file or folder of that name already exists".to_string(),
        ErrorKind::NotADirectory => "Not a folder".to_string(),
        ErrorKind::IsADirectory => "That is a folder".to_string(),
        ErrorKind::DirectoryNotEmpty => "The folder is not empty".to_string(),
        ErrorKind::StorageFull => "No space left on the disk".to_string(),
        ErrorKind::ReadOnlyFilesystem => "The file system is read-only".to_string(),
        ErrorKind::CrossesDevices => "Cannot move between two disks".to_string(),
        _ => error.to_string(),
    };
    status(StatusCode::Failure, message)
}

fn seconds(time: std::io::Result<std::time::SystemTime>) -> Option<u32> {
    // Whole seconds, as SFTP reports them.
    let since = time.ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(since.as_secs() as u32)
}

fn attributes(found: &std::fs::Metadata) -> FileAttributes {
    FileAttributes {
        size: Some(found.len()),
        uid: platform::uid(found),
        user: None,
        gid: platform::gid(found),
        group: None,
        permissions: Some(platform::mode(found)),
        atime: seconds(found.accessed()),
        mtime: seconds(found.modified()),
    }
}

fn folder_attributes() -> FileAttributes {
    FileAttributes {
        permissions: Some(DIRECTORY_MODE),
        ..FileAttributes::empty()
    }
}

fn entry(filename: String, attrs: FileAttributes) -> File {
    File {
        filename,
        longname: String::new(),
        attrs,
    }
}

fn folder_entry(filename: String) -> File {
    entry(filename, folder_attributes())
}

/// `path` below `base`, without its `.` and `..` parts (`path.resolve`).
fn resolve(base: &Path, path: &str) -> PathBuf {
    let mut resolved = base.to_path_buf();
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved
}

/// Windows answers a resolved path in its long form, `\\?\C:\…` or `\\?\UNC\server\…`.
fn plain_windows_path(path: &str) -> String {
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{share}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
    }
}

type Distributions = dyn Fn() -> Vec<String> + Send + Sync;

/// This computer's files as the file operations use them.
pub struct LocalFiles {
    windows: bool,
    home: PathBuf,
    /// The names of the installed WSL distributions.
    distributions: Box<Distributions>,
    handles: Mutex<HashMap<u32, Arc<std::fs::File>>>,
    next_handle: AtomicU32,
}

impl std::fmt::Debug for LocalFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalFiles")
            .field("windows", &self.windows)
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

impl LocalFiles {
    /// The files of this computer, from the home folder of who runs the app.
    pub fn new(home: PathBuf) -> Self {
        Self::with(cfg!(windows), home, || Vec::new())
    }

    /// `windows` says how paths are written; `distributions` lists the WSL distributions.
    pub fn with(
        windows: bool,
        home: PathBuf,
        distributions: impl Fn() -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            windows,
            home,
            distributions: Box::new(distributions),
            handles: Mutex::new(HashMap::new()),
            next_handle: AtomicU32::new(1),
        }
    }

    /// Windows has no folder above its drives; the browser's `/` lists them.
    fn is_drive_list(&self, path: &str) -> bool {
        self.windows && path == "/"
    }

    /// Beside the drives, the WSL distributions; Windows itself cannot list them as a folder.
    fn is_distribution_list(&self, path: &str) -> bool {
        self.windows
            && path
                .trim_end_matches('/')
                .eq_ignore_ascii_case(WSL_BROWSER_ROOT)
    }

    fn native(&self, path: &str) -> SftpResult<PathBuf> {
        if path.contains('\0') {
            return Err(no_such_file());
        }
        // "." is where a browser starts, as the home folder is over SFTP.
        if !path.starts_with('/') {
            return Ok(resolve(&self.home, path));
        }
        local_native_path(path, self.windows)
            .map(PathBuf::from)
            .ok_or_else(no_such_file)
    }

    fn file(&self, handle: &SftpHandle) -> SftpResult<Arc<std::fs::File>> {
        handle_id(handle)
            .and_then(|id| {
                self.handles
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&id)
                    .cloned()
            })
            .ok_or_else(|| status(StatusCode::Failure, "The file is no longer open"))
    }

    /// How many files are open; the tests check that none is left so.
    pub fn open_files(&self) -> usize {
        self.handles.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub(crate) fn realpath(&self, path: &str) -> SftpResult<String> {
        if self.is_drive_list(path) {
            return Ok("/".into());
        }
        if self.is_distribution_list(path) {
            return Ok(WSL_BROWSER_ROOT.into());
        }
        let resolved = std::fs::canonicalize(self.native(path)?).map_err(file_error)?;
        let resolved = resolved.to_string_lossy();
        let resolved = if self.windows {
            plain_windows_path(&resolved)
        } else {
            resolved.into_owned()
        };
        local_browser_path(&resolved, self.windows).ok_or_else(no_such_file)
    }

    pub(crate) fn stat(&self, path: &str) -> SftpResult<FileAttributes> {
        if self.is_drive_list(path) || self.is_distribution_list(path) {
            return Ok(folder_attributes());
        }
        let found = std::fs::metadata(self.native(path)?).map_err(file_error)?;
        Ok(attributes(&found))
    }

    pub(crate) fn lstat(&self, path: &str) -> SftpResult<FileAttributes> {
        if self.is_drive_list(path) || self.is_distribution_list(path) {
            return Ok(folder_attributes());
        }
        let found = std::fs::symlink_metadata(self.native(path)?).map_err(file_error)?;
        Ok(attributes(&found))
    }

    pub(crate) fn fstat(&self, handle: &SftpHandle) -> SftpResult<FileAttributes> {
        let found = self.file(handle)?.metadata().map_err(file_error)?;
        Ok(attributes(&found))
    }

    pub(crate) fn open(
        &self,
        path: &str,
        flags: OpenFlags,
        mode: Option<u32>,
    ) -> SftpResult<SftpHandle> {
        let mut options: std::fs::OpenOptions = flags.into();
        if let Some(mode) = mode {
            platform::open_mode(&mut options, mode & 0o7777);
        }
        let file = options.open(self.native(path)?).map_err(file_error)?;
        let id = self.next_handle.fetch_add(1, Ordering::Relaxed);
        self.handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(file));
        Ok(SftpHandle::from(id.to_be_bytes().to_vec()))
    }

    pub(crate) fn close(&self, handle: &SftpHandle) -> SftpResult<()> {
        if let Some(id) = handle_id(handle) {
            self.handles
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
        Ok(())
    }

    pub(crate) fn set_mode(&self, handle: &SftpHandle, mode: u32) -> SftpResult<()> {
        let file = self.file(handle)?;
        let current = file.metadata().map_err(file_error)?.permissions();
        file.set_permissions(platform::permissions(current, mode))
            .map_err(file_error)
    }

    /// Up to `length` bytes at `offset`; none at the end of the file.
    pub(crate) fn read(
        &self,
        handle: &SftpHandle,
        offset: u64,
        length: usize,
    ) -> SftpResult<Vec<u8>> {
        let file = self.file(handle)?;
        let mut bytes = vec![0u8; length];
        let read = platform::read_at(&file, &mut bytes, offset).map_err(file_error)?;
        bytes.truncate(read);
        Ok(bytes)
    }

    pub(crate) fn write(&self, handle: &SftpHandle, offset: u64, bytes: &[u8]) -> SftpResult<()> {
        let file = self.file(handle)?;
        platform::write_all_at(&file, bytes, offset).map_err(file_error)
    }

    pub(crate) fn read_dir(&self, path: &str) -> SftpResult<Vec<File>> {
        if self.is_drive_list(path) {
            return Ok(self.drives());
        }
        if self.is_distribution_list(path) {
            return Ok((self.distributions)()
                .into_iter()
                .map(folder_entry)
                .collect());
        }
        let directory = self.native(path)?;
        let names: Vec<std::ffi::OsString> = std::fs::read_dir(&directory)
            .map_err(file_error)?
            .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
            .collect();
        let examine = |name: &std::ffi::OsString| {
            // An entry removed since it was listed still shows, without its details.
            let attrs = std::fs::symlink_metadata(directory.join(name))
                .map_or_else(|_| FileAttributes::empty(), |found| attributes(&found));
            entry(name.to_string_lossy().into_owned(), attrs)
        };
        if names.len() < STAT_CONCURRENCY {
            return Ok(names.iter().map(examine).collect());
        }
        // A long folder on a slow disk or a network share: its entries are examined side by side.
        let share = names.len().div_ceil(STAT_CONCURRENCY.min(names.len()));
        Ok(std::thread::scope(|scope| {
            let workers: Vec<_> = names
                .chunks(share)
                .map(|names| scope.spawn(move || names.iter().map(examine).collect::<Vec<_>>()))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap_or_default())
                .collect()
        }))
    }

    pub(crate) fn mkdir(&self, path: &str) -> SftpResult<()> {
        std::fs::create_dir(self.native(path)?).map_err(file_error)
    }

    pub(crate) fn rmdir(&self, path: &str) -> SftpResult<()> {
        std::fs::remove_dir(self.native(path)?).map_err(file_error)
    }

    pub(crate) fn remove(&self, path: &str) -> SftpResult<()> {
        std::fs::remove_file(self.native(path)?).map_err(file_error)
    }

    /// Like the protocol's rename, it never replaces what is at `to`.
    pub(crate) fn rename(&self, from: &str, to: &str) -> SftpResult<()> {
        let target = self.native(to)?;
        if std::fs::symlink_metadata(&target).is_ok() {
            return Err(status(
                StatusCode::Failure,
                "A file or folder of that name already exists",
            ));
        }
        std::fs::rename(self.native(from)?, target).map_err(file_error)
    }

    pub(crate) fn posix_rename(&self, from: &str, to: &str) -> SftpResult<()> {
        std::fs::rename(self.native(from)?, self.native(to)?).map_err(file_error)
    }

    fn drives(&self) -> Vec<File> {
        let mut names: Vec<String> = ('A'..='Z')
            .filter(|letter| std::fs::metadata(format!("{letter}:\\")).is_ok())
            .map(|letter| format!("{letter}:"))
            .collect();
        if !(self.distributions)().is_empty() {
            names.push(WSL_SHARE.to_string());
        }
        names.into_iter().map(folder_entry).collect()
    }
}

fn handle_id(handle: &SftpHandle) -> Option<u32> {
    Some(u32::from_be_bytes(handle.as_bytes().try_into().ok()?))
}

/// The POSIX file calls the local files need. Windows has no modes or owners: a file reports
/// 0666 (0444 when read-only), as Node reports it there, and a mode only sets or clears the
/// read-only bit.
#[cfg(unix)]
mod platform {
    use std::fs::{File, Metadata, OpenOptions, Permissions};
    use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    pub fn uid(meta: &Metadata) -> Option<u32> {
        Some(meta.uid())
    }

    pub fn gid(meta: &Metadata) -> Option<u32> {
        Some(meta.gid())
    }

    pub fn mode(meta: &Metadata) -> u32 {
        meta.mode()
    }

    pub fn permissions(_current: Permissions, mode: u32) -> Permissions {
        Permissions::from_mode(mode & 0o7777)
    }

    pub fn open_mode(options: &mut OpenOptions, mode: u32) {
        options.mode(mode);
    }

    pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match file.read_at(&mut buf[filled..], offset + filled as u64)? {
                0 => break,
                read => filled += read,
            }
        }
        Ok(filled)
    }

    pub fn write_all_at(file: &File, data: &[u8], offset: u64) -> std::io::Result<()> {
        file.write_all_at(data, offset)
    }
}

#[cfg(not(unix))]
mod platform {
    use std::fs::{File, Metadata, OpenOptions, Permissions};
    use std::os::windows::fs::FileExt;

    pub fn uid(_meta: &Metadata) -> Option<u32> {
        Some(0)
    }

    pub fn gid(_meta: &Metadata) -> Option<u32> {
        Some(0)
    }

    pub fn mode(meta: &Metadata) -> u32 {
        let kind = if meta.file_type().is_symlink() {
            0o120000
        } else if meta.is_dir() {
            0o040000
        } else {
            0o100000
        };
        kind | if meta.permissions().readonly() {
            0o444
        } else {
            0o666
        }
    }

    pub fn permissions(mut current: Permissions, mode: u32) -> Permissions {
        current.set_readonly(mode & 0o200 == 0);
        current
    }

    pub fn open_mode(_options: &mut OpenOptions, _mode: u32) {}

    pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match file.seek_read(&mut buf[filled..], offset + filled as u64)? {
                0 => break,
                read => filled += read,
            }
        }
        Ok(filled)
    }

    pub fn write_all_at(file: &File, mut data: &[u8], mut offset: u64) -> std::io::Result<()> {
        while !data.is_empty() {
            let written = file.seek_write(data, offset)?;
            if written == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            data = &data[written..];
            offset += written as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of tests/unit/shared/local-files.test.ts.

    #[test]
    fn are_the_paths_themselves_where_the_file_system_has_one_root() {
        assert_eq!(
            local_browser_path("/home/me/notes.txt", false).as_deref(),
            Some("/home/me/notes.txt")
        );
        assert_eq!(local_browser_path("/", false).as_deref(), Some("/"));
        assert_eq!(
            local_native_path("/home/me/notes.txt", false).as_deref(),
            Some("/home/me/notes.txt")
        );
    }

    #[test]
    fn shows_nothing_for_a_path_that_is_not_absolute() {
        assert_eq!(local_browser_path("notes.txt", false), None);
        assert_eq!(local_browser_path("", false), None);
    }

    #[test]
    fn puts_a_windows_drive_below_one_root() {
        assert_eq!(
            local_browser_path("C:\\Users\\me", true).as_deref(),
            Some("/C:/Users/me")
        );
        assert_eq!(local_browser_path("c:\\", true).as_deref(), Some("/C:"));
        assert_eq!(local_browser_path("D:", true).as_deref(), Some("/D:"));
        assert_eq!(
            local_browser_path("C:/Users//me/", true).as_deref(),
            Some("/C:/Users/me")
        );
    }

    #[test]
    fn has_no_place_for_a_windows_path_without_a_drive() {
        assert_eq!(
            local_browser_path("\\\\server\\share\\file.txt", true),
            None
        );
        assert_eq!(local_browser_path("/home/me", true), None);
        assert_eq!(local_browser_path("Users\\me", true), None);
    }

    #[test]
    fn gives_windows_its_own_paths_back() {
        assert_eq!(
            local_native_path("/C:/Users/me", true).as_deref(),
            Some("C:\\Users\\me")
        );
        assert_eq!(local_native_path("/C:", true).as_deref(), Some("C:\\"));
        assert_eq!(local_native_path("/c:/", true).as_deref(), Some("C:\\"));
    }

    #[test]
    fn names_no_windows_path_for_the_list_of_drives_or_a_path_outside_them() {
        assert_eq!(local_native_path("/", true), None);
        assert_eq!(local_native_path("/Users/me", true), None);
        assert_eq!(local_native_path("C:\\Users", true), None);
    }

    #[test]
    fn round_trips_a_windows_path() {
        let native = "E:\\work\\site\\index.html";
        let browser = local_browser_path(native, true).unwrap();
        assert_eq!(local_native_path(&browser, true).as_deref(), Some(native));
    }

    // The WSL share (shared/src/wsl.ts, the cases of tests/unit/shared/wsl.test.ts that
    // concern the file browser).

    #[test]
    fn puts_the_files_of_a_wsl_distribution_below_one_folder() {
        assert_eq!(
            wsl_share_parts("\\\\wsl.localhost\\Ubuntu\\home\\me"),
            Some(("Ubuntu".into(), "/home/me".into()))
        );
        assert_eq!(
            wsl_share_parts("//WSL$/Ubuntu"),
            Some(("Ubuntu".into(), "/".into()))
        );
        assert_eq!(wsl_share_parts("\\\\server\\share"), None);
        assert_eq!(wsl_share_parts("\\\\wsl.localhost\\"), None);
        assert_eq!(
            local_browser_path("\\\\wsl.localhost\\Ubuntu\\home\\me", true).as_deref(),
            Some("/wsl.localhost/Ubuntu/home/me")
        );
        assert_eq!(
            local_browser_path("\\\\wsl$\\Ubuntu\\", true).as_deref(),
            Some("/wsl.localhost/Ubuntu")
        );
        assert_eq!(
            local_native_path("/wsl.localhost/Ubuntu/home/me", true).as_deref(),
            Some("\\\\wsl.localhost\\Ubuntu\\home\\me")
        );
        assert_eq!(
            local_native_path("/wsl.localhost/Ubuntu", true).as_deref(),
            Some("\\\\wsl.localhost\\Ubuntu\\")
        );
        assert_eq!(local_native_path("/wsl.localhost", true), None);
        assert_eq!(local_native_path("/wsl.localhost/", true), None);
    }

    #[test]
    fn takes_the_long_form_off_a_resolved_windows_path() {
        assert_eq!(plain_windows_path(r"\\?\C:\Users\me"), r"C:\Users\me");
        assert_eq!(
            plain_windows_path(r"\\?\UNC\wsl.localhost\Ubuntu\home"),
            r"\\wsl.localhost\Ubuntu\home"
        );
        assert_eq!(plain_windows_path(r"C:\Users"), r"C:\Users");
    }
}
