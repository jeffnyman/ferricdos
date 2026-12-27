//! A drive that keeps its files in memory.
//!
//! This is the drive the tests use. It touches nothing on the host, it
//! starts out however the test builds it, and when the test is over the
//! test can look at what a program left behind.
//!
//! It answers requests as the [`Drive`] trait says a drive should. Where
//! real DOS would let a program do something that damages a disk, such
//! as deleting a file that is still open, this drive refuses.

use std::collections::BTreeMap;

use super::{Access, Attributes, DateTime, DosError, DosPath, Drive, Entry, FileId, SeekFrom};

/// How many bytes a drive holds unless told otherwise: 32 MB, the most
/// a DOS drive could be before version 4.
const DEFAULT_CAPACITY: u64 = 32 * 1024 * 1024;

/// A file or a directory. A directory has the directory attribute and
/// no bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    attributes: Attributes,
    modified: DateTime,
    bytes: Vec<u8>,
}

impl Node {
    fn file(attributes: Attributes, bytes: Vec<u8>) -> Node {
        Node {
            attributes,
            modified: DateTime::EARLIEST,
            bytes,
        }
    }

    fn directory() -> Node {
        Node::file(Attributes::DIRECTORY, Vec::new())
    }

    fn is_directory(&self) -> bool {
        self.attributes.contains(Attributes::DIRECTORY)
    }
}

/// A file that is open: which one, where its position is, and what it
/// was opened for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Open {
    path: DosPath,
    position: u32,
    access: Access,
}

/// A drive whose files live in memory.
///
/// A new file or directory is dated [`DateTime::EARLIEST`] until
/// something sets its time. A directory lists its entries in order of
/// name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDrive {
    /// Every file and directory but the root, by its path.
    nodes: BTreeMap<DosPath, Node>,
    /// The files that are open, by the number in their [`FileId`].
    open: BTreeMap<u32, Open>,
    /// The number the next file opened will get.
    next_id: u32,
    /// How many bytes of files the drive holds.
    capacity: u64,
}

impl Default for MemoryDrive {
    fn default() -> Self {
        MemoryDrive::new()
    }
}

impl MemoryDrive {
    /// An empty drive with room for 32 MB.
    pub fn new() -> MemoryDrive {
        MemoryDrive::with_capacity(DEFAULT_CAPACITY)
    }

    /// An empty drive with room for `bytes` bytes of files. Directories
    /// take up no room.
    pub fn with_capacity(bytes: u64) -> MemoryDrive {
        MemoryDrive {
            nodes: BTreeMap::new(),
            open: BTreeMap::new(),
            next_id: 0,
            capacity: bytes,
        }
    }

    /// Puts a file on the drive, along with any directories on the way
    /// to it that are not there yet. A file already there is replaced.
    ///
    /// This is for setting a drive up, so it does not mind how full the
    /// drive is. It fails if the path is not a legal one, or if it runs
    /// through a file or ends at a directory.
    pub fn insert(&mut self, path: &str, contents: &[u8]) -> Result<(), DosError> {
        let path = DosPath::parse(path)?;
        if self.is_directory(&path) {
            return Err(DosError::AccessDenied);
        }
        let mut directory = DosPath::root();
        for name in &path.names()[..path.names().len() - 1] {
            directory = directory.join(*name);
            let node = self
                .nodes
                .entry(directory.clone())
                .or_insert_with(Node::directory);
            if !node.is_directory() {
                return Err(DosError::PathNotFound);
            }
        }
        self.nodes
            .insert(path, Node::file(Attributes::ARCHIVE, contents.to_vec()));
        Ok(())
    }

    /// What is in a file, or `None` if the path does not name one.
    pub fn contents(&self, path: &str) -> Option<&[u8]> {
        let path = DosPath::parse(path).ok()?;
        let node = self.nodes.get(&path)?;
        (!node.is_directory()).then_some(node.bytes.as_slice())
    }

    /// How many bytes of files are on the drive.
    fn used_bytes(&self) -> u64 {
        self.nodes
            .values()
            .map(|node| node.bytes.len() as u64)
            .sum()
    }

    /// Whether the path names a directory, the root included.
    fn is_directory(&self, path: &DosPath) -> bool {
        path.is_root() || self.nodes.get(path).is_some_and(Node::is_directory)
    }

    /// Makes sure the directory a path's last name should be in is
    /// there.
    fn check_directory_of(&self, path: &DosPath) -> Result<(), DosError> {
        match path.parent() {
            Some(parent) if self.is_directory(&parent) => Ok(()),
            _ => Err(DosError::PathNotFound),
        }
    }

