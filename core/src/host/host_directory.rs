//! A drive that is a directory on the host.
//!
//! This is the drive a frontend mounts: point it at a directory and the
//! guest sees what is in there as a DOS drive. It is the one place in
//! the core that touches the host's files, and it does so only for the
//! directory it was given.
//!
//! It answers requests as the [`Drive`] trait says a drive should. A
//! host directory is not a DOS disk, though, and the differences have
//! to be settled somewhere. This is how:
//!
//! - **Names.** A host file shows up under its name in capitals. A file
//!   whose name is not a legal DOS name (too long, or with characters
//!   DOS does not allow) is not shown at all. Where two host names come
//!   to the same DOS name, as `readme.txt` and `README.TXT` do on a
//!   host that tells them apart, the guest sees the one that sorts
//!   first. A file the guest makes gets its DOS name, in capitals.
//! - **Staying inside.** The guest cannot name anything outside the
//!   directory, because a [`DosPath`] has no way to say "up". A
//!   symbolic link could still lead out, so a link whose target lies
//!   outside the directory is not shown either. Nothing the guest
//!   cannot see is ever changed or removed.
//! - **Attributes.** The host has one of DOS's attributes: whether a
//!   file may be written. Read-only is that. The hidden, system and
//!   archive attributes are accepted and forgotten.
//! - **Times.** The host keeps a file's time in universal time and DOS
//!   keeps it in local time with no zone. The standard library cannot
//!   say what the local zone is, so the drive is told how far local
//!   time is from universal time and uses that for every file.
//! - **Room.** The standard library cannot say how much room a disk
//!   has either. The drive reports a fixed size, and a write that the
//!   host refuses for lack of room still comes back short as it should.
//!
//! A drive can also be made read-only. Then every request that would
//! change something fails with [`DosError::WriteProtected`], as on a
//! floppy disk with its write-protect tab set. A file on such a drive
//! can still be opened for writing, since a real DOS does not object
//! until the program actually writes.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{
    Access, Attributes, DateTime, DosError, DosName, DosPath, Drive, Entry, FileId, SeekFrom,
};

/// The size the drive says it is: 512 MB.
const REPORTED_TOTAL: u64 = 512 * 1024 * 1024;

/// The room the drive says it has left: 256 MB.
const REPORTED_FREE: u64 = 256 * 1024 * 1024;

/// A file that is open.
#[derive(Debug)]
struct Open {
    file: File,
    /// The path it was opened by, to tell when a request is about a
    /// file that is open.
    path: DosPath,
    /// DOS's position in the file. The host's own position is set from
    /// this before every read and write.
    position: u32,
    access: Access,
}

/// Something in a host directory that the guest can see.
#[derive(Debug)]
struct Found {
    name: DosName,
    path: PathBuf,
    metadata: Metadata,
}

/// A drive whose files are those in a directory on the host.
#[derive(Debug)]
pub struct HostDirectory {
    /// The directory, with any symbolic links on the way to it worked
    /// out, so that other paths can be compared with it.
    root: PathBuf,
    read_only: bool,
    /// How many minutes local time is ahead of universal time.
    utc_offset_minutes: i32,
    /// The files that are open, by the number in their [`FileId`].
    open: BTreeMap<u32, Open>,
    /// The number the next file opened will get.
    next_id: u32,
}

impl HostDirectory {
    /// A drive on the directory at `root`, which the guest may change.
    ///
    /// Fails if `root` is not there or is not a directory.
    pub fn new(root: impl AsRef<Path>) -> io::Result<HostDirectory> {
        let root = fs::canonicalize(root)?;
        if !fs::metadata(&root)?.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                "a drive must be a directory",
            ));
        }
        Ok(HostDirectory {
            root,
            read_only: false,
            utc_offset_minutes: 0,
            open: BTreeMap::new(),
            next_id: 0,
        })
    }

    /// Makes the drive one the guest may read and not change.
    pub fn read_only(mut self) -> HostDirectory {
        self.read_only = true;
        self
    }

    /// Says how many minutes local time is ahead of universal time, or
    /// behind it if negative, for turning file times into the local
    /// times DOS shows. Left alone, file times are shown in universal
    /// time.
    pub fn with_utc_offset(mut self, minutes: i32) -> HostDirectory {
        self.utc_offset_minutes = minutes;
        self
    }

    /// Everything the guest can see in a host directory, in order of
    /// DOS name.
    fn scan(&self, directory: &Path) -> Result<Vec<Found>, DosError> {
        let reader = fs::read_dir(directory).map_err(|_| DosError::PathNotFound)?;
        let mut found = Vec::new();
        for entry in reader.flatten() {
            let host_name = entry.file_name();
            let Some(name) = host_name
                .to_str()
                .and_then(|text| DosName::parse(text).ok())
            else {
                continue;
            };
            let path = entry.path();
            // The directory being read is inside the root, so only a
            // link can lead out of it.
            let is_link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
            if is_link && !self.is_inside(&path) {
                continue;
            }
            // This follows a link to what it points at.
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if metadata.is_file() || metadata.is_dir() {
                found.push(Found {
                    name,
                    path,
                    metadata,
                });
            }
        }
        found.sort_by(|a, b| (a.name, &a.path).cmp(&(b.name, &b.path)));
        found.dedup_by_key(|entry| entry.name);
        Ok(found)
    }

    /// Whether a host path leads to something inside the root once its
    /// links are followed. A link to nowhere counts as outside.
    fn is_inside(&self, path: &Path) -> bool {
        fs::canonicalize(path).is_ok_and(|real| real.starts_with(&self.root))
    }

    /// The host directory a DOS path names.
    fn directory(&self, path: &DosPath) -> Result<PathBuf, DosError> {
        let mut host = self.root.clone();
        for name in path.names() {
            host = self
                .scan(&host)?
                .into_iter()
                .find(|entry| entry.name == *name && entry.metadata.is_dir())
                .ok_or(DosError::PathNotFound)?
                .path;
        }
        Ok(host)
    }

    /// The host directory a path's last name belongs in, and what is
    /// there under that name now, if anything. The root directory
    /// belongs in no directory, so it is not found.
    fn locate(&self, path: &DosPath) -> Result<(PathBuf, Option<Found>), DosError> {
        let (Some(parent), Some(name)) = (path.parent(), path.name()) else {
            return Err(DosError::FileNotFound);
        };
        let directory = self.directory(&parent)?;
        let found = self
            .scan(&directory)?
            .into_iter()
            .find(|entry| entry.name == *name);
        Ok((directory, found))
    }

    /// The file or directory at a path, with the error DOS gives when
    /// it is not there.
    fn find(&self, path: &DosPath) -> Result<Found, DosError> {
        self.locate(path)?.1.ok_or(DosError::FileNotFound)
    }

    /// The host path a new file or directory would get. Fails if the
    /// host has something there already, which can only be something
    /// the guest cannot see.
    fn new_host_path(directory: &Path, path: &DosPath) -> Result<PathBuf, DosError> {
        let name = path.name().ok_or(DosError::AccessDenied)?;
        let host = directory.join(name.to_string());
        if fs::symlink_metadata(&host).is_ok() {
            return Err(DosError::AccessDenied);
        }
        Ok(host)
    }

    /// Fails if the drive may not be changed.
    fn check_writable(&self) -> Result<(), DosError> {
        if self.read_only {
            Err(DosError::WriteProtected)
        } else {
            Ok(())
        }
    }

    /// Whether the path is that of an open file, or has an open file
    /// somewhere under it.
    fn has_open_file(&self, path: &DosPath) -> bool {
        self.open.values().any(|open| open.path.starts_with(path))
    }

    /// Notes a file as open and gives it a number.
    fn open_at(&mut self, file: File, path: &DosPath, access: Access) -> FileId {
        while self.open.contains_key(&self.next_id) {
            self.next_id = self.next_id.wrapping_add(1);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.open.insert(
            id,
            Open {
                file,
                path: path.clone(),
                position: 0,
                access,
            },
        );
        FileId(id)
    }

    fn opened(&mut self, file: FileId) -> Result<&mut Open, DosError> {
        self.open.get_mut(&file.0).ok_or(DosError::InvalidHandle)
    }

    /// What a DOS directory would say about something the host holds.
    fn entry_of(&self, found: &Found) -> Entry {
        let metadata = &found.metadata;
        let (attributes, size) = if metadata.is_dir() {
            (Attributes::DIRECTORY, 0)
        } else if metadata.permissions().readonly() {
            (Attributes::READ_ONLY, length(metadata))
        } else {
            (Attributes::empty(), length(metadata))
        };
        Entry {
            name: found.name,
            attributes,
            size,
            modified: self.local_time(metadata),
        }
    }

    /// When the host says a file was last written, as local time and
    /// kept within the dates DOS can name.
    fn local_time(&self, metadata: &Metadata) -> DateTime {
        let seconds = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs().min(i64::MAX as u64) as i64);
        let local = seconds.saturating_add(i64::from(self.utc_offset_minutes) * 60);
        DateTime::from_seconds_since_1970(local).clamp(DateTime::EARLIEST, DateTime::LATEST)
    }

    /// The host's time for a local date and time.
    fn host_time(&self, time: DateTime) -> SystemTime {
        let local = time.seconds_since_1970();
        let universal = local - i64::from(self.utc_offset_minutes) * 60;
        UNIX_EPOCH + Duration::from_secs(universal.max(0) as u64)
    }
}

