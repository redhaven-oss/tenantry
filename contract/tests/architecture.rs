//! Rules for the shape of `src/`, read from its syntax. Each failure says how to fix it.

use std::collections::BTreeSet;
use std::fs;

use proc_macro2::{TokenStream, TokenTree};
use syn::Item;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

#[path = "../../tests/architecture/shape.rs"]
mod shape;

use shape::{Library, Surface, expand, last};

/// The modules of `src/`, from the bottom layer up. A module uses only the modules below it.
const LAYERS: [&str; 5] = ["id", "current", "visit", "tenancy", "tenant_table"];

/// The dependencies of the library, with the only modules that use each one, and what the others
/// do instead.
const SURFACES: [Surface; 2] = [
    (
        "tokio",
        &["current"],
        "Only `current` holds the task-local. Read the scope with `crate::current()`, and enter \
         one with `crate::enter`.",
    ),
    (
        "inventory",
        &["lib", "tenancy", "tenant_table"],
        "Only `tenancy` and `tenant_table` collect what crates submit at link time, and only \
         `__private` in `lib` hands `inventory` to their macros. Read what crates submit with \
         `crate::tenancy()` and `crate::tenant_tables()`.",
    ),
];

/// The public API, complete, as `src/` writes it. It holds for every 1.x release, and there is no
/// 2.0.
const PUBLIC_API: [&str; 39] = [
    "#[derive(Clone, Debug, PartialEq, Eq)] #[non_exhaustive] pub enum Current",
    "#[derive(Clone, Debug, PartialEq, Eq, Hash)] pub struct Id",
    "#[derive(Clone, Copy, Debug, PartialEq, Eq)] #[non_exhaustive] pub enum Reach",
    "#[doc(hidden)] pub mod __private",
    "#[doc(hidden)] pub mod __private { pub use inventory }",
    "#[macro_export] macro_rules! tenancy ($tenancy:expr)",
    "#[macro_export] macro_rules! tenant_table ($table:expr)",
    "Current::Central",
    "Current::Outside",
    "Current::Tenant(Id)",
    "Reach::Gone",
    "Reach::Later",
    "Reach::Yes",
    "impl AsRef<str> for Id",
    "impl From<&str> for Id",
    "impl From<Arc<str>> for Id",
    "impl Id { pub fn as_str(&self) -> &str }",
    "impl Tenancy { pub const fn new(name: &'static str) -> Self }",
    "impl Tenancy { pub const fn visits(self, run: fn(Current, Work) -> Reaching, hold: fn() -> \
     Reaching, connection: fn() -> Option<String>, list: fn(Option<Id>, u32) -> Listing) -> Self }",
    "impl Tenancy { pub fn name(&self) -> &'static str }",
    "impl TenantTable { pub const fn new(table: &'static str, column: &'static str) -> Self }",
    "impl TenantTable { pub const fn locked_first(self) -> Self }",
    "impl TenantTable { pub fn column(&self) -> &'static str }",
    "impl TenantTable { pub fn is_locked_first(&self) -> bool }",
    "impl TenantTable { pub fn table(&self) -> &'static str }",
    "impl fmt::Display for Id",
    "pub fn enter<F: Future>(state: Current, work: F) -> impl Future<Output = F::Output>",
    "pub fn current() -> Current",
    "pub fn tenancy() -> Option<&'static Tenancy>",
    "pub fn tenant_tables() -> impl Iterator<Item = &'static TenantTable>",
    "pub fn run(current: Current, work: Work) -> Reaching",
    "pub fn hold() -> Reaching",
    "pub fn connection() -> Option<String>",
    "pub fn list(after: Option<Id>, limit: u32) -> Listing",
    "pub type Work = Pin<Box<dyn Future<Output = ()> + Send + 'static>>",
    "pub type Reaching = Pin<Box<dyn Future<Output = Result<Reach, Box<dyn Error + Send + Sync>>> + \
     Send + 'static>>",
    "pub type Listing = Pin<Box<dyn Future<Output = Result<Vec<Id>, Box<dyn Error + Send + Sync>>> + \
     Send + 'static>>",
    "pub struct Tenancy",
    "pub struct TenantTable",
];