    /// The file or directory at a path, with the error DOS gives when
    /// it is not there.
    fn node(&self, path: &DosPath) -> Result<&Node, DosError> {
        if path.is_root() {
            return Err(DosError::FileNotFound);
        }
        self.check_directory_of(path)?;
        self.nodes.get(path).ok_or(DosError::FileNotFound)
    }

    /// Whether the path is that of an open file, or has an open file
    /// somewhere under it.
    fn has_open_file(&self, path: &DosPath) -> bool {
        self.open.values().any(|open| open.path.starts_with(path))
    }

    /// Notes a file as open and gives it a number.
    fn open_at(&mut self, path: &DosPath, access: Access) -> FileId {
        while self.open.contains_key(&self.next_id) {
            self.next_id = self.next_id.wrapping_add(1);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.open.insert(
            id,
            Open {
                path: path.clone(),
                position: 0,
                access,
            },
        );
        FileId(id)
    }

    /// An open file and the node it stands for.
    fn opened(&mut self, file: FileId) -> Result<(&mut Open, &mut Node), DosError> {
        let open = self.open.get_mut(&file.0).ok_or(DosError::InvalidHandle)?;
        // A file cannot be deleted or renamed while it is open, so its
        // node is always there.
        let node = self
            .nodes
            .get_mut(&open.path)
            .ok_or(DosError::InvalidHandle)?;
        Ok((open, node))
    }

    fn entry_of(path: &DosPath, node: &Node) -> Option<Entry> {
        Some(Entry {
            name: *path.name()?,
            attributes: node.attributes,
            size: node.bytes.len() as u32,
            modified: node.modified,
        })
    }
}

impl Drive for MemoryDrive {
    fn open(&mut self, path: &DosPath, access: Access) -> Result<FileId, DosError> {
        if self.is_directory(path) {
            return Err(DosError::AccessDenied);
        }
        let node = self.node(path)?;
        if access.writes() && node.attributes.contains(Attributes::READ_ONLY) {
            return Err(DosError::AccessDenied);
        }
        Ok(self.open_at(path, access))
    }

    fn create(&mut self, path: &DosPath, attributes: Attributes) -> Result<FileId, DosError> {
        if attributes.intersects(Attributes::DIRECTORY | Attributes::VOLUME_LABEL)
            || self.is_directory(path)
        {
            return Err(DosError::AccessDenied);
        }
        self.check_directory_of(path)?;
        if let Some(old) = self.nodes.get(path)
            && (old.attributes.contains(Attributes::READ_ONLY) || self.has_open_file(path))
        {
            return Err(DosError::AccessDenied);
        }
        self.nodes
            .insert(path.clone(), Node::file(attributes, Vec::new()));
        Ok(self.open_at(path, Access::ReadWrite))
    }

    fn read(&mut self, file: FileId, buffer: &mut [u8]) -> Result<usize, DosError> {
        let (open, node) = self.opened(file)?;
        if !open.access.reads() {
            return Err(DosError::AccessDenied);
        }
        let start = open.position as usize;
        let Some(rest) = node.bytes.get(start..) else {
            return Ok(0);
        };
        let count = rest.len().min(buffer.len());
        buffer[..count].copy_from_slice(&rest[..count]);
        open.position += count as u32;
        Ok(count)
    }

    fn write(&mut self, file: FileId, bytes: &[u8]) -> Result<usize, DosError> {
        let free = self.free_bytes();
        let (open, node) = self.opened(file)?;
        if !open.access.writes() {
            return Err(DosError::AccessDenied);
        }
        let length = node.bytes.len() as u64;
        // The furthest the file can reach: until the drive is full, or
        // until its length no longer fits in the 32 bits DOS has for
        // it.
        let limit = (length + free).min(u64::from(u32::MAX));
        let start = u64::from(open.position);
        let end = (start + bytes.len() as u64).min(limit);
        if end <= start {
            return Ok(0);
        }
        let count = (end - start) as usize;
        if end > length {
            node.bytes.resize(end as usize, 0);
        }
        node.bytes[start as usize..end as usize].copy_from_slice(&bytes[..count]);
        open.position = end as u32;
        Ok(count)
    }

