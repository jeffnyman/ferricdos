//! DOS file names and paths.
//!
//! A DOS name is up to eight characters, optionally followed by a period
//! and up to three more: `README.TXT`. DOS keeps names in capitals, so
//! `readme.txt` and `README.TXT` are one file. A path is a list of such
//! names leading down from the root directory of a drive.
//!
//! The types here hold names and paths that have already been checked,
//! so a drive never has to wonder whether what it was handed is a legal
//! name. They hold whole paths from the root only. The things a program
//! may type on the way to one (a drive letter, `.` and `..`, a path that
//! starts from the current directory) are DOS's to work out before it
//! asks a drive for anything.
//!
//! The characters a name may hold are the ones Microsoft's MS-DOS
//! references list: letters, digits, and
//! ``! # $ % & ' ( ) - @ ^ _ ` { } ~``. DOS also takes the characters
//! above 7Fh, whose meaning depends on the code page in use. Those are
//! refused here for now, because what host file name each should stand
//! for is a question I have not settled.

use std::fmt;

use super::DosError;

/// The most characters before the period.
const BASE_LENGTH: usize = 8;

/// The most characters after it.
const EXTENSION_LENGTH: usize = 3;

/// One checked name: `README.TXT`.
///
/// It is kept the way a DOS directory keeps it, as eleven bytes with no
/// period: eight for the base and three for the extension, each filled
/// out with spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DosName([u8; BASE_LENGTH + EXTENSION_LENGTH]);

impl DosName {
    /// Checks a name and puts it in capitals.
    ///
    /// A name that DOS could not hold is refused, not cut down to fit:
    /// one with a base longer than eight characters or an extension
    /// longer than three, with a second period, with nothing before the
    /// period, or with a character DOS does not allow in names.
    pub fn parse(text: &str) -> Result<DosName, DosError> {
        let (base, extension) = match text.split_once('.') {
            Some((base, extension)) => (base, extension),
            None => (text, ""),
        };
        if base.is_empty() || base.len() > BASE_LENGTH || extension.len() > EXTENSION_LENGTH {
            return Err(DosError::FileNotFound);
        }
        // A period with nothing after it is not a name DOS would hand
        // back, so there would be two spellings of one file.
        if text.ends_with('.') {
            return Err(DosError::FileNotFound);
        }

        let mut bytes = [b' '; BASE_LENGTH + EXTENSION_LENGTH];
        for (slot, character) in bytes.iter_mut().zip(base.bytes()) {
            *slot = checked(character)?;
        }
        for (slot, character) in bytes[BASE_LENGTH..].iter_mut().zip(extension.bytes()) {
            *slot = checked(character)?;
        }
        Ok(DosName(bytes))
    }

    /// The part before the period.
    pub fn base(&self) -> &str {
        text(&self.0[..BASE_LENGTH])
    }

    /// The part after the period, which may be empty.
    pub fn extension(&self) -> &str {
        text(&self.0[BASE_LENGTH..])
    }

    /// The name as a DOS directory holds it: eleven bytes, no period,
    /// base and extension each filled out with spaces.
    pub fn padded(&self) -> [u8; BASE_LENGTH + EXTENSION_LENGTH] {
        self.0
    }
}

impl fmt::Display for DosName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.base())?;
        if !self.extension().is_empty() {
            write!(f, ".{}", self.extension())?;
        }
        Ok(())
    }
}

/// One character of a name, in capitals, if DOS allows it there.
fn checked(character: u8) -> Result<u8, DosError> {
    let allowed = character.is_ascii_alphanumeric() || b"!#$%&'()-@^_`{}~".contains(&character);
    if allowed {
        Ok(character.to_ascii_uppercase())
    } else {
        Err(DosError::FileNotFound)
    }
}

/// The text in a space-filled field.
fn text(field: &[u8]) -> &str {
    let length = field
        .iter()
        .position(|&byte| byte == b' ')
        .unwrap_or(field.len());
    // Only characters that passed `checked` get in, and those are all
    // ASCII.
    std::str::from_utf8(&field[..length]).unwrap_or("")
}

/// A checked path from the root directory of a drive: `\GAMES\ROGUE.EXE`.
///
/// A path with no names in it is the root directory itself.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DosPath(Vec<DosName>);

impl DosPath {
    /// The root directory.
    pub fn root() -> DosPath {
        DosPath(Vec::new())
    }