/// A file's length as DOS can hold it. A file too long for 32 bits
/// reads as the longest file there can be.
fn length(metadata: &Metadata) -> u32 {
    metadata.len().min(u64::from(u32::MAX)) as u32
}

/// The DOS error for something the host refused.
fn error_for(error: &io::Error) -> DosError {
    match error.kind() {
        ErrorKind::NotFound => DosError::FileNotFound,
        ErrorKind::ReadOnlyFilesystem => DosError::WriteProtected,
        _ => DosError::AccessDenied,
    }
}

/// Lets a host file be written, or not, leaving the rest of its
/// permissions alone.
#[cfg(unix)]
fn set_read_only(path: &Path, read_only: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(path)?.permissions();
    let mode = permissions.mode();
    // Taking write permission away takes it from everyone. Giving it
    // back gives it to the owner alone.
    permissions.set_mode(if read_only {
        mode & !0o222
    } else {
        mode | 0o200
    });
    fs::set_permissions(path, permissions)
}

/// Lets a host file be written, or not.
#[cfg(not(unix))]
fn set_read_only(path: &Path, read_only: bool) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(read_only);
    fs::set_permissions(path, permissions)
}

impl Drive for HostDirectory {
    fn open(&mut self, path: &DosPath, access: Access) -> Result<FileId, DosError> {
        if path.is_root() {
            return Err(DosError::AccessDenied);
        }
        let found = self.find(path)?;
        if found.metadata.is_dir() {
            return Err(DosError::AccessDenied);
        }
        if access.writes() && found.metadata.permissions().readonly() {
            return Err(DosError::AccessDenied);
        }
        let file = OpenOptions::new()
            .read(true)
            .write(access.writes() && !self.read_only)
            .open(&found.path)
            .map_err(|error| error_for(&error))?;
        Ok(self.open_at(file, path, access))
    }

    fn create(&mut self, path: &DosPath, attributes: Attributes) -> Result<FileId, DosError> {
        if attributes.intersects(Attributes::DIRECTORY | Attributes::VOLUME_LABEL) || path.is_root()
        {
            return Err(DosError::AccessDenied);
        }
        let (directory, found) = match self.locate(path) {
            Ok(located) => located,
            Err(DosError::FileNotFound) => return Err(DosError::PathNotFound),
            Err(error) => return Err(error),
        };
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let host = match found {
            Some(old) => {
                if old.metadata.is_dir()
                    || old.metadata.permissions().readonly()
                    || self.has_open_file(path)
                {
                    return Err(DosError::AccessDenied);
                }
                options.truncate(true);
                old.path
            }
            None => {
                options.create_new(true);
                HostDirectory::new_host_path(&directory, path)?
            }
        };
        self.check_writable()?;
        let file = options.open(&host).map_err(|error| error_for(&error))?;
        // The file stays writable through this handle, as it does in
        // DOS, and is read-only to whoever opens it next.
        set_read_only(&host, attributes.contains(Attributes::READ_ONLY))
            .map_err(|error| error_for(&error))?;
        Ok(self.open_at(file, path, Access::ReadWrite))
    }