    fn truncate(&mut self, file: FileId) -> Result<(), DosError> {
        let free = self.free_bytes();
        let (open, node) = self.opened(file)?;
        if !open.access.writes() {
            return Err(DosError::AccessDenied);
        }
        let length = node.bytes.len() as u64;
        let end = u64::from(open.position);
        if end > length + free {
            return Err(DosError::AccessDenied);
        }
        node.bytes.resize(end as usize, 0);
        Ok(())
    }

    fn seek(&mut self, file: FileId, to: SeekFrom) -> Result<u32, DosError> {
        let (open, node) = self.opened(file)?;
        open.position = to.resolve(open.position, node.bytes.len() as u32);
        Ok(open.position)
    }

    fn modified(&mut self, file: FileId) -> Result<DateTime, DosError> {
        let (_, node) = self.opened(file)?;
        Ok(node.modified)
    }

    fn set_modified(&mut self, file: FileId, time: DateTime) -> Result<(), DosError> {
        let (_, node) = self.opened(file)?;
        node.modified = time;
        Ok(())
    }

    fn close(&mut self, file: FileId) {
        self.open.remove(&file.0);
    }

    fn entry(&mut self, path: &DosPath) -> Result<Entry, DosError> {
        let node = self.node(path)?;
        MemoryDrive::entry_of(path, node).ok_or(DosError::FileNotFound)
    }

    fn list(&mut self, directory: &DosPath) -> Result<Vec<Entry>, DosError> {
        if !self.is_directory(directory) {
            return Err(DosError::PathNotFound);
        }
        Ok(self
            .nodes
            .iter()
            .filter(|(path, _)| path.parent().as_ref() == Some(directory))
            .filter_map(|(path, node)| MemoryDrive::entry_of(path, node))
            .collect())
    }

    fn delete(&mut self, path: &DosPath) -> Result<(), DosError> {
        if self.is_directory(path) {
            return Err(DosError::AccessDenied);
        }
        let node = self.node(path)?;
        if node.attributes.contains(Attributes::READ_ONLY) || self.has_open_file(path) {
            return Err(DosError::AccessDenied);
        }
        self.nodes.remove(path);
        Ok(())
    }

    fn rename(&mut self, from: &DosPath, to: &DosPath) -> Result<(), DosError> {
        if from.is_root() || to.is_root() {
            return Err(DosError::AccessDenied);
        }
        let moving_directory = self.node(from)?.is_directory();
        self.check_directory_of(to)?;
        if self.nodes.contains_key(to)
            || self.has_open_file(from)
            || (moving_directory && from.parent() != to.parent())
        {
            return Err(DosError::AccessDenied);
        }

        // A directory takes everything under it along.
        let moved: Vec<DosPath> = self
            .nodes
            .keys()
            .filter(|path| path.starts_with(from))
            .cloned()
            .collect();
        for old in moved {
            let new = old.names()[from.names().len()..]
                .iter()
                .fold(to.clone(), |path, name| path.join(*name));
            if let Some(node) = self.nodes.remove(&old) {
                self.nodes.insert(new, node);
            }
        }
        Ok(())
    }

    fn make_directory(&mut self, path: &DosPath) -> Result<(), DosError> {
        if path.is_root() {
            return Err(DosError::AccessDenied);
        }
        self.check_directory_of(path)?;
        if self.nodes.contains_key(path) {
            return Err(DosError::AccessDenied);
        }
        self.nodes.insert(path.clone(), Node::directory());
        Ok(())
    }

    fn remove_directory(&mut self, path: &DosPath) -> Result<(), DosError> {
        if path.is_root() {
            return Err(DosError::AccessDenied);
        }
        if !self.is_directory(path) {
            return Err(DosError::PathNotFound);
        }
        let occupied = self
            .nodes
            .keys()
            .any(|other| other != path && other.starts_with(path));
        if occupied {
            return Err(DosError::AccessDenied);
        }
        self.nodes.remove(path);
        Ok(())
    }

    fn set_attributes(&mut self, path: &DosPath, attributes: Attributes) -> Result<(), DosError> {
        self.node(path)?;
        if let Some(node) = self.nodes.get_mut(path) {
            node.attributes =
                (attributes & Attributes::SETTABLE) | (node.attributes - Attributes::SETTABLE);
        }
        Ok(())
    }

    fn total_bytes(&self) -> u64 {
        self.capacity
    }

