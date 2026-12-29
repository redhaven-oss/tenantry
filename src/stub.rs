//! A new tenant migration: the file that `tenants:make-migration` writes. It is the file of the
//! framework's `make:migration`, filled in from a stub of the folder `stubs`.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use laravel::ErrorContext as _;
use laravel::str::Str as _;

use crate::Error;

const BLANK: &str = include_str!("../stubs/migration.stub");
const CREATE: &str = include_str!("../stubs/migration.create.stub");
const UPDATE: &str = include_str!("../stubs/migration.update.stub");

const WORDS_BEFORE_A_TABLE: [&str; 3] = ["_to_", "_from_", "_in_"];

pub(crate) enum Table {
    Create(String),
    Change(String),
}

pub(crate) struct NewMigration {
    name: String,
    table: Option<Table>,
}

impl NewMigration {
    pub(crate) fn named(name: &str, table: Option<Table>) -> Result<Self, Error> {
        let snake = name.snake();
        if !is_a_file_name(&snake) {
            let name = name.to_owned();
            return Err(Error::InvalidMigrationName { name });
        }
        let table = table.or_else(|| Table::guessed_from(&snake));

        Ok(Self { name: snake, table })
    }

    pub(crate) fn write_in(&self, folder: &str) -> laravel::Result<String> {
        let stamp = laravel::now().strftime("%Y_%m_%d_%H%M%S");
        let path = format!("{folder}/{stamp}_{}.rs", self.name);
        let file = laravel::config().app.base_path.join(&path);
        let text = self.text();
        write_new(&file, |file| file.write_all(text.as_bytes()))
            .with_context(|| format!("failed to write `{path}`"))?;

        Ok(path)
    }

    fn text(&self) -> String {
        match &self.table {
            Some(Table::Create(table)) => fill(CREATE, table),
            Some(Table::Change(table)) => fill(UPDATE, table),
            None => BLANK.to_owned(),
        }
    }
}

impl Table {
    fn guessed_from(name: &str) -> Option<Self> {
        let created = created(name).map(|table| Self::Create(table.to_owned()));

        created.or_else(|| changed(name).map(|table| Self::Change(table.to_owned())))
    }
}

fn is_a_file_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn fill(stub: &str, table: &str) -> String {
    stub.replace("{{ table }}", &format!("{table:?}"))
}

fn write_new(file: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let part = part_of(file);
    let written = write(&mut File::create(&part)?);
    let linked = written.and_then(|()| fs::hard_link(&part, file));
    fs::remove_file(&part).ok();
    linked
}

fn part_of(file: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(file.file_name().unwrap_or_default());
    name.push(".part");
    file.with_file_name(name)
}

fn created(name: &str) -> Option<&str> {
    let table = name.strip_prefix("create_")?;

    non_empty(table.strip_suffix("_table")).or(non_empty(Some(table)))
}

fn changed(name: &str) -> Option<&str> {
    let before_table =
        tables_after_a_word(name).find_map(|table| non_empty(table.strip_suffix("_table")));

    before_table.or_else(|| tables_after_a_word(name).find_map(|table| non_empty(Some(table))))
}

fn tables_after_a_word(name: &str) -> impl Iterator<Item = &str> {
    (1..name.len()).rev().filter_map(move |at| {
        let rest = name.get(at..)?;
        WORDS_BEFORE_A_TABLE
            .iter()
            .find_map(|word| rest.strip_prefix(word))
    })
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{self, Write as _};
    use std::path::{Path, PathBuf};

    use super::write_new;

    fn a_new_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir()
            .join(format!("redhaven-tenantry-stub-{}", std::process::id()))
            .join(name);
        if folder.exists() {
            fs::remove_dir_all(&folder).unwrap();
        }
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn files_in(file: &Path) -> Vec<String> {
        let folder = file.parent().unwrap();
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_that_fails_after_the_file_is_made_leaves_no_file() {
        let file = a_new_folder("fails").join("2026_12_24_101112_create_notes_table.rs");

        let written = write_new(&file, |file| {
            file.write_all(b"use laravel::db::Tran")?;
            Err(io::Error::other("the disk is full"))
        });

        assert_eq!(written.unwrap_err().to_string(), "the disk is full");
        assert_eq!(files_in(&file), Vec::<String>::new());
    }

    #[test]
    fn a_write_that_never_ends_leaves_no_migration() {
        let file = a_new_folder("ends").join("2026_12_24_101112_create_notes_table.rs");

        let stopped = std::panic::catch_unwind(|| {
            write_new(&file, |file| {
                file.write_all(b"use laravel::db::Tran").unwrap();
                panic!("the process stops");
            })
        });

        assert!(stopped.is_err());
        assert_eq!(
            files_in(&file),
            [".2026_12_24_101112_create_notes_table.rs.part"]
        );
    }

    #[test]
    fn a_file_that_is_there_keeps_its_text() {
        let file = a_new_folder("there").join("2026_12_24_101112_create_notes_table.rs");
        fs::write(&file, "the first migration").unwrap();

        let written = write_new(&file, |file| file.write_all(b"the second migration"));

        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&file).unwrap(), "the first migration");
        assert_eq!(files_in(&file), ["2026_12_24_101112_create_notes_table.rs"]);
    }

    #[test]
    fn a_write_after_one_that_never_ended_gives_the_whole_text() {
        let file = a_new_folder("again").join("2026_12_24_101112_create_notes_table.rs");
        let part = file.with_file_name(".2026_12_24_101112_create_notes_table.rs.part");
        fs::write(&part, "use laravel::db::Tran").unwrap();

        write_new(&file, |file| {
            file.write_all(b"use laravel::db::Transaction;")
        })
        .unwrap();

        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "use laravel::db::Transaction;"
        );
        assert_eq!(files_in(&file), ["2026_12_24_101112_create_notes_table.rs"]);
    }

    #[test]
    fn a_write_gives_the_whole_text() {
        let file = a_new_folder("whole").join("2026_12_24_101112_create_notes_table.rs");

        write_new(&file, |file| {
            file.write_all(b"use laravel::db::Transaction;")
        })
        .unwrap();

        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "use laravel::db::Transaction;"
        );
        assert_eq!(files_in(&file), ["2026_12_24_101112_create_notes_table.rs"]);
    }

    #[test]
    fn a_folder_that_is_not_there_stays_away() {
        let folder = a_new_folder("away").join("package");
        let file = folder.join("2026_12_24_101112_create_notes_table.rs");

        let written = write_new(&file, |file| {
            file.write_all(b"use laravel::db::Transaction;")
        });

        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!folder.exists());
    }
}