    fn read(&mut self, file: FileId, buffer: &mut [u8]) -> Result<usize, DosError> {
        let open = self.opened(file)?;
        if !open.access.reads() {
            return Err(DosError::AccessDenied);
        }
        open.file
            .seek(io::SeekFrom::Start(u64::from(open.position)))
            .map_err(|error| error_for(&error))?;
        let mut count = 0;
        while count < buffer.len() {
            match open.file.read(&mut buffer[count..]) {
                Ok(0) => break,
                Ok(more) => count += more,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if count == 0 => return Err(error_for(&error)),
                Err(_) => break,
            }
        }
        open.position = open.position.wrapping_add(count as u32);
        Ok(count)
    }

    fn write(&mut self, file: FileId, bytes: &[u8]) -> Result<usize, DosError> {
        let read_only = self.read_only;
        let open = self.opened(file)?;
        if !open.access.writes() {
            return Err(DosError::AccessDenied);
        }
        if read_only {
            return Err(DosError::WriteProtected);
        }
        // A file cannot grow past the 32 bits DOS has for its length.
        let room = (u32::MAX - open.position) as usize;
        let bytes = &bytes[..bytes.len().min(room)];
        if bytes.is_empty() {
            return Ok(0);
        }
        open.file
            .seek(io::SeekFrom::Start(u64::from(open.position)))
            .map_err(|error| error_for(&error))?;
        let mut count = 0;
        while count < bytes.len() {
            match open.file.write(&bytes[count..]) {
                Ok(0) => break,
                Ok(more) => count += more,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                // A full disk is not an error to DOS. It is a write
                // that comes back short.
                Err(error) if error.kind() == ErrorKind::StorageFull => break,
                Err(error) if count == 0 => return Err(error_for(&error)),
                Err(_) => break,
            }
        }
        open.position += count as u32;
        Ok(count)
    }

    fn truncate(&mut self, file: FileId) -> Result<(), DosError> {
        let read_only = self.read_only;
        let open = self.opened(file)?;
        if !open.access.writes() {
            return Err(DosError::AccessDenied);
        }
        if read_only {
            return Err(DosError::WriteProtected);
        }
        open.file
            .set_len(u64::from(open.position))
            .map_err(|error| error_for(&error))
    }

    fn seek(&mut self, file: FileId, to: SeekFrom) -> Result<u32, DosError> {
        let open = self.opened(file)?;
        let metadata = open.file.metadata().map_err(|error| error_for(&error))?;
        open.position = to.resolve(open.position, length(&metadata));
        Ok(open.position)
    }

    fn modified(&mut self, file: FileId) -> Result<DateTime, DosError> {
        let metadata = self
            .opened(file)?
            .file
            .metadata()
            .map_err(|error| error_for(&error))?;
        Ok(self.local_time(&metadata))
    }

    fn set_modified(&mut self, file: FileId, time: DateTime) -> Result<(), DosError> {
        self.opened(file)?;
        if !time.is_valid() {
            return Err(DosError::InvalidData);
        }
        self.check_writable()?;
        let host_time = self.host_time(time);
        self.opened(file)?
            .file
            .set_modified(host_time)
            .map_err(|error| error_for(&error))
    }

    fn close(&mut self, file: FileId) {
        self.open.remove(&file.0);
    }

    fn entry(&mut self, path: &DosPath) -> Result<Entry, DosError> {
        let found = self.find(path)?;
        Ok(self.entry_of(&found))
    }

    fn list(&mut self, directory: &DosPath) -> Result<Vec<Entry>, DosError> {
        let host = self.directory(directory)?;
        Ok(self
            .scan(&host)?
            .iter()
            .map(|found| self.entry_of(found))
            .collect())
    }

    fn delete(&mut self, path: &DosPath) -> Result<(), DosError> {
        if path.is_root() {
            return Err(DosError::AccessDenied);
        }
        let found = self.find(path)?;
        if found.metadata.is_dir()
            || found.metadata.permissions().readonly()
            || self.has_open_file(path)
        {
            return Err(DosError::AccessDenied);
        }
        self.check_writable()?;
        // If the name is a link, this removes the link and leaves what
        // it points at.
        fs::remove_file(&found.path).map_err(|error| error_for(&error))
    }

    fn rename(&mut self, from: &DosPath, to: &DosPath) -> Result<(), DosError> {
        if from.is_root() || to.is_root() {
            return Err(DosError::AccessDenied);
        }
        let found = self.find(from)?;
        let (directory, in_the_way) = match self.locate(to) {
            Ok(located) => located,
            Err(DosError::FileNotFound) => return Err(DosError::PathNotFound),
            Err(error) => return Err(error),
        };
        if in_the_way.is_some()
            || self.has_open_file(from)
            || (found.metadata.is_dir() && from.parent() != to.parent())
        {
            return Err(DosError::AccessDenied);
        }
        let host = HostDirectory::new_host_path(&directory, to)?;
        self.check_writable()?;
        fs::rename(&found.path, host).map_err(|error| error_for(&error))
    }

    fn make_directory(&mut self, path: &DosPath) -> Result<(), DosError> {
        if path.is_root() {
            return Err(DosError::AccessDenied);
        }
        let (directory, found) = self.locate(path)?;
        if found.is_some() {
            return Err(DosError::AccessDenied);
        }
        let host = HostDirectory::new_host_path(&directory, path)?;
        self.check_writable()?;
        fs::create_dir(host).map_err(|error| error_for(&error))
    }

    fn remove_directory(&mut self, path: &DosPath) -> Result<(), DosError> {
        if path.is_root() {
            return Err(DosError::AccessDenied);
        }
        let found = self
            .find(path)
            .ok()
            .filter(|found| found.metadata.is_dir())
            .ok_or(DosError::PathNotFound)?;
        // Anything at all in the host directory keeps it, including
        // what the guest cannot see.
        let occupied = fs::read_dir(&found.path)
            .map_err(|error| error_for(&error))?
            .next()
            .is_some();
        if occupied {
            return Err(DosError::AccessDenied);
        }
        self.check_writable()?;
        fs::remove_dir(&found.path).map_err(|_| DosError::AccessDenied)
    }

    fn set_attributes(&mut self, path: &DosPath, attributes: Attributes) -> Result<(), DosError> {
        let found = self.find(path)?;
        self.check_writable()?;
        if found.metadata.is_dir() {
            // A host directory that cannot be written is one nothing
            // can be added to, which is not what DOS means by a
            // read-only directory.
            return Ok(());
        }
        set_read_only(&found.path, attributes.contains(Attributes::READ_ONLY))
            .map_err(|error| error_for(&error))
    }