    fn free_bytes(&self) -> u64 {
        self.capacity.saturating_sub(self.used_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::DosName;

    fn path(text: &str) -> DosPath {
        DosPath::parse(text).unwrap()
    }

    /// A drive with a file in the root, a directory, and a file in that.
    fn drive() -> MemoryDrive {
        let mut drive = MemoryDrive::new();
        drive.insert("README.TXT", b"Hello, world").unwrap();
        drive.insert("GAMES\\ROGUE.EXE", b"MZ").unwrap();
        drive
    }

    /// Everything a file holds, read through the drive.
    fn read_all(drive: &mut MemoryDrive, file: FileId) -> Vec<u8> {
        drive.seek(file, SeekFrom::Start(0)).unwrap();
        let mut bytes = vec![0; 100];
        let count = drive.read(file, &mut bytes).unwrap();
        bytes.truncate(count);
        bytes
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(|entry| entry.name.to_string()).collect()
    }

    // --- Setting a drive up ----------------------------------------------

    #[test]
    fn a_new_drive_is_empty() {
        let mut drive = MemoryDrive::new();
        assert_eq!(drive.list(&DosPath::root()), Ok(vec![]));
        assert_eq!(drive.total_bytes(), 32 * 1024 * 1024);
        assert_eq!(drive.free_bytes(), 32 * 1024 * 1024);
        assert_eq!(MemoryDrive::default(), MemoryDrive::new());
    }

    #[test]
    fn a_file_put_on_the_drive_can_be_looked_at() {
        let drive = drive();
        assert_eq!(drive.contents("README.TXT"), Some(&b"Hello, world"[..]));
        assert_eq!(drive.contents("readme.txt"), Some(&b"Hello, world"[..]));
        assert_eq!(drive.contents("\\GAMES\\ROGUE.EXE"), Some(&b"MZ"[..]));
        assert_eq!(drive.contents("MISSING.TXT"), None);
        assert_eq!(drive.contents("GAMES"), None);
        assert_eq!(drive.contents("NOT A NAME"), None);
    }

    #[test]
    fn putting_a_file_on_the_drive_makes_its_directories() {
        let mut drive = MemoryDrive::new();
        drive.insert("A\\B\\C.TXT", b"deep").unwrap();
        assert!(drive.entry(&path("A")).unwrap().is_directory());
        assert!(drive.entry(&path("A\\B")).unwrap().is_directory());
        assert_eq!(drive.entry(&path("A\\B\\C.TXT")).unwrap().size, 4);
    }

    #[test]
    fn putting_a_file_on_the_drive_replaces_the_one_there() {
        let mut drive = drive();
        drive.insert("README.TXT", b"New").unwrap();
        assert_eq!(drive.contents("README.TXT"), Some(&b"New"[..]));
    }

    #[test]
    fn a_file_cannot_be_put_where_it_makes_no_sense() {
        let mut drive = drive();
        assert_eq!(drive.insert("", b""), Err(DosError::AccessDenied));
        assert_eq!(drive.insert("GAMES", b""), Err(DosError::AccessDenied));
        assert_eq!(
            drive.insert("README.TXT\\A.TXT", b""),
            Err(DosError::PathNotFound)
        );
        assert_eq!(drive.insert("BAD*NAME", b""), Err(DosError::PathNotFound));
    }

    // --- Opening ---------------------------------------------------------

    #[test]
    fn a_file_opens_at_its_start() {
        let mut drive = drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        let mut bytes = [0; 5];
        assert_eq!(drive.read(file, &mut bytes), Ok(5));
        assert_eq!(&bytes, b"Hello");
    }

    #[test]
    fn opening_what_is_not_there_says_which_part_is_missing() {
        let mut drive = drive();
        assert_eq!(
            drive.open(&path("MISSING.TXT"), Access::Read),
            Err(DosError::FileNotFound)
        );
        assert_eq!(
            drive.open(&path("GAMES\\MISSING.EXE"), Access::Read),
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
        let mut drive = drive();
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
    fn a_read_only_file_opens_for_reading_alone() {
        let mut drive = drive();
        drive
            .set_attributes(&path("README.TXT"), Attributes::READ_ONLY)
            .unwrap();
        assert!(drive.open(&path("README.TXT"), Access::Read).is_ok());
        assert_eq!(
            drive.open(&path("README.TXT"), Access::Write),
            Err(DosError::AccessDenied)
        );
        assert_eq!(
            drive.open(&path("README.TXT"), Access::ReadWrite),
            Err(DosError::AccessDenied)
        );
    }

    #[test]
    fn a_file_can_be_open_twice_with_a_position_each() {
        let mut drive = drive();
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
        let mut drive = drive();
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
        assert_eq!(
            drive.set_modified(file, DateTime::EARLIEST),
            Err(DosError::InvalidHandle)
        );
        // Closing it again does no harm.
        drive.close(file);
    }

    #[test]
    fn a_number_is_not_given_to_two_open_files() {
        let mut drive = drive();
        let first = drive.open(&path("README.TXT"), Access::Read).unwrap();
        // Bring the counter back around to the number still in use.
        drive.next_id = first.0;
        let second = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_ne!(first, second);
    }

    // --- Creating --------------------------------------------------------

    #[test]
    fn a_created_file_is_empty_and_open_both_ways() {
        let mut drive = drive();
        let file = drive.create(&path("NEW.TXT"), Attributes::ARCHIVE).unwrap();
        assert_eq!(drive.write(file, b"abc"), Ok(3));
        assert_eq!(read_all(&mut drive, file), b"abc");
        let entry = drive.entry(&path("NEW.TXT")).unwrap();
        assert_eq!(entry.attributes, Attributes::ARCHIVE);
        assert_eq!(entry.modified, DateTime::EARLIEST);
    }

    #[test]
    fn creating_over_a_file_empties_it() {
        let mut drive = drive();
        let file = drive
            .create(&path("README.TXT"), Attributes::HIDDEN)
            .unwrap();
        assert_eq!(read_all(&mut drive, file), b"");
        assert_eq!(
            drive.entry(&path("README.TXT")).unwrap().attributes,
            Attributes::HIDDEN
        );
    }

    #[test]
    fn a_file_cannot_be_created_where_it_may_not_go() {
        let mut drive = drive();
        let none = Attributes::empty();
        assert_eq!(
            drive.create(&path("NOWHERE\\NEW.TXT"), none),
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
    }

    #[test]
    fn a_read_only_or_open_file_cannot_be_created_over() {
        let mut drive = drive();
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
        assert_eq!(drive.contents("GAMES\\ROGUE.EXE"), Some(&b"MZ"[..]));
    }

    // --- Reading, writing and seeking -------------------------------------

    #[test]
    fn reading_moves_on_and_stops_at_the_end() {
        let mut drive = drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        let mut bytes = [0; 7];
        assert_eq!(drive.read(file, &mut bytes), Ok(7));
        assert_eq!(&bytes, b"Hello, ");
        assert_eq!(drive.read(file, &mut bytes), Ok(5));
        assert_eq!(&bytes[..5], b"world");
        assert_eq!(drive.read(file, &mut bytes), Ok(0));
    }

    #[test]
    fn reading_past_the_end_gets_nothing() {
        let mut drive = drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        drive.seek(file, SeekFrom::Start(1000)).unwrap();
        assert_eq!(drive.read(file, &mut [0; 4]), Ok(0));
        drive.seek(file, SeekFrom::Current(-2000)).unwrap();
        assert_eq!(drive.read(file, &mut [0; 4]), Ok(0));
    }

    #[test]
    fn writing_replaces_what_is_there_and_makes_the_file_longer() {
        let mut drive = drive();
        let file = drive.open(&path("README.TXT"), Access::Write).unwrap();
        drive.seek(file, SeekFrom::Start(7)).unwrap();
        assert_eq!(drive.write(file, b"everyone"), Ok(8));
        assert_eq!(drive.seek(file, SeekFrom::Current(0)), Ok(15));
        assert_eq!(drive.contents("README.TXT"), Some(&b"Hello, everyone"[..]));
    }

    #[test]
    fn writing_past_the_end_fills_the_gap_with_zeros() {
        let mut drive = drive();
        let file = drive.create(&path("GAP"), Attributes::empty()).unwrap();
        drive.seek(file, SeekFrom::Start(3)).unwrap();
        assert_eq!(drive.write(file, b"x"), Ok(1));
        assert_eq!(drive.contents("GAP"), Some(&b"\0\0\0x"[..]));
    }

    #[test]
    fn writing_nothing_changes_nothing() {
        let mut drive = drive();
        let file = drive.open(&path("README.TXT"), Access::Write).unwrap();
        drive.seek(file, SeekFrom::Start(5)).unwrap();
        assert_eq!(drive.write(file, b""), Ok(0));
        assert_eq!(drive.contents("README.TXT"), Some(&b"Hello, world"[..]));
    }

    #[test]
    fn a_file_does_only_what_it_was_opened_for() {
        let mut drive = drive();
        let reader = drive.open(&path("README.TXT"), Access::Read).unwrap();
        let writer = drive.open(&path("README.TXT"), Access::Write).unwrap();
        assert_eq!(drive.write(reader, b"x"), Err(DosError::AccessDenied));
        assert_eq!(drive.truncate(reader), Err(DosError::AccessDenied));
        assert_eq!(drive.read(writer, &mut [0; 4]), Err(DosError::AccessDenied));
    }

    #[test]
    fn a_seek_returns_the_new_position() {
        let mut drive = drive();
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(drive.seek(file, SeekFrom::End(0)), Ok(12));
        assert_eq!(drive.seek(file, SeekFrom::End(-5)), Ok(7));
        assert_eq!(drive.seek(file, SeekFrom::Current(2)), Ok(9));
        assert_eq!(drive.seek(file, SeekFrom::Start(1)), Ok(1));
    }

    #[test]
    fn truncating_cuts_the_file_off_at_the_position() {
        let mut drive = drive();
        let file = drive.open(&path("README.TXT"), Access::Write).unwrap();
        drive.seek(file, SeekFrom::Start(5)).unwrap();
        assert_eq!(drive.truncate(file), Ok(()));
        assert_eq!(drive.contents("README.TXT"), Some(&b"Hello"[..]));
    }

    #[test]
    fn truncating_past_the_end_fills_the_file_out() {
        let mut drive = drive();
        let file = drive
            .open(&path("GAMES\\ROGUE.EXE"), Access::Write)
            .unwrap();
        drive.seek(file, SeekFrom::Start(4)).unwrap();
        assert_eq!(drive.truncate(file), Ok(()));
        assert_eq!(drive.contents("GAMES\\ROGUE.EXE"), Some(&b"MZ\0\0"[..]));
    }

    // --- Running out of room ----------------------------------------------

    #[test]
    fn the_room_left_goes_down_as_files_grow() {
        let mut drive = MemoryDrive::with_capacity(100);
        assert_eq!(drive.total_bytes(), 100);
        let file = drive.create(&path("A"), Attributes::empty()).unwrap();
        drive.write(file, &[1; 30]).unwrap();
        assert_eq!(drive.free_bytes(), 70);
        assert_eq!(drive.total_bytes(), 100);
        drive.delete_closed(file, "A");
        assert_eq!(drive.free_bytes(), 100);
    }

    #[test]
    fn a_write_that_does_not_fit_writes_what_does() {
        let mut drive = MemoryDrive::with_capacity(10);
        let file = drive.create(&path("A"), Attributes::empty()).unwrap();
        assert_eq!(drive.write(file, &[1; 8]), Ok(8));
        assert_eq!(drive.write(file, &[2; 8]), Ok(2));
        assert_eq!(drive.write(file, &[3; 8]), Ok(0));
        assert_eq!(
            drive.contents("A"),
            Some(&[1, 1, 1, 1, 1, 1, 1, 1, 2, 2][..])
        );
        assert_eq!(drive.free_bytes(), 0);
    }

    #[test]
    fn writing_over_what_is_there_needs_no_room() {
        let mut drive = MemoryDrive::with_capacity(4);
        let file = drive.create(&path("A"), Attributes::empty()).unwrap();
        drive.write(file, b"abcd").unwrap();
        drive.seek(file, SeekFrom::Start(1)).unwrap();
        assert_eq!(drive.write(file, b"XYZW"), Ok(3));
        assert_eq!(drive.contents("A"), Some(&b"aXYZ"[..]));
    }

    #[test]
    fn a_write_far_past_the_end_of_a_full_drive_writes_nothing() {
        let mut drive = MemoryDrive::with_capacity(10);
        let file = drive.create(&path("A"), Attributes::empty()).unwrap();
        drive.seek(file, SeekFrom::Current(-1)).unwrap();
        assert_eq!(drive.write(file, b"x"), Ok(0));
        drive.seek(file, SeekFrom::Start(11)).unwrap();
        assert_eq!(drive.write(file, b"x"), Ok(0));
        assert_eq!(drive.truncate(file), Err(DosError::AccessDenied));
        assert_eq!(drive.contents("A"), Some(&b""[..]));
    }

    #[test]
    fn a_drive_set_up_too_full_has_no_room() {
        let mut drive = MemoryDrive::with_capacity(4);
        drive.insert("BIG", &[0; 10]).unwrap();
        assert_eq!(drive.free_bytes(), 0);
    }

    // --- Dates -----------------------------------------------------------

    #[test]
    fn a_file_keeps_the_time_it_is_given() {
        let mut drive = drive();
        let noon = DateTime {
            year: 1991,
            month: 6,
            day: 9,
            hour: 12,
            ..DateTime::EARLIEST
        };
        let file = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(drive.modified(file), Ok(DateTime::EARLIEST));
        assert_eq!(drive.set_modified(file, noon), Ok(()));
        assert_eq!(drive.modified(file), Ok(noon));
        assert_eq!(drive.entry(&path("README.TXT")).unwrap().modified, noon);
    }

    // --- Directories ------------------------------------------------------

    #[test]
    fn an_entry_says_what_the_directory_knows() {
        let mut drive = drive();
        let readme = drive.entry(&path("README.TXT")).unwrap();
        assert_eq!(readme.name, DosName::parse("README.TXT").unwrap());
        assert_eq!(readme.size, 12);
        assert_eq!(readme.attributes, Attributes::ARCHIVE);
        assert!(!readme.is_directory());

        let games = drive.entry(&path("GAMES")).unwrap();
        assert_eq!(games.size, 0);
        assert_eq!(games.attributes, Attributes::DIRECTORY);
        assert!(games.is_directory());
    }

    #[test]
    fn there_is_no_entry_for_what_is_not_there_or_for_the_root() {
        let mut drive = drive();
        assert_eq!(drive.entry(&path("MISSING")), Err(DosError::FileNotFound));
        assert_eq!(
            drive.entry(&path("NOWHERE\\A")),
            Err(DosError::PathNotFound)
        );
        assert_eq!(drive.entry(&DosPath::root()), Err(DosError::FileNotFound));
    }

    #[test]
    fn a_directory_lists_what_is_in_it_and_no_deeper() {
        let mut drive = drive();
        drive.insert("GAMES\\SAVES\\ONE.SAV", b"").unwrap();
        drive.insert("AUTOEXEC.BAT", b"").unwrap();
        let root = drive.list(&DosPath::root()).unwrap();
        assert_eq!(names(&root), ["AUTOEXEC.BAT", "GAMES", "README.TXT"]);
        let games = drive.list(&path("GAMES")).unwrap();
        assert_eq!(names(&games), ["ROGUE.EXE", "SAVES"]);
        assert_eq!(drive.list(&path("GAMES\\SAVES")).unwrap().len(), 1);
    }

    #[test]
    fn only_a_directory_can_be_listed() {
        let mut drive = drive();
        assert_eq!(drive.list(&path("README.TXT")), Err(DosError::PathNotFound));
        assert_eq!(drive.list(&path("NOWHERE")), Err(DosError::PathNotFound));
    }

    #[test]
    fn a_directory_can_be_made_and_removed() {
        let mut drive = drive();
        assert_eq!(drive.make_directory(&path("GAMES\\SAVES")), Ok(()));
        assert!(drive.entry(&path("GAMES\\SAVES")).unwrap().is_directory());
        assert_eq!(drive.remove_directory(&path("GAMES\\SAVES")), Ok(()));
        assert_eq!(
            drive.entry(&path("GAMES\\SAVES")),
            Err(DosError::FileNotFound)
        );
    }

    #[test]
    fn a_directory_cannot_be_made_where_it_may_not_go() {
        let mut drive = drive();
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
        let mut drive = drive();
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
        assert_eq!(drive.contents("GAMES\\ROGUE.EXE"), Some(&b"MZ"[..]));
    }

    #[test]
    fn a_directory_whose_name_starts_another_does_not_count_as_holding_it() {
        let mut drive = MemoryDrive::new();
        drive.make_directory(&path("A")).unwrap();
        drive.insert("AB\\FILE", b"").unwrap();
        assert_eq!(drive.remove_directory(&path("A")), Ok(()));
    }

    // --- Deleting and renaming ---------------------------------------------

    #[test]
    fn a_file_can_be_deleted() {
        let mut drive = drive();
        assert_eq!(drive.delete(&path("README.TXT")), Ok(()));
        assert_eq!(drive.contents("README.TXT"), None);
        assert_eq!(
            drive.delete(&path("README.TXT")),
            Err(DosError::FileNotFound)
        );
    }

    #[test]
    fn some_things_cannot_be_deleted() {
        let mut drive = drive();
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
        drive
            .set_attributes(&path("README.TXT"), Attributes::empty())
            .unwrap();
        assert_eq!(drive.delete(&path("README.TXT")), Ok(()));
    }

    #[test]
    fn a_file_can_be_renamed_and_moved() {
        let mut drive = drive();
        assert_eq!(drive.rename(&path("README.TXT"), &path("READ.ME")), Ok(()));
        assert_eq!(drive.contents("README.TXT"), None);
        assert_eq!(drive.contents("READ.ME"), Some(&b"Hello, world"[..]));
        assert_eq!(
            drive.rename(&path("READ.ME"), &path("GAMES\\ROGUE.DOC")),
            Ok(())
        );
        assert_eq!(
            drive.contents("GAMES\\ROGUE.DOC"),
            Some(&b"Hello, world"[..])
        );
    }

    #[test]
    fn a_rename_needs_both_ends_to_make_sense() {
        let mut drive = drive();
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
    }

    #[test]
    fn an_open_file_cannot_be_renamed() {
        let mut drive = drive();
        let _open = drive.open(&path("README.TXT"), Access::Read).unwrap();
        assert_eq!(
            drive.rename(&path("README.TXT"), &path("READ.ME")),
            Err(DosError::AccessDenied)
        );
    }

    #[test]
    fn a_directory_can_be_renamed_and_takes_its_files_along() {
        let mut drive = drive();
        drive.insert("GAMES\\SAVES\\ONE.SAV", b"1").unwrap();
        drive.insert("GAMES2\\OTHER", b"2").unwrap();
        assert_eq!(drive.rename(&path("GAMES"), &path("PLAY")), Ok(()));
        assert_eq!(drive.contents("PLAY\\ROGUE.EXE"), Some(&b"MZ"[..]));
        assert_eq!(drive.contents("PLAY\\SAVES\\ONE.SAV"), Some(&b"1"[..]));
        assert_eq!(drive.contents("GAMES\\ROGUE.EXE"), None);
        assert_eq!(drive.entry(&path("GAMES")), Err(DosError::FileNotFound));
        // A neighbor whose name starts the same way stays put.
        assert_eq!(drive.contents("GAMES2\\OTHER"), Some(&b"2"[..]));
    }

    #[test]
    fn a_directory_cannot_move_or_be_renamed_with_a_file_open_in_it() {
        let mut drive = drive();
        drive.make_directory(&path("OTHER")).unwrap();
        assert_eq!(
            drive.rename(&path("GAMES"), &path("OTHER\\GAMES")),
            Err(DosError::AccessDenied)
        );
        let _open = drive.open(&path("GAMES\\ROGUE.EXE"), Access::Read).unwrap();
        assert_eq!(
            drive.rename(&path("GAMES"), &path("PLAY")),
            Err(DosError::AccessDenied)
        );
    }

    // --- Attributes --------------------------------------------------------

    #[test]
    fn attributes_can_be_set_and_cleared() {
        let mut drive = drive();
        let readme = path("README.TXT");
        drive
            .set_attributes(&readme, Attributes::HIDDEN | Attributes::SYSTEM)
            .unwrap();
        assert_eq!(
            drive.entry(&readme).unwrap().attributes,
            Attributes::HIDDEN | Attributes::SYSTEM
        );
        drive.set_attributes(&readme, Attributes::empty()).unwrap();
        assert_eq!(
            drive.entry(&readme).unwrap().attributes,
            Attributes::empty()
        );
    }

    #[test]
    fn what_kind_of_entry_it_is_cannot_be_changed() {
        let mut drive = drive();
        drive
            .set_attributes(&path("README.TXT"), Attributes::DIRECTORY)
            .unwrap();
        assert!(!drive.entry(&path("README.TXT")).unwrap().is_directory());
        drive
            .set_attributes(&path("GAMES"), Attributes::HIDDEN)
            .unwrap();
        assert_eq!(
            drive.entry(&path("GAMES")).unwrap().attributes,
            Attributes::DIRECTORY | Attributes::HIDDEN
        );
    }

    #[test]
    fn attributes_cannot_be_set_on_what_is_not_there() {
        let mut drive = drive();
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

    // --- Through the trait -------------------------------------------------

    #[test]
    fn the_drive_works_as_a_boxed_drive() {
        let mut boxed: Box<dyn Drive> = Box::new(drive());
        let file = boxed.open(&path("README.TXT"), Access::Read).unwrap();
        let mut bytes = [0; 5];
        assert_eq!(boxed.read(file, &mut bytes), Ok(5));
        assert_eq!(&bytes, b"Hello");
    }

    impl MemoryDrive {
        /// Closes a file and deletes it, for the tests that want the
        /// room back.
        fn delete_closed(&mut self, file: FileId, name: &str) {
            self.close(file);
            self.delete(&path(name)).unwrap();
        }
    }
}