/// The library of the crate.
fn library() -> Library {
    Library {
        folder: "contract/src".to_owned(),
        layers: &LAYERS,
        surfaces: SURFACES.to_vec(),
    }
}

#[test]
fn each_module_uses_only_the_modules_below_it() {
    let broken = shape::layers(&[library()]);
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn only_its_owners_use_each_dependency() {
    let mut broken = vec![shape::surfaces(&[library()])];
    broken.retain(|broken| !broken.is_empty());
    let unowned: Vec<_> = dependencies()
        .into_iter()
        .filter(|dependency| !SURFACES.iter().any(|(surface, ..)| surface == dependency))
        .collect();
    for dependency in unowned {
        broken.push(format!(
            "`{dependency}` in [dependencies] has no owner. Add it to `SURFACES` in \
             contract/tests/architecture.rs, with the only modules of contract/src/ that use it."
        ));
    }

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn src_uses_no_item_that_a_dependency_hides() {
    let broken = shape::hidden(&[library()]);
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn the_library_has_no_comments() {
    let broken = shape::comments(&[library()]);
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn private_items_have_no_docs() {
    let broken = shape::private_docs(&[library()]);
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn a_function_that_cargo_mutants_skips_holds_no_logic() {
    let broken = shape::unmutated(&[library()]);
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn the_public_api_is_the_agreement() {
    let found: BTreeSet<String> = public_api().into_iter().collect();
    let listed: BTreeSet<String> = PUBLIC_API.iter().map(|line| (*line).to_owned()).collect();
    let mut broken = Vec::new();
    let gone: Vec<_> = listed.difference(&found).map(String::as_str).collect();
    if !gone.is_empty() {
        broken.push(format!(
            "In `PUBLIC_API` of contract/tests/architecture.rs, and not in contract/src/:\n    {}\nPut \
             each one back as it was. A change or a removal breaks a caller, and the fix would be \
             a 2.0.",
            gone.join("\n    "),
        ));
    }
    let new: Vec<_> = found.difference(&listed).map(String::as_str).collect();
    if !new.is_empty() {
        broken.push(format!(
            "In contract/src/, and not in `PUBLIC_API` of contract/tests/architecture.rs:\n    {}\nA \
             public item stays in every 1.x release. Make it private. Add it to `PUBLIC_API` only \
             when a tenancy package and a package with tenant data both need it, with a new minor \
             version in contract/Cargo.toml.",
            new.join("\n    "),
        ));
    }

    assert!(
        broken.is_empty(),
        "\n{}\nThe public API is the agreement between a tenancy package and the packages with \
         tenant data. This crate is 1.x forever, since a 2.0 would be a second copy in a build. \
         The crate docs say why.\n",
        broken.join("\n"),
    );
}

#[test]
fn the_public_api_names_no_type_of_another_crate() {
    let dependencies = dependencies();
    let mut found = Vec::new();
    for (module, text) in library().files() {
        let file = syn::parse_file(&text).expect("a file of src/ parses");
        let mut foreign = Foreign::of(&file, &dependencies);
        foreign.items(&file.items);
        found.extend(
            foreign
                .found
                .into_iter()
                .map(|(line, path)| format!("contract/src/{module}.rs:{line} `{path}`")),
        );
    }
    found.dedup();

    assert!(
        found.is_empty(),
        "\nThe public API names an item of another crate:\n{}\nThen a new major version of that \
         crate would need a 2.0 of this one, and this crate has no 2.0. Name a type of this crate \
         or of std, and keep the other crate's type in a private field. Only the hidden module \
         `__private` hands `inventory` to the macros.\n",
        found.join("\n"),
    );
}

#[test]
fn the_public_api_can_grow_in_1_x() {
    let mut broken = Vec::new();
    for (module, text) in library().files() {
        let file = syn::parse_file(&text).expect("a file of src/ parses");
        growth(
            &file.items,
            &format!("contract/src/{module}.rs"),
            &mut broken,
        );
    }

    assert!(
        broken.is_empty(),
        "\n{}\nA 1.x release only adds to the public API, so each item leaves room to add.\n",
        broken.join("\n"),
    );
}

/// The ways that `items` leave no room to grow, in `file`.
fn growth(items: &[Item], file: &str, broken: &mut Vec<String>) {
    const ERROR: &str = "The agreement has no error type. An error type grows a variant for each \
                         new failure, and a reader that matches it breaks. Return `Option`, or a \
                         value such as `Current::Outside`, and let each caller make its own \
                         error.";
    for item in items {
        let line = item.span().start().line;
        let name = match item {
            Item::Struct(item) if is_public(&item.vis) => {
                for field in item.fields.iter().filter(|field| is_public(&field.vis)) {
                    broken.push(format!(
                        "{file}:{} `{}` has a public field. A struct with one takes no new field \
                         in 1.x, and the field can never change. Make it private, and read it \
                         with a method, as `TenantTable::table` does.",
                        field.span().start().line,
                        item.ident,
                    ));
                }
                Some(&item.ident)
            }
            Item::Enum(item) if is_public(&item.vis) => {
                if !item
                    .attrs
                    .iter()
                    .any(|attribute| attribute.path().is_ident("non_exhaustive"))
                {
                    broken.push(format!(
                        "{file}:{line} `{}` isn't `#[non_exhaustive]`. A 1.x release adds a \
                         variant only to an enum that has it from its first release. Add \
                         `#[non_exhaustive]`.",
                        item.ident,
                    ));
                }
                Some(&item.ident)
            }
            Item::Type(item) if is_public(&item.vis) => Some(&item.ident),
            Item::Trait(item) if is_public(&item.vis) => Some(&item.ident),
            Item::Fn(item) if is_public(&item.vis) => {
                returns_a_result(&item.sig, file, broken, ERROR);
                None
            }
            Item::Impl(item) => {
                for inner in &item.items {
                    if let syn::ImplItem::Fn(inner) = inner
                        && is_public(&inner.vis)
                    {
                        returns_a_result(&inner.sig, file, broken, ERROR);
                    }
                }
                None
            }
            Item::Mod(item) => {
                growth(inner(item), file, broken);
                None
            }
            _ => None,
        };
        if let Some(name) = name.filter(|name| name.to_string().ends_with("Error")) {
            broken.push(format!("{file}:{line} `{name}` is an error type. {ERROR}"));
        }
    }
}

fn returns_a_result(signature: &syn::Signature, file: &str, broken: &mut Vec<String>, why: &str) {
    if let syn::ReturnType::Type(_, output) = &signature.output
        && let syn::Type::Path(output) = &**output
        && last(&output.path) == "Result"
    {
        broken.push(format!(
            "{file}:{} `{}` returns a `Result`. {why}",
            signature.span().start().line,
            signature.ident,
        ));
    }
}

fn is_public(visibility: &syn::Visibility) -> bool {
    matches!(visibility, syn::Visibility::Public(_))
}

/// A path through this crate, such as `crate::current::Current` or `$crate::Tenancy`.
fn is_own(path: &[String]) -> bool {
    path.first()
        .is_some_and(|first| ["crate", "self", "super"].contains(&first.as_str()))
}

/// The names of `[dependencies]` in `Cargo.toml`, as code writes them.
fn dependencies() -> Vec<String> {
    let manifest: toml::Table =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .expect("Cargo.toml is readable")
            .parse()
            .expect("Cargo.toml parses");
    manifest
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .map_or_default(|dependencies| {
            dependencies
                .keys()
                .map(|name| name.replace('-', "_"))
                .collect()
        })
}

/// Each public item of `src/`, as one line. An item in a `pub mod` is inside its line. A trait impl
/// is public, as is each `pub` item of an `impl`. A `pub use` of this crate adds no line: its item
/// has one.
fn public_api() -> Vec<String> {
    let mut lines = Vec::new();
    for (_, text) in library().files() {
        let file = syn::parse_file(&text).expect("a file of src/ parses");
        lines.extend(api_of(&file.items));
    }
    lines
}

fn api_of(items: &[Item]) -> Vec<String> {
    let mut lines = Vec::new();
    for item in items {
        match item {
            Item::Struct(item) if is_public(&item.vis) => {
                lines.push(format!(
                    "{}pub struct {}{}",
                    shown(&item.attrs),
                    item.ident,
                    text(&item.generics),
                ));
                for (index, field) in item.fields.iter().enumerate() {
                    if is_public(&field.vis) {
                        let name = field
                            .ident
                            .as_ref()
                            .map_or_else(|| index.to_string(), ToString::to_string);
                        lines.push(format!("{}.{name}: {}", item.ident, text(&field.ty)));
                    }
                }
            }
            Item::Enum(item) if is_public(&item.vis) => {
                lines.push(format!(
                    "{}pub enum {}{}",
                    shown(&item.attrs),
                    item.ident,
                    text(&item.generics),
                ));
                for variant in &item.variants {
                    lines.push(format!(
                        "{}::{}{}",
                        item.ident,
                        variant.ident,
                        text(&variant.fields),
                    ));
                }
            }
            Item::Fn(item) if is_public(&item.vis) => {
                lines.push(format!("{}pub {}", shown(&item.attrs), text(&item.sig)));
            }
            Item::Impl(item) => lines.extend(impl_api(item)),
            Item::Macro(item) if is_exported(&item.attrs) => {
                let name = item.ident.as_ref().map_or_default(ToString::to_string);
                lines.push(format!(
                    "{}macro_rules! {name} {}",
                    shown(&item.attrs),
                    matchers(item.mac.tokens.clone()).join(" | "),
                ));
            }
            Item::Mod(item) if is_public(&item.vis) => {
                let module = format!("{}pub mod {}", shown(&item.attrs), item.ident);
                let inner = api_of(inner(item));
                lines.extend(inner.iter().map(|line| format!("{module} {{ {line} }}")));
                lines.push(module);
            }
            Item::Use(item) if is_public(&item.vis) => {
                for path in expand(&item.tree).iter().filter(|path| !is_own(path)) {
                    lines.push(format!("pub use {}", path.join("::")));
                }
            }
            Item::Const(item) if is_public(&item.vis) => {
                lines.push(format!("pub const {}: {}", item.ident, text(&item.ty)));
            }
            Item::Static(item) if is_public(&item.vis) => {
                lines.push(format!("pub static {}: {}", item.ident, text(&item.ty)));
            }
            Item::Type(item) if is_public(&item.vis) => {
                lines.push(format!(
                    "pub type {}{} = {}",
                    item.ident,
                    text(&item.generics),
                    text(&*item.ty),
                ));
            }
            Item::Trait(item) if is_public(&item.vis) => {
                lines.push(format!("pub trait {}", item.ident));
            }
            Item::Union(item) if is_public(&item.vis) => {
                lines.push(format!("pub union {}", item.ident));
            }
            _ => {}
        }
    }
    lines
}

/// A trait impl, or each `pub` item of an inherent impl.
fn impl_api(item: &syn::ItemImpl) -> Vec<String> {
    let of_type = text(&*item.self_ty);
    if let Some((path, _)) = &item.trait_ {
        return vec![format!(
            "impl{} {} for {of_type}",
            text(&item.generics),
            text(path)
        )];
    }
    item.items
        .iter()
        .filter_map(|inner| match inner {
            syn::ImplItem::Fn(inner) if is_public(&inner.vis) => Some(format!(
                "impl {of_type} {{ {}pub {} }}",
                shown(&inner.attrs),
                text(&inner.sig),
            )),
            syn::ImplItem::Const(inner) if is_public(&inner.vis) => Some(format!(
                "impl {of_type} {{ pub const {}: {} }}",
                inner.ident,
                text(&inner.ty),
            )),
            _ => None,
        })
        .collect()
}

/// The attributes that change what a caller may do with an item, each with a space after it.
fn shown(attributes: &[syn::Attribute]) -> String {
    attributes
        .iter()
        .filter(|attribute| {
            let path = attribute.path();
            let hidden = path.is_ident("doc")
                && attribute
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|ident| ident == "hidden");
            hidden
                || ["derive", "non_exhaustive", "macro_export", "repr"]
                    .iter()
                    .any(|name| path.is_ident(name))
        })
        .fold(String::new(), |shown, attribute| {
            shown + &text(attribute) + " "
        })
}

fn is_exported(attributes: &[syn::Attribute]) -> bool {
    attributes
        .iter()
        .any(|attribute| attribute.path().is_ident("macro_export"))
}

/// The matcher of each rule of a `macro_rules!`, such as `($tenancy:expr)`.
fn matchers(tokens: TokenStream) -> Vec<String> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    tokens
        .windows(3)
        .filter_map(|window| match window {
            [
                TokenTree::Group(matcher),
                TokenTree::Punct(a),
                TokenTree::Punct(b),
            ] if a.as_char() == '=' && b.as_char() == '>' => {
                Some(normal(&matcher.span().source_text().unwrap_or_default()))
            }
            _ => None,
        })
        .collect()
}

/// The source text of `node`, on one line.
fn text(node: &impl Spanned) -> String {
    let span = node.span();
    if span.start() == span.end() {
        return String::new();
    }
    normal(&span.source_text().unwrap_or_default())
}

/// `text` on one line, with no space inside brackets and no comma before a closing one, so that
/// `rustfmt` changes no line of `PUBLIC_API`.
fn normal(text: &str) -> String {
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for (from, to) in [
        ("( ", "("),
        (" )", ")"),
        ("[ ", "["),
        (" ]", "]"),
        ("< ", "<"),
        (", )", ")"),
        (",)", ")"),
        (", >", ">"),
        (",>", ">"),
        (", }", " }"),
    ] {
        line = line.replace(from, to);
    }
    line
}

/// Finds each item of another crate in the public API of one file of `src/`.
struct Foreign {
    /// The names of the dependencies, and each name that the file imports from one.
    names: BTreeSet<String>,
    found: Vec<(usize, String)>,
}

impl Foreign {
    fn of(file: &syn::File, dependencies: &[String]) -> Self {
        let mut names: BTreeSet<String> = dependencies.iter().cloned().collect();
        for item in &file.items {
            if let Item::Use(item) = item {
                for path in expand(&item.tree) {
                    if let (Some(first), Some(name)) = (path.first(), path.last())
                        && dependencies.contains(first)
                    {
                        names.insert(name.clone());
                    }
                }
            }
        }
        Self {
            names,
            found: Vec::new(),
        }
    }

    fn items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Struct(item) if is_public(&item.vis) => {
                    self.visit_generics(&item.generics);
                    for field in item.fields.iter().filter(|field| is_public(&field.vis)) {
                        self.visit_type(&field.ty);
                    }
                }
                Item::Enum(item) if is_public(&item.vis) => {
                    self.visit_generics(&item.generics);
                    for variant in &item.variants {
                        self.visit_fields(&variant.fields);
                    }
                }
                Item::Fn(item) if is_public(&item.vis) => self.visit_signature(&item.sig),
                Item::Impl(item) => {
                    self.visit_generics(&item.generics);
                    self.visit_type(&item.self_ty);
                    if let Some((path, _)) = &item.trait_ {
                        self.visit_path(path);
                    }
                    for inner in &item.items {
                        match inner {
                            syn::ImplItem::Fn(inner) if is_public(&inner.vis) => {
                                self.visit_signature(&inner.sig);
                            }
                            syn::ImplItem::Const(inner) if is_public(&inner.vis) => {
                                self.visit_type(&inner.ty);
                            }
                            _ => {}
                        }
                    }
                }
                Item::Const(item) if is_public(&item.vis) => self.visit_type(&item.ty),
                Item::Static(item) if is_public(&item.vis) => self.visit_type(&item.ty),
                Item::Type(item) if is_public(&item.vis) => self.visit_type(&item.ty),
                Item::Use(item) if is_public(&item.vis) => {
                    for path in expand(&item.tree) {
                        if path.first().is_some_and(|first| self.names.contains(first)) {
                            self.found.push((item.span().start().line, path.join("::")));
                        }
                    }
                }
                Item::Mod(item) if is_public(&item.vis) && item.ident != "__private" => {
                    self.items(inner(item));
                }
                _ => {}
            }
        }
    }
}

impl Visit<'_> for Foreign {
    fn visit_path(&mut self, path: &syn::Path) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        if segments
            .first()
            .is_some_and(|first| self.names.contains(first))
        {
            self.found
                .push((path.span().start().line, segments.join("::")));
        }
        visit::visit_path(self, path);
    }
}

/// The items of an inline `mod`.
fn inner(item: &syn::ItemMod) -> &[Item] {
    item.content
        .as_ref()
        .map_or(&[][..], |(_, items)| items.as_slice())
}