    fn total_bytes(&self) -> u64 {
        REPORTED_TOTAL
    }

    fn free_bytes(&self) -> u64 {
        if self.read_only { 0 } else { REPORTED_FREE }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A directory on the host that lasts as long as one test.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "ferricdos-test-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(&path).unwrap();
            Scratch(path)
        }

        /// A scratch directory with a file in it, a directory, and a
        /// file in that.
        fn stocked() -> Scratch {
            let scratch = Scratch::new();
            scratch.write("readme.txt", b"Hello, world");
            scratch.write("Games/rogue.exe", b"MZ");
            scratch
        }

        fn host(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        /// Puts a file in the directory from outside the emulator.
        fn write(&self, name: &str, bytes: &[u8]) {
            let path = self.host(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }

        /// Reads a file in the directory from outside the emulator.
        fn read(&self, name: &str) -> Option<Vec<u8>> {
            fs::read(self.host(name)).ok()
        }

        fn drive(&self) -> HostDirectory {
            HostDirectory::new(&self.0).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn path(text: &str) -> DosPath {
        DosPath::parse(text).unwrap()
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(|entry| entry.name.to_string()).collect()
    }

    /// Everything a file holds, read through the drive.
    fn read_all(drive: &mut HostDirectory, file: FileId) -> Vec<u8> {
        drive.seek(file, SeekFrom::Start(0)).unwrap();
        let mut bytes = vec![0; 100];
        let count = drive.read(file, &mut bytes).unwrap();
        bytes.truncate(count);
        bytes
    }

    const NOON: DateTime = DateTime {
        year: 1991,
        month: 6,
        day: 9,
        hour: 12,
        minute: 0,
        second: 0,
        hundredths: 0,
    };

    // --- Making a drive ----------------------------------------------------

    #[test]
    fn a_drive_needs_a_directory_that_is_there() {
        let scratch = Scratch::stocked();
        assert!(HostDirectory::new(scratch.host("Games")).is_ok());
        assert!(HostDirectory::new(scratch.host("missing")).is_err());
        assert!(HostDirectory::new(scratch.host("readme.txt")).is_err());
    }

    // --- Names -------------------------------------------------------------

    #[test]
    fn host_files_show_up_in_capitals_and_in_order() {
        let scratch = Scratch::stocked();
        scratch.write("autoexec.bat", b"");
        let mut drive = scratch.drive();
        let root = drive.list(&DosPath::root()).unwrap();
        assert_eq!(names(&root), ["AUTOEXEC.BAT", "GAMES", "README.TXT"]);
        let games = drive.list(&path("GAMES")).unwrap();
        assert_eq!(names(&games), ["ROGUE.EXE"]);
    }

    #[test]
    fn a_file_whose_name_dos_could_not_hold_is_not_shown() {
        let scratch = Scratch::new();
        scratch.write("a long file name.txt", b"");
        scratch.write("document.html", b"");
        scratch.write(".hidden", b"");
        scratch.write("fine.txt", b"");
        let mut drive = scratch.drive();
        assert_eq!(names(&drive.list(&DosPath::root()).unwrap()), ["FINE.TXT"]);
    }

    #[test]
    fn two_host_names_for_one_dos_name_show_as_one_file() {
        let scratch = Scratch::new();
        // On a host that does not tell these apart, the second write
        // goes to the first file, and there is one file either way.
        scratch.write("NOTES.TXT", b"capitals");
        scratch.write("notes.txt", b"small");
        let mut drive = scratch.drive();
        assert_eq!(names(&drive.list(&DosPath::root()).unwrap()), ["NOTES.TXT"]);
        let file = drive.open(&path("NOTES.TXT"), Access::Read).unwrap();
        let on_host = scratch.read("NOTES.TXT").unwrap();
        assert_eq!(read_all(&mut drive, file), on_host);
    }

    #[test]
    fn a_file_the_guest_makes_gets_its_name_in_capitals() {
        let scratch = Scratch::new();
        let mut drive = scratch.drive();
        let file = drive.create(&path("new.txt"), Attributes::empty()).unwrap();
        drive.write(file, b"abc").unwrap();
        drive.close(file);
        let on_host: Vec<_> = fs::read_dir(&scratch.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(on_host, ["NEW.TXT"]);
        assert_eq!(scratch.read("NEW.TXT"), Some(b"abc".to_vec()));
    }

    // --- Opening and reading -------------------------------------------------

    #[test]
    fn a_host_file_can_be_read() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        let mut bytes = [0; 7];
        assert_eq!(drive.read(file, &mut bytes), Ok(7));
        assert_eq!(&bytes, b"Hello, ");
        assert_eq!(drive.read(file, &mut bytes), Ok(5));
        assert_eq!(&bytes[..5], b"world");
        assert_eq!(drive.read(file, &mut bytes), Ok(0));
    }

    #[test]
    fn a_file_in_a_directory_can_be_read() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("GAMES\\ROGUE.EXE"), Access::Read).unwrap();
        assert_eq!(read_all(&mut drive, file), b"MZ");
    }

    #[test]
    fn opening_what_is_not_there_says_which_part_is_missing() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(
            drive.open(&path("MISSING.TXT"), Access::Read),
            Err(DosError::FileNotFound)
        );
        assert_eq!(
            drive.open(&path("NOWHERE\\ROGUE.EXE"), Access::Read),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.open(&path("README.TXT\\ROGUE.EXE"), Access::Read),
            Err(DosError::PathNotFound)
        );
    }

