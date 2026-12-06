//! A new, empty SQLite database file from the database file's browser (#709). `n` in its tree
//! asks for a name, saying the folder the file goes into: the one the selection stands for, as
//! the export tree's `n` makes its folder there. `Enter` makes the file on a worker with
//! `fsutil::create_new`, which never replaces anything, and then picks it as `Enter` on a file
//! does. Connecting never makes a file; only this does, when asked. SQLite reads an empty file
//! as an empty database, read-write and read-only alike.

use super::chooser::{NameInput, NamePurpose};
use super::folder_read::Got;
use super::key_picker::What;
use super::*;
use datarig_core::fault::{Fault, FaultKind};
use datarig_core::scripts::name::{NameError, check_file_name};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Why `name` cannot be a new database file's name, if it cannot: taken as typed, it must be
/// one file's name that every OS can hold (a hidden name is one).
pub(super) fn name_refused(name: &str) -> Option<Label> {
    Some(match check_file_name(name).err()? {
        NameError::Empty | NameError::EmptyPart => Label::ValidateScriptEmpty,
        NameError::Dots => Label::ValidateFolderDots,
        NameError::Char('/' | '\\') => Label::ValidateDbFileOne,
        NameError::Char(_) => Label::ValidateScriptChar,
        NameError::Edges => Label::ValidateDbFileEdges,
        NameError::Reserved(_) => Label::ValidateScriptReserved,
        NameError::TooLong => Label::ValidateDbFileTooLong,
        // Not said of a file name.
        NameError::Hidden | NameError::Exists(_) | NameError::Unreadable(_) => return None,
    })
}

impl App {
    /// `n` in the tree of the database file's browser: ask for the name of a new, empty file in
    /// the folder the selection stands for.
    pub(super) fn open_new_database_file(&mut self) {
        let Some(t) = self.overlays.script_tree() else { return };
        // Not while the folder shown is being read: which one it is, is not known yet.
        if t.disk.reading_shown() {
            return;
        }
        let dir = t.export_dir();
        self.overlays.push(Overlay::NameInput(NameInput {
            title: Msg::Label(Label::NewDbFileTitle),
            input: TextInput::default(),
            error: None,
            purpose: NamePurpose::NewDatabaseFile { dir },
            buttons: Default::default(),
        }));
    }

    /// `Enter` in the prompt: file `typed` (as typed, no extension added) is made empty in
    /// `dir` on a worker, unless its name is refused; the prompt stays until the worker answers.
    pub(super) fn new_database_file(&mut self, dir: &Path, typed: &str) -> Result<(), Label> {
        if let Some(why) = name_refused(typed) {
            return Err(why);
        }
        let Some(t) = self.overlays.script_tree_mut() else { return Ok(()) };
        let path = dir.join(typed);
        // `Enter` again for the same file waits for the first.
        if t.disk.waiting.iter().any(|(_, w)| matches!(w, What::NewFile { path: p } if *p == path)) {
            return Ok(());
        }
        let p = path.clone();
        t.ask(What::NewFile { path: path.clone() }, path, move |fs| {
            Got::Made(fs.create_file(&p).map_err(|e| Fault::io_at(&e, &p)))
        });
        Ok(())
    }

    /// File `path` was made (`made`) or not. Made: picked, as `Enter` on a file picks it. Not:
    /// a name taken or a folder that cannot be written is said in the prompt, which asks
    /// again; anything else closes it and says why. The answer is the prompt's only while it
    /// still asks for that file.
    pub(super) fn database_file_made(&mut self, path: PathBuf, made: Result<(), Fault>) {
        let asked = self.database_file_prompt(&path).is_some();
        let f = match made {
            Ok(()) => {
                if asked {
                    self.overlays.close(OverlayKind::NameInput);
                    self.form_file_picked(path);
                }
                return;
            }
            Err(f) => f,
        };
        let refused = match f.kind {
            FaultKind::Io(ErrorKind::AlreadyExists) => Some(Label::ValidateDbFileExists),
            FaultKind::Io(ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                Some(Label::ValidateDbFileUnwritable)
            }
            _ => None,
        };
        if let Some(label) = refused {
            if let Some(n) = self.database_file_prompt(&path) {
                n.error = Some(label);
            }
            return;
        }
        if asked {
            self.overlays.close(OverlayKind::NameInput);
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let error = self.fault_text("io", &f);
        self.flash(Notice::new(Msg::NewDbFileFailed { name, error }, Level::Error));
    }

    /// The prompt of a new database file while it asks for file `path`.
    pub(super) fn database_file_prompt(&mut self, path: &Path) -> Option<&mut NameInput> {
        self.overlays
            .name_input_mut()
            .filter(|n| matches!(&n.purpose, NamePurpose::NewDatabaseFile { dir } if dir.join(n.input.text()) == *path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_file_name_every_os_can_hold() {
        for ok in ["shop.db", "shop-2026", ".hidden.db", "data base.sqlite3", "\u{c0ac}\u{c9c4}.db", "COM0.db"] {
            assert_eq!(name_refused(ok), None, "{ok:?}");
        }
        for (bad, why) in [
            ("", Label::ValidateScriptEmpty),
            (".", Label::ValidateFolderDots),
            ("..", Label::ValidateFolderDots),
            ("a/b.db", Label::ValidateDbFileOne),
            ("a\\b.db", Label::ValidateDbFileOne),
            ("/abs.db", Label::ValidateDbFileOne),
            ("a:b.db", Label::ValidateScriptChar),
            ("a\tb.db", Label::ValidateScriptChar),
            (" shop.db", Label::ValidateDbFileEdges),
            ("shop.db ", Label::ValidateDbFileEdges),
            ("shop.", Label::ValidateDbFileEdges),
            ("CON", Label::ValidateScriptReserved),
            ("lpt1.db", Label::ValidateScriptReserved),
        ] {
            assert_eq!(name_refused(bad), Some(why), "{bad:?}");
        }
        assert_eq!(name_refused(&"x".repeat(256)), Some(Label::ValidateDbFileTooLong));
        assert_eq!(name_refused(&"x".repeat(255)), None);
    }
}