    /// Checks a path written with backslashes or forward slashes, which
    /// DOS takes equally.
    ///
    /// The path counts from the root whether or not it starts with a
    /// slash, and one slash at the end is allowed. There is no drive
    /// letter, and `.` and `..` are not names.
    pub fn parse(text: &str) -> Result<DosPath, DosError> {
        let is_slash = |character: char| character == '\\' || character == '/';
        let text = text.strip_prefix(is_slash).unwrap_or(text);
        let text = text.strip_suffix(is_slash).unwrap_or(text);
        if text.is_empty() {
            return Ok(DosPath::root());
        }
        text.split(is_slash)
            .map(|name| DosName::parse(name).map_err(|_| DosError::PathNotFound))
            .collect::<Result<Vec<_>, _>>()
            .map(DosPath)
    }

    /// The names along the path, outermost first.
    pub fn names(&self) -> &[DosName] {
        &self.0
    }

    /// Whether this is the root directory.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The last name on the path: the file or directory it leads to. The
    /// root directory has none.
    pub fn name(&self) -> Option<&DosName> {
        self.0.last()
    }

    /// The directory this path's last name is in. The root directory is
    /// in none.
    pub fn parent(&self) -> Option<DosPath> {
        let (_, rest) = self.0.split_last()?;
        Some(DosPath(rest.to_vec()))
    }

    /// The path to `name` inside this directory.
    pub fn join(&self, name: DosName) -> DosPath {
        let mut names = self.0.clone();
        names.push(name);
        DosPath(names)
    }

    /// Whether this path is `directory` or leads somewhere under it.
    pub fn starts_with(&self, directory: &DosPath) -> bool {
        self.0.starts_with(&directory.0)
    }
}

impl FromIterator<DosName> for DosPath {
    /// The path made of the given names, outermost first.
    fn from_iter<I: IntoIterator<Item = DosName>>(names: I) -> Self {
        DosPath(names.into_iter().collect())
    }
}