    #[test]
    fn a_directory_cannot_be_opened() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(
            drive.open(&path("GAMES"), Access::Read),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.open(&DosPath::root(), Access::Read),
            Err(DosError::AccessDenied)
        );
    }

    #[test]
    fn a_file_can_be_open_twice_with_a_position_each() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let first = drive.open(&path("README.TXT"), Access::Read).unwrap();
        let second = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_ne!(first, second);
        drive.seek(first, SeekFrom::Start(7)).unwrap();
        let mut bytes = [0; 5];
        drive.read(second, &mut bytes).unwrap();
        assert_eq!(&bytes, b"Hello");
        drive.read(first, &mut bytes).unwrap();
        assert_eq!(&bytes, b"world");
    }

    #[test]
    fn a_closed_file_is_no_longer_known() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::ReadWrite).unwrap();
        drive.close(file);
        assert_eq!(drive.read(file, &mut [0; 4]), Err(DosError::InvalidHandle));
        assert_eq!(drive.write(file, b"x"), Err(DosError::InvalidHandle));
        assert_eq!(drive.truncate(file), Err(DosError::InvalidHandle));
        assert_eq!(
            drive.seek(file, SeekFrom::Start(0)),
            Err(DosError::InvalidHandle)
        );
        assert_eq!(drive.modified(file), Err(DosError::InvalidHandle));
        assert_eq!(drive.set_modified(file, NOON), Err(DosError::InvalidHandle));
        drive.close(file);
    }

    #[test]
    fn reading_past_the_end_gets_nothing() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        drive.seek(file, SeekFrom::Start(1000)).unwrap();
        assert_eq!(drive.read(file, &mut [0; 4]), Ok(0));
        drive.seek(file, SeekFrom::Start(0)).unwrap();
        assert_eq!(drive.seek(file, SeekFrom::Current(-1)), Ok(0xFFFF_FFFF));
        assert_eq!(drive.read(file, &mut [0; 4]), Ok(0));
    }

    // --- Writing -----------------------------------------------------------

    #[test]
    fn writing_changes_the_host_file() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::Write).unwrap();
        drive.seek(file, SeekFrom::Start(7)).unwrap();
        assert_eq!(drive.write(file, b"everyone"), Ok(8));
        assert_eq!(drive.seek(file, SeekFrom::Current(0)), Ok(15));
        assert_eq!(drive.seek(file, SeekFrom::End(0)), Ok(15));
        drive.close(file);
        assert_eq!(
            scratch.read("readme.txt"),
            Some(b"Hello, everyone".to_vec())
        );
    }

    #[test]
    fn writing_past_the_end_fills_the_gap_with_zeros() {
        let scratch = Scratch::new();
        let mut drive = scratch.drive();
        let file = drive.create(&path("GAP"), Attributes::empty()).unwrap();
        drive.seek(file, SeekFrom::Start(3)).unwrap();
        assert_eq!(drive.write(file, b"x"), Ok(1));
        assert_eq!(scratch.read("GAP"), Some(b"\0\0\0x".to_vec()));
    }

    #[test]
    fn writing_nothing_changes_nothing() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::Write).unwrap();
        drive.seek(file, SeekFrom::Start(5)).unwrap();
        assert_eq!(drive.write(file, b""), Ok(0));
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello, world".to_vec()));
    }

    #[test]
    fn a_file_cannot_grow_past_what_dos_can_count() {
        let scratch = Scratch::new();
        let mut drive = scratch.drive();
        let file = drive.create(&path("A"), Attributes::empty()).unwrap();
        drive.seek(file, SeekFrom::Start(0xFFFF_FFFF)).unwrap();
        assert_eq!(drive.write(file, b"x"), Ok(0));
        assert_eq!(scratch.read("A"), Some(vec![]));
    }

    #[test]
    fn a_file_does_only_what_it_was_opened_for() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let reader = drive.open(&path("README.TXT"), Access::Read).unwrap();
        let writer = drive.open(&path("README.TXT"), Access::Write).unwrap();
        assert_eq!(drive.write(reader, b"x"), Err(DosError::AccessDenied));
        assert_eq!(drive.truncate(reader), Err(DosError::AccessDenied));
        assert_eq!(drive.read(writer, &mut [0; 4]), Err(DosError::AccessDenied));
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello, world".to_vec()));
    }

    #[test]
    fn truncating_cuts_the_file_off_or_fills_it_out() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::Write).unwrap();
        drive.seek(file, SeekFrom::Start(5)).unwrap();
        assert_eq!(drive.truncate(file), Ok(()));
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello".to_vec()));
        drive.seek(file, SeekFrom::Start(7)).unwrap();
        assert_eq!(drive.truncate(file), Ok(()));
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello\0\0".to_vec()));
    }

    // --- Creating ----------------------------------------------------------

    #[test]
    fn a_created_file_is_empty_and_open_both_ways() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive
            .create(&path("GAMES\\NEW.SAV"), Attributes::ARCHIVE)
            .unwrap();
        assert_eq!(drive.write(file, b"abc"), Ok(3));
        assert_eq!(read_all(&mut drive, file), b"abc");
        assert_eq!(scratch.read("Games/NEW.SAV"), Some(b"abc".to_vec()));
    }

    #[test]
    fn creating_over_a_file_empties_it_and_keeps_its_host_name() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive
            .create(&path("README.TXT"), Attributes::empty())
            .unwrap();
        assert_eq!(read_all(&mut drive, file), b"");
        assert_eq!(scratch.read("readme.txt"), Some(vec![]));
        assert_eq!(names(&drive.list(&DosPath::root()).unwrap()).len(), 2);
    }

    #[test]
    fn a_file_cannot_be_created_where_it_may_not_go() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let none = Attributes::empty();
        assert_eq!(
            drive.create(&path("NOWHERE\\NEW.TXT"), none),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.create(&path("README.TXT\\NEW.TXT"), none),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.create(&path("GAMES"), none),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.create(&DosPath::root(), none),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.create(&path("NEW"), Attributes::DIRECTORY),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.create(&path("NEW"), Attributes::VOLUME_LABEL),
            Err(DosError::AccessDenied)
        );
        assert_eq!(scratch.read("NEW"), None);
    }

    #[test]
    fn a_read_only_or_open_file_cannot_be_created_over() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let _open = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(
            drive.create(&path("README.TXT"), Attributes::empty()),
            Err(DosError::AccessDenied)
        );
        drive
            .set_attributes(&path("GAMES\\ROGUE.EXE"), Attributes::READ_ONLY)
            .unwrap();
        assert_eq!(
            drive.create(&path("GAMES\\ROGUE.EXE"), Attributes::empty()),
            Err(DosError::AccessDenied)
        );
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello, world".to_vec()));
        assert_eq!(scratch.read("Games/rogue.exe"), Some(b"MZ".to_vec()));
    }

    #[test]
    fn a_file_created_read_only_can_still_be_written_until_it_is_closed() {
        let scratch = Scratch::new();
        let mut drive = scratch.drive();
        let file = drive.create(&path("A"), Attributes::READ_ONLY).unwrap();
        assert_eq!(drive.write(file, b"abc"), Ok(3));
        drive.close(file);
        assert_eq!(
            drive.entry(&path("A")).unwrap().attributes,
            Attributes::READ_ONLY
        );
        assert_eq!(
            drive.open(&path("A"), Access::Write),
            Err(DosError::AccessDenied)
        );
        assert_eq!(scratch.read("A"), Some(b"abc".to_vec()));
    }

    // --- Entries, attributes and times ---------------------------------------

    #[test]
    fn an_entry_says_what_the_host_knows() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let readme = drive.entry(&path("README.TXT")).unwrap();
        assert_eq!(readme.name, DosName::parse("README.TXT").unwrap());
        assert_eq!(readme.size, 12);
        assert_eq!(readme.attributes, Attributes::empty());

        let games = drive.entry(&path("GAMES")).unwrap();
        assert_eq!(games.size, 0);
        assert_eq!(games.attributes, Attributes::DIRECTORY);
    }

    #[test]
    fn there_is_no_entry_for_what_is_not_there_or_for_the_root() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(drive.entry(&path("MISSING")), Err(DosError::FileNotFound));
        assert_eq!(
            drive.entry(&path("NOWHERE\\A")),
            Err(DosError::PathNotFound)
        );
        assert_eq!(drive.entry(&DosPath::root()), Err(DosError::FileNotFound));
    }

    #[test]
    fn only_a_directory_can_be_listed() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(drive.list(&path("README.TXT")), Err(DosError::PathNotFound));
        assert_eq!(drive.list(&path("NOWHERE")), Err(DosError::PathNotFound));
    }

    #[test]
    fn read_only_is_the_one_attribute_that_sticks() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let readme = path("README.TXT");
        drive
            .set_attributes(&readme, Attributes::READ_ONLY | Attributes::HIDDEN)
            .unwrap();
        assert_eq!(
            drive.entry(&readme).unwrap().attributes,
            Attributes::READ_ONLY
        );
        assert!(
            fs::metadata(scratch.host("readme.txt"))
                .unwrap()
                .permissions()
                .readonly()
        );
        assert_eq!(
            drive.open(&readme, Access::ReadWrite),
            Err(DosError::AccessDenied)
        );
        assert!(drive.open(&readme, Access::Read).is_ok());

        drive.set_attributes(&readme, Attributes::ARCHIVE).unwrap();
        assert_eq!(
            drive.entry(&readme).unwrap().attributes,
            Attributes::empty()
        );
        assert!(drive.open(&readme, Access::ReadWrite).is_ok());
    }

    #[test]
    fn attributes_leave_a_directory_alone() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        drive
            .set_attributes(&path("GAMES"), Attributes::READ_ONLY)
            .unwrap();
        assert_eq!(
            drive.entry(&path("GAMES")).unwrap().attributes,
            Attributes::DIRECTORY
        );
        assert!(
            drive
                .create(&path("GAMES\\NEW"), Attributes::empty())
                .is_ok()
        );
    }

    #[test]
    fn attributes_cannot_be_set_on_what_is_not_there() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let none = Attributes::empty();
        assert_eq!(
            drive.set_attributes(&path("MISSING"), none),
            Err(DosError::FileNotFound)
        );
        assert_eq!(
            drive.set_attributes(&path("NOWHERE\\A"), none),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.set_attributes(&DosPath::root(), none),
            Err(DosError::FileNotFound)
        );
    }

    #[test]
    fn a_file_keeps_the_time_it_is_given() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(drive.set_modified(file, NOON), Ok(()));
        assert_eq!(drive.modified(file), Ok(NOON));
        assert_eq!(drive.entry(&path("README.TXT")).unwrap().modified, NOON);

        let on_host = fs::metadata(scratch.host("readme.txt"))
            .unwrap()
            .modified()
            .unwrap();
        let seconds = on_host.duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(seconds as i64, NOON.seconds_since_1970());
    }

    #[test]
    fn a_time_is_shown_as_far_from_universal_time_as_the_drive_is_told() {
        let scratch = Scratch::stocked();
        let mut universal = scratch.drive();
        let file = universal.open(&path("README.TXT"), Access::Read).unwrap();
        universal.set_modified(file, NOON).unwrap();

        let five_hours_behind = DateTime { hour: 7, ..NOON };
        let mut drive = scratch.drive().with_utc_offset(-5 * 60);
        assert_eq!(
            drive.entry(&path("README.TXT")).unwrap().modified,
            five_hours_behind
        );
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(drive.modified(file), Ok(five_hours_behind));

        // Setting the local time moves the host's by the same amount.
        drive.set_modified(file, NOON).unwrap();
        assert_eq!(
            universal.entry(&path("README.TXT")).unwrap().modified,
            DateTime { hour: 17, ..NOON }
        );
    }

    #[test]
    fn a_time_dos_cannot_name_shows_as_the_nearest_it_can() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let host_file = File::options()
            .write(true)
            .open(scratch.host("readme.txt"))
            .unwrap();
        host_file.set_modified(UNIX_EPOCH).unwrap();
        assert_eq!(
            drive.entry(&path("README.TXT")).unwrap().modified,
            DateTime::EARLIEST
        );
    }

    #[test]
    fn a_time_that_does_not_exist_cannot_be_set() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        let nonsense = DateTime { month: 13, ..NOON };
        assert_eq!(
            drive.set_modified(file, nonsense),
            Err(DosError::InvalidData)
        );
    }

    // --- Deleting, renaming and directories ----------------------------------

    #[test]
    fn a_file_can_be_deleted() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(drive.delete(&path("README.TXT")), Ok(()));
        assert_eq!(scratch.read("readme.txt"), None);
        assert_eq!(
            drive.delete(&path("README.TXT")),
            Err(DosError::FileNotFound)
        );
    }

    #[test]
    fn some_things_cannot_be_deleted() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(drive.delete(&path("GAMES")), Err(DosError::AccessDenied));
        assert_eq!(drive.delete(&DosPath::root()), Err(DosError::AccessDenied));
        assert_eq!(
            drive.delete(&path("NOWHERE\\A")),
            Err(DosError::PathNotFound)
        );

        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(
            drive.delete(&path("README.TXT")),
            Err(DosError::AccessDenied)
        );
        drive.close(file);
        drive
            .set_attributes(&path("README.TXT"), Attributes::READ_ONLY)
            .unwrap();
        assert_eq!(
            drive.delete(&path("README.TXT")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello, world".to_vec()));
    }

    #[test]
    fn a_file_can_be_renamed_and_moved() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(drive.rename(&path("README.TXT"), &path("READ.ME")), Ok(()));
        assert_eq!(scratch.read("readme.txt"), None);
        assert_eq!(scratch.read("READ.ME"), Some(b"Hello, world".to_vec()));
        assert_eq!(
            drive.rename(&path("READ.ME"), &path("GAMES\\ROGUE.DOC")),
            Ok(())
        );
        assert_eq!(
            scratch.read("Games/ROGUE.DOC"),
            Some(b"Hello, world".to_vec())
        );
    }

    #[test]
    fn a_rename_needs_both_ends_to_make_sense() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(
            drive.rename(&path("MISSING"), &path("NEW")),
            Err(DosError::FileNotFound)
        );
        assert_eq!(
            drive.rename(&path("NOWHERE\\A"), &path("NEW")),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.rename(&path("README.TXT"), &path("NOWHERE\\NEW")),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.rename(&path("README.TXT"), &path("GAMES")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.rename(&path("README.TXT"), &path("README.TXT")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.rename(&path("README.TXT"), &DosPath::root()),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.rename(&DosPath::root(), &path("NEW")),
            Err(DosError::AccessDenied)
        );
        let _open = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(
            drive.rename(&path("README.TXT"), &path("READ.ME")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello, world".to_vec()));
    }

    #[test]
    fn a_directory_can_be_renamed_where_it_is_and_not_moved() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        drive.make_directory(&path("OTHER")).unwrap();
        assert_eq!(
            drive.rename(&path("GAMES"), &path("OTHER\\GAMES")),
            Err(DosError::AccessDenied)
        );
        let open = drive.open(&path("GAMES\\ROGUE.EXE"), Access::Read).unwrap();
        assert_eq!(
            drive.rename(&path("GAMES"), &path("PLAY")),
            Err(DosError::AccessDenied)
        );
        drive.close(open);
        assert_eq!(drive.rename(&path("GAMES"), &path("PLAY")), Ok(()));
        assert_eq!(scratch.read("PLAY/rogue.exe"), Some(b"MZ".to_vec()));
    }

    #[test]
    fn a_directory_can_be_made_and_removed() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(drive.make_directory(&path("GAMES\\SAVES")), Ok(()));
        assert!(scratch.host("Games/SAVES").is_dir());
        assert!(drive.entry(&path("GAMES\\SAVES")).unwrap().is_directory());
        assert_eq!(drive.remove_directory(&path("GAMES\\SAVES")), Ok(()));
        assert!(!scratch.host("Games/SAVES").exists());
    }

    #[test]
    fn a_directory_cannot_be_made_where_it_may_not_go() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(
            drive.make_directory(&path("NOWHERE\\NEW")),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.make_directory(&path("GAMES")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.make_directory(&path("README.TXT")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.make_directory(&DosPath::root()),
            Err(DosError::AccessDenied)
        );
    }

    #[test]
    fn only_an_empty_directory_can_be_removed() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive();
        assert_eq!(
            drive.remove_directory(&path("GAMES")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.remove_directory(&DosPath::root()),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.remove_directory(&path("README.TXT")),
            Err(DosError::PathNotFound)
        );
        assert_eq!(
            drive.remove_directory(&path("NOWHERE")),
            Err(DosError::PathNotFound)
        );
        assert_eq!(scratch.read("Games/rogue.exe"), Some(b"MZ".to_vec()));
    }

    #[test]
    fn a_directory_holding_only_what_the_guest_cannot_see_is_kept() {
        let scratch = Scratch::new();
        scratch.write("Docs/a long file name.txt", b"keep me");
        let mut drive = scratch.drive();
        assert_eq!(drive.list(&path("DOCS")), Ok(vec![]));
        assert_eq!(
            drive.remove_directory(&path("DOCS")),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            scratch.read("Docs/a long file name.txt"),
            Some(b"keep me".to_vec())
        );
    }

    // --- A read-only drive ---------------------------------------------------

    #[test]
    fn a_read_only_drive_can_be_read() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive().read_only();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(read_all(&mut drive, file), b"Hello, world");
        assert_eq!(drive.list(&DosPath::root()).unwrap().len(), 2);
        assert_eq!(drive.free_bytes(), 0);
    }

    #[test]
    fn a_read_only_drive_lets_a_file_open_for_writing_and_refuses_the_write() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive().read_only();
        let file = drive.open(&path("README.TXT"), Access::ReadWrite).unwrap();
        assert_eq!(read_all(&mut drive, file), b"Hello, world");
        assert_eq!(drive.write(file, b"x"), Err(DosError::WriteProtected));
        assert_eq!(drive.truncate(file), Err(DosError::WriteProtected));
        assert_eq!(
            drive.set_modified(file, NOON),
            Err(DosError::WriteProtected)
        );
        assert_eq!(scratch.read("readme.txt"), Some(b"Hello, world".to_vec()));
    }

    #[test]
    fn a_read_only_drive_refuses_every_change() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive().read_only();
        let none = Attributes::empty();
        let refused = Err(DosError::WriteProtected);
        assert_eq!(drive.create(&path("NEW.TXT"), none), refused);
        assert_eq!(drive.create(&path("README.TXT"), none), refused);
        assert_eq!(
            drive.delete(&path("README.TXT")),
            Err(DosError::WriteProtected)
        );
        assert_eq!(
            drive.rename(&path("README.TXT"), &path("READ.ME")),
            Err(DosError::WriteProtected)
        );
        assert_eq!(
            drive.make_directory(&path("NEW")),
            Err(DosError::WriteProtected)
        );
        scratch.write("Empty/placeholder", b"");
        fs::remove_file(scratch.host("Empty/placeholder")).unwrap();
        assert_eq!(
            drive.remove_directory(&path("EMPTY")),
            Err(DosError::WriteProtected)
        );
        assert_eq!(
            drive.set_attributes(&path("README.TXT"), Attributes::READ_ONLY),
            Err(DosError::WriteProtected)
        );

        assert_eq!(scratch.read("readme.txt"), Some(b"Hello, world".to_vec()));
        assert_eq!(scratch.read("NEW.TXT"), None);
        assert!(scratch.host("Empty").is_dir());
        assert!(!scratch.host("NEW").exists());
    }

    #[test]
    fn a_read_only_drive_still_says_what_is_missing_first() {
        let scratch = Scratch::stocked();
        let mut drive = scratch.drive().read_only();
        assert_eq!(drive.delete(&path("MISSING")), Err(DosError::FileNotFound));
        assert_eq!(
            drive.create(&path("NOWHERE\\A"), Attributes::empty()),
            Err(DosError::PathNotFound)
        );
    }

    // --- Room ----------------------------------------------------------------

    #[test]
    fn the_drive_reports_a_fixed_size() {
        let scratch = Scratch::new();
        let drive = scratch.drive();
        assert_eq!(drive.total_bytes(), 512 * 1024 * 1024);
        assert_eq!(drive.free_bytes(), 256 * 1024 * 1024);
    }

    // --- Staying inside the directory ----------------------------------------

    #[cfg(unix)]
    mod links {
        use std::os::unix::fs::symlink;

        use super::*;

        /// A drive directory beside a directory the guest must not
        /// reach, which holds a file and a directory of its own.
        fn fenced() -> (Scratch, HostDirectory) {
            let scratch = Scratch::new();
            scratch.write("drive/inside.txt", b"inside");
            scratch.write("drive/Sub/deep.txt", b"deep");
            scratch.write("secret/private.txt", b"private");
            let drive = HostDirectory::new(scratch.host("drive")).unwrap();
            (scratch, drive)
        }

        #[test]
        fn a_link_that_leads_out_of_the_directory_is_not_shown() {
            let (scratch, mut drive) = fenced();
            symlink(
                scratch.host("secret/private.txt"),
                scratch.host("drive/file.lnk"),
            )
            .unwrap();
            symlink(scratch.host("secret"), scratch.host("drive/dir")).unwrap();
            symlink("../secret/private.txt", scratch.host("drive/relative")).unwrap();

            let root = drive.list(&DosPath::root()).unwrap();
            assert_eq!(names(&root), ["INSIDE.TXT", "SUB"]);
            assert_eq!(
                drive.open(&path("FILE.LNK"), Access::Read),
                Err(DosError::FileNotFound)
            );
            assert_eq!(
                drive.open(&path("RELATIVE"), Access::Read),
                Err(DosError::FileNotFound)
            );
            assert_eq!(
                drive.open(&path("DIR\\PRIVATE.TXT"), Access::Read),
                Err(DosError::PathNotFound)
            );
            assert_eq!(drive.list(&path("DIR")), Err(DosError::PathNotFound));
        }

        #[test]
        fn a_link_that_leads_out_cannot_be_changed_or_replaced() {
            let (scratch, mut drive) = fenced();
            let link = scratch.host("drive/file.lnk");
            symlink(scratch.host("secret/private.txt"), &link).unwrap();
            symlink(scratch.host("secret"), scratch.host("drive/dir")).unwrap();
            let none = Attributes::empty();

            assert_eq!(
                drive.create(&path("FILE.LNK"), none),
                Err(DosError::AccessDenied)
            );
            assert_eq!(drive.delete(&path("FILE.LNK")), Err(DosError::FileNotFound));
            assert_eq!(
                drive.rename(&path("INSIDE.TXT"), &path("FILE.LNK")),
                Err(DosError::AccessDenied)
            );
            assert_eq!(
                drive.rename(&path("FILE.LNK"), &path("MINE.TXT")),
                Err(DosError::FileNotFound)
            );
            assert_eq!(
                drive.make_directory(&path("FILE.LNK")),
                Err(DosError::AccessDenied)
            );
            assert_eq!(
                drive.create(&path("DIR\\NEW.TXT"), none),
                Err(DosError::PathNotFound)
            );
            assert_eq!(
                drive.remove_directory(&path("DIR")),
                Err(DosError::PathNotFound)
            );

            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(
                scratch.read("secret/private.txt"),
                Some(b"private".to_vec())
            );
            assert_eq!(scratch.read("secret/NEW.TXT"), None);
            assert_eq!(scratch.read("drive/inside.txt"), Some(b"inside".to_vec()));
        }

        #[test]
        fn a_link_to_nowhere_is_not_shown_and_cannot_be_created_through() {
            let (scratch, mut drive) = fenced();
            symlink(
                scratch.host("secret/unborn.txt"),
                scratch.host("drive/dangling"),
            )
            .unwrap();
            assert_eq!(
                names(&drive.list(&DosPath::root()).unwrap()),
                ["INSIDE.TXT", "SUB"]
            );
            assert_eq!(
                drive.create(&path("DANGLING"), Attributes::empty()),
                Err(DosError::AccessDenied)
            );
            assert_eq!(scratch.read("secret/unborn.txt"), None);
        }

        #[test]
        fn a_link_that_stays_inside_the_directory_works() {
            let (scratch, mut drive) = fenced();
            symlink(
                scratch.host("drive/inside.txt"),
                scratch.host("drive/alias.txt"),
            )
            .unwrap();
            symlink(scratch.host("drive/Sub"), scratch.host("drive/also")).unwrap();

            let file = drive.open(&path("ALIAS.TXT"), Access::Read).unwrap();
            assert_eq!(read_all(&mut drive, file), b"inside");
            drive.close(file);
            let file = drive.open(&path("ALSO\\DEEP.TXT"), Access::Read).unwrap();
            assert_eq!(read_all(&mut drive, file), b"deep");
            drive.close(file);

            // Deleting the link leaves what it pointed at.
            assert_eq!(drive.delete(&path("ALIAS.TXT")), Ok(()));
            assert_eq!(scratch.read("drive/inside.txt"), Some(b"inside".to_vec()));
        }

        #[test]
        fn a_drive_reached_through_a_link_still_works() {
            let scratch = Scratch::new();
            scratch.write("real/file.txt", b"here");
            symlink(scratch.host("real"), scratch.host("link")).unwrap();
            let mut drive = HostDirectory::new(scratch.host("link")).unwrap();
            let file = drive.open(&path("FILE.TXT"), Access::Read).unwrap();
            assert_eq!(read_all(&mut drive, file), b"here");
        }
    }

    // --- Through the trait ---------------------------------------------------

    #[test]
    fn the_drive_works_as_a_boxed_drive() {
        let scratch = Scratch::stocked();
        let mut boxed: Box<dyn Drive> = Box::new(scratch.drive());
        let file = boxed.open(&path("README.TXT"), Access::Read).unwrap();
        let mut bytes = [0; 5];
        assert_eq!(boxed.read(file, &mut bytes), Ok(5));
        assert_eq!(&bytes, b"Hello");
    }
}
