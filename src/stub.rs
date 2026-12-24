//! A new tenant migration: the file that `tenants:make-migration` writes. It is the file of the
//! framework's `make:migration`, filled in from a stub of the folder `stubs`.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::Path;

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
        write_new(&file, &self.text()).with_context(|| format!("failed to write `{path}`"))?;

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

fn write_new(file: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    File::create_new(file)?.write_all(text.as_bytes())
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