impl fmt::Display for DosPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_root() {
            return f.write_str("\\");
        }
        for name in &self.0 {
            write!(f, "\\{name}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> DosName {
        DosName::parse(text).unwrap()
    }

    fn path(text: &str) -> DosPath {
        DosPath::parse(text).unwrap()
    }

    #[test]
    fn a_name_has_a_base_and_an_extension() {
        let readme = name("README.TXT");
        assert_eq!(readme.base(), "README");
        assert_eq!(readme.extension(), "TXT");
        assert_eq!(readme.to_string(), "README.TXT");
    }

    #[test]
    fn a_name_needs_no_extension() {
        let games = name("GAMES");
        assert_eq!(games.base(), "GAMES");
        assert_eq!(games.extension(), "");
        assert_eq!(games.to_string(), "GAMES");
    }

    #[test]
    fn a_name_is_put_in_capitals() {
        assert_eq!(name("readme.txt"), name("README.TXT"));
        assert_eq!(name("ReadMe.Txt").to_string(), "README.TXT");
    }

    #[test]
    fn a_name_is_kept_as_a_directory_keeps_it() {
        assert_eq!(&name("README.TXT").padded(), b"README  TXT");
        assert_eq!(&name("A").padded(), b"A          ");
        assert_eq!(&name("AUTOEXEC.BAT").padded(), b"AUTOEXECBAT");
    }

    #[test]
    fn a_name_may_be_as_long_as_eight_and_three() {
        assert_eq!(name("12345678.123").to_string(), "12345678.123");
    }

    #[test]
    fn a_name_that_is_too_long_is_refused_and_not_cut_short() {
        assert_eq!(DosName::parse("123456789"), Err(DosError::FileNotFound));
        assert_eq!(DosName::parse("A.1234"), Err(DosError::FileNotFound));
        assert_eq!(
            DosName::parse("LONGFILENAME.TXT"),
            Err(DosError::FileNotFound)
        );
    }

    #[test]
    fn a_name_needs_something_before_the_period() {
        assert_eq!(DosName::parse(""), Err(DosError::FileNotFound));
        assert_eq!(DosName::parse(".TXT"), Err(DosError::FileNotFound));
        assert_eq!(DosName::parse("."), Err(DosError::FileNotFound));
        assert_eq!(DosName::parse(".."), Err(DosError::FileNotFound));
    }

    #[test]
    fn a_name_has_one_period_at_most_and_not_at_the_end() {
        assert_eq!(DosName::parse("A.B.C"), Err(DosError::FileNotFound));
        assert_eq!(DosName::parse("A."), Err(DosError::FileNotFound));
    }

    #[test]
    fn a_name_takes_the_punctuation_dos_allows() {
        for text in ["!#$%&'()", "-@^_`{}~", "A-1.B_2"] {
            assert_eq!(name(text).to_string(), text);
        }
    }

    #[test]
    fn a_name_refuses_the_characters_dos_does_not_allow() {
        for character in "\"*+,/:;<=>?[\\]| \t\0".chars() {
            let text = format!("A{character}B");
            assert_eq!(
                DosName::parse(&text),
                Err(DosError::FileNotFound),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_name_refuses_characters_outside_ascii_for_now() {
        assert_eq!(DosName::parse("CAFÉ"), Err(DosError::FileNotFound));
        assert_eq!(DosName::parse("A.ÉÉ"), Err(DosError::FileNotFound));
    }

    #[test]
    fn names_sort_by_base_and_then_extension() {
        assert!(name("A.Z") < name("B.A"));
        assert!(name("A") < name("A.A"));
        assert!(name("A.A") < name("A.B"));
    }

    #[test]
    fn an_empty_path_is_the_root() {
        for text in ["", "\\", "/"] {
            let root = path(text);
            assert!(root.is_root());
            assert_eq!(root, DosPath::root());
            assert_eq!(root.to_string(), "\\");
        }
        assert_eq!(DosPath::default(), DosPath::root());
    }

    #[test]
    fn a_path_is_a_list_of_names() {
        let rogue = path("\\GAMES\\ROGUE.EXE");
        assert!(!rogue.is_root());
        assert_eq!(rogue.names(), [name("GAMES"), name("ROGUE.EXE")]);
        assert_eq!(rogue.to_string(), "\\GAMES\\ROGUE.EXE");
    }

    #[test]
    fn a_path_takes_either_slash_and_any_case() {
        assert_eq!(path("games/rogue.exe"), path("\\GAMES\\ROGUE.EXE"));
        assert_eq!(path("/games\\rogue.exe"), path("\\GAMES\\ROGUE.EXE"));
    }

    #[test]
    fn a_path_may_end_with_one_slash() {
        assert_eq!(path("\\GAMES\\"), path("\\GAMES"));
    }

    #[test]
    fn a_path_with_an_empty_name_in_it_is_refused() {
        assert_eq!(DosPath::parse("A\\\\B"), Err(DosError::PathNotFound));
        assert_eq!(DosPath::parse("\\\\A"), Err(DosError::PathNotFound));
        assert_eq!(DosPath::parse("A\\\\"), Err(DosError::PathNotFound));
    }

    #[test]
    fn a_path_with_a_bad_name_in_it_is_refused() {
        assert_eq!(DosPath::parse("A\\B*\\C"), Err(DosError::PathNotFound));
        assert_eq!(DosPath::parse("C:\\A"), Err(DosError::PathNotFound));
        assert_eq!(DosPath::parse("A\\..\\B"), Err(DosError::PathNotFound));
        assert_eq!(DosPath::parse(".\\A"), Err(DosError::PathNotFound));
    }

    #[test]
    fn a_path_knows_its_last_name_and_its_directory() {
        let rogue = path("\\GAMES\\ROGUE.EXE");
        assert_eq!(rogue.name(), Some(&name("ROGUE.EXE")));
        assert_eq!(rogue.parent(), Some(path("\\GAMES")));
        assert_eq!(path("\\GAMES").parent(), Some(DosPath::root()));
    }

    #[test]
    fn the_root_has_no_name_and_no_directory() {
        assert_eq!(DosPath::root().name(), None);
        assert_eq!(DosPath::root().parent(), None);
    }

    #[test]
    fn a_name_can_be_added_to_a_path() {
        let games = DosPath::root().join(name("GAMES"));
        assert_eq!(games, path("\\GAMES"));
        assert_eq!(games.join(name("ROGUE.EXE")), path("\\GAMES\\ROGUE.EXE"));
    }

    #[test]
    fn a_path_can_be_collected_from_names() {
        let rogue: DosPath = [name("GAMES"), name("ROGUE.EXE")].into_iter().collect();
        assert_eq!(rogue, path("\\GAMES\\ROGUE.EXE"));
        let root: DosPath = std::iter::empty().collect();
        assert!(root.is_root());
    }

    #[test]
    fn a_path_knows_what_it_is_under() {
        let rogue = path("\\GAMES\\ROGUE.EXE");
        assert!(rogue.starts_with(&DosPath::root()));
        assert!(rogue.starts_with(&path("\\GAMES")));
        assert!(rogue.starts_with(&rogue));
        assert!(!rogue.starts_with(&path("\\GAME")));
        assert!(!path("\\GAMES").starts_with(&rogue));
    }
}
