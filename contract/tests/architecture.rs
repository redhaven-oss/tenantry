//! Rules for the shape of `src/`, read from its syntax. Each failure says how to fix it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use proc_macro2::{LineColumn, TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Item, UseTree};

/// The modules of `src/`, from the bottom layer up. A module uses only the modules below it.
const LAYERS: [&str; 5] = ["id", "current", "visit", "tenancy", "tenant_table"];

/// The dependencies of the library, with the only modules that use each one, and what the others
/// do instead.
const SURFACES: [(&str, &[&str], &str); 2] = [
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

#[test]
fn each_module_uses_only_the_modules_below_it() {
    let source = Source::read();
    let mut broken = Vec::new();
    for module in source.modules.keys().filter(|module| *module != "lib") {
        if !LAYERS.contains(&module.as_str()) {
            broken.push(format!(
                "contract/src/{module}.rs has no layer. Add `{module}` to `LAYERS` in \
                 contract/tests/architecture.rs, above every module that it uses."
            ));
        }
    }
    for ((from, to), line) in source.uses() {
        if layer(&to) > layer(&from) {
            let below = LAYERS.get(..layer(&from)).unwrap_or_default();
            let fix = if below.is_empty() {
                format!(
                    "`{from}` is the bottom layer. Move what it needs from `{to}` into `{from}`."
                )
            } else {
                format!(
                    "`{from}` uses only the modules below it: `{}`. Move what it needs from \
                     `{to}` down into one of them, or into `{from}`.",
                    below.join("`, `")
                )
            };
            broken.push(format!(
                "contract/src/{from}.rs:{line} uses `{to}`, which is above it. {fix}"
            ));
        }
    }

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn only_its_owners_use_each_dependency() {
    let source = Source::read();
    let mut broken = Vec::new();
    for (module, paths) in &source.modules {
        for (path, line) in paths {
            let path = path.join("::");
            for (surface, owners, why) in SURFACES {
                let on_surface = path == surface || path.starts_with(&format!("{surface}::"));
                if on_surface && !owners.contains(&module.as_str()) {
                    broken.push(format!(
                        "contract/src/{module}.rs:{line} uses `{surface}`. {why}"
                    ));
                }
            }
        }
    }
    broken.dedup();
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
    let source = Source::read();
    let mut broken = Vec::new();
    for (module, paths) in &source.modules {
        for (path, line) in paths.iter().filter(|(path, _)| !is_own(path)) {
            let hidden =
                |segment: &String| segment.starts_with("__") || segment.ends_with("Internals");
            if path.iter().any(hidden) {
                broken.push(format!(
                    "contract/src/{module}.rs:{line} uses `{}`. A name that starts with `__` or ends \
                     in `Internals` is outside the public API of its crate, so a release can \
                     change it. Build what you need from the crate's public API.",
                    path.join("::"),
                ));
            }
        }
    }
    broken.dedup();

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn the_library_has_no_comments() {
    let found = comments();

    assert!(
        found.is_empty(),
        "\nThe library has `//` comments:\n{}\nPut the fact of each comment in a name, a type, an \
         assert's message, or a test that fails without it. Then delete the comment.\n",
        found.join("\n"),
    );
}

#[test]
fn private_items_have_no_docs() {
    let mut found = Vec::new();
    for (file, text) in library_files() {
        let mut docs = PrivateDocs::default();
        docs.visit_file(&syn::parse_file(&text).expect("a file of the library parses"));
        found.extend(docs.0.into_iter().map(|line| format!("{file}:{line}")));
    }

    assert!(
        found.is_empty(),
        "\nItems that aren't `pub` have doc lines:\n{}\nRustdoc shows no private item, so its doc \
         is a comment. Put the fact of each line in a name, a type, an assert's message, or a test \
         that fails without it. Then delete the line.\n",
        found.join("\n"),
    );
}

#[test]
fn a_function_that_cargo_mutants_skips_holds_no_logic() {
    let mut found = Vec::new();
    for (file, text) in library_files() {
        let mut unmutated = Unmutated::default();
        unmutated.visit_file(&syn::parse_file(&text).expect("a file of the library parses"));
        found.extend(unmutated.found.into_iter().map(|((line, function), code)| {
            format!("{file}:{line} `{function}` holds {}", code.join(", "))
        }));
    }

    assert!(
        found.is_empty(),
        "\ncargo-mutants makes no mutant in a function named `new`, or in an `impl Default`. So \
         the mutants run asks for no test of these lines:\n{}\nMove the logic into a function with \
         another name, and call that from `new` or from `default`. cargo-mutants mutates it \
         there, and a missed mutant names each line that no test checks.\n",
        found.join("\n"),
    );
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
    for (module, text) in files() {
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
    for (module, text) in files() {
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
    for (_, text) in files() {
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

fn layer(module: &str) -> usize {
    LAYERS
        .iter()
        .position(|layer| *layer == module)
        .unwrap_or(usize::MAX)
}

/// The paths in each file of `src/`, by module, with the line of each path.
struct Source {
    modules: BTreeMap<String, Vec<(Vec<String>, usize)>>,
    /// The module that each name of the crate root comes from.
    root: BTreeMap<String, String>,
}

impl Source {
    fn read() -> Self {
        let mut modules = BTreeMap::new();
        let mut root = BTreeMap::new();
        for (module, text) in files() {
            let file = syn::parse_file(&text).expect("a file of src/ parses");
            if module == "lib" {
                root = root_names(&file);
            }
            let mut paths = Paths::default();
            paths.visit_file(&file);
            modules.insert(module, paths.found);
        }

        Self { modules, root }
    }

    /// Each use of one module by another, with the first line of it.
    fn uses(&self) -> BTreeMap<(String, String), usize> {
        let mut uses = BTreeMap::new();
        for (from, paths) in self.modules.iter().filter(|(module, _)| *module != "lib") {
            for (path, line) in paths {
                if let Some(to) = self.owner(path)
                    && to != *from
                {
                    let first = uses.entry((from.clone(), to)).or_insert(*line);
                    *first = (*first).min(*line);
                }
            }
        }
        uses
    }

    /// The module that a path through the crate root names. `None` for an item of the root.
    fn owner(&self, path: &[String]) -> Option<String> {
        let [first, name, ..] = path else {
            return None;
        };
        if first != "crate" {
            return None;
        }
        if LAYERS.contains(&name.as_str()) {
            return Some(name.clone());
        }
        self.root.get(name).cloned()
    }
}

/// Each file of `src/`, by its module, with its text.
fn files() -> Vec<(String, String)> {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut files = Vec::new();
    for entry in fs::read_dir(src).expect("src/ is readable") {
        let path = entry.expect("src/ is readable").path();
        let module = path
            .file_stem()
            .expect("a file")
            .to_string_lossy()
            .into_owned();
        let text = fs::read_to_string(&path).expect("a file of src/ is readable");
        files.push((module, text));
    }
    files
}

/// Each file of the library, as `src/lib.rs`, with its text.
fn library_files() -> Vec<(String, String)> {
    files()
        .into_iter()
        .map(|(module, text)| (format!("contract/src/{module}.rs"), text))
        .collect()
}

/// Each `//` comment of the library, as `src/lib.rs:12`. A doc comment doesn't count,
/// and neither does `//` in a string.
fn comments() -> Vec<String> {
    let mut found = Vec::new();
    for (file, text) in library_files() {
        let tokens: TokenStream = text.parse().expect("a file of src/ lexes");
        let mut literals = Vec::new();
        literal_spans(tokens, &mut literals);
        let in_a_literal = |at: LineColumn| {
            let at = (at.line, at.column);
            literals
                .iter()
                .any(|(start, end)| (start.line, start.column) <= at && at < (end.line, end.column))
        };
        for (index, line) in text.lines().enumerate() {
            let is_a_comment = |&(at, _): &(usize, &str)| {
                let doc = line[at + 2..].starts_with(['/', '!']) || line[..at].ends_with('/');
                let column = line[..at].chars().count();
                !doc && !in_a_literal(LineColumn {
                    line: index + 1,
                    column,
                })
            };
            if line.match_indices("//").any(|found| is_a_comment(&found)) {
                found.push(format!("{file}:{}", index + 1));
            }
        }
    }
    found
}

/// Adds the start and the end of each literal in `tokens` to `spans`.
fn literal_spans(tokens: TokenStream, spans: &mut Vec<(LineColumn, LineColumn)>) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => literal_spans(group.stream(), spans),
            TokenTree::Literal(literal) => {
                spans.push((literal.span().start(), literal.span().end()));
            }
            TokenTree::Ident(_) | TokenTree::Punct(_) => {}
        }
    }
}

/// The names that `lib.rs` takes from its modules, such as `pub use self::module::name`.
fn root_names(lib: &syn::File) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for item in &lib.items {
        match item {
            Item::Use(item) => {
                for path in expand(&item.tree) {
                    if let [first, module, .., name] = path.as_slice()
                        && first == "self"
                    {
                        names.insert(name.clone(), module.clone());
                    }
                }
            }
            Item::Mod(item) => {
                let uses = item.content.iter().flat_map(|(_, items)| items);
                for path in uses.filter_map(|item| match item {
                    Item::Use(item) => Some(expand(&item.tree)),
                    _ => None,
                }) {
                    if let Some([_, module, ..]) = path.first().map(Vec::as_slice) {
                        names.insert(item.ident.to_string(), module.clone());
                    }
                }
            }
            _ => {}
        }
    }
    names
}

/// Each path that a `use` item names, such as `crate::module::Name` in `use crate::module::{Name}`.
fn expand(tree: &UseTree) -> Vec<Vec<String>> {
    fn walk(tree: &UseTree, prefix: &mut Vec<String>, paths: &mut Vec<Vec<String>>) {
        let mut leaf = |name: String| {
            let mut path = prefix.clone();
            path.push(name);
            paths.push(path);
        };
        match tree {
            UseTree::Path(tree) => {
                prefix.push(tree.ident.to_string());
                walk(&tree.tree, prefix, paths);
                prefix.pop();
            }
            UseTree::Name(tree) => leaf(tree.ident.to_string()),
            UseTree::Rename(tree) => leaf(tree.ident.to_string()),
            UseTree::Glob(_) => leaf("*".to_owned()),
            UseTree::Group(group) => {
                for tree in &group.items {
                    walk(tree, prefix, paths);
                }
            }
        }
    }

    let mut paths = Vec::new();
    walk(tree, &mut Vec::new(), &mut paths);
    paths
}

/// Collects each path of a file: in `use` items, in code, and in the tokens of macro calls.
#[derive(Default)]
struct Paths {
    /// How many `mod` blocks deep the visit is.
    depth: usize,
    found: Vec<(Vec<String>, usize)>,
}

impl Paths {
    fn add(&mut self, mut path: Vec<String>, line: usize) {
        if path.first().is_some_and(|first| first == "super") {
            // Inside a `mod` block, `super` is the module itself. At the top, it is the root.
            if self.depth > 0 {
                return;
            }
            "crate".clone_into(&mut path[0]);
        }
        self.found.push((path, line));
    }

    fn add_tokens(&mut self, tokens: TokenStream) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let mut at = 0;
        while let Some(token) = tokens.get(at) {
            at += 1;
            match token {
                TokenTree::Group(group) => self.add_tokens(group.stream()),
                TokenTree::Ident(first) => {
                    let mut path = vec![first.to_string()];
                    while let (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b))) =
                        (tokens.get(at), tokens.get(at + 1))
                        && a.as_char() == ':'
                        && b.as_char() == ':'
                        && let Some(TokenTree::Ident(next)) = tokens.get(at + 2)
                    {
                        path.push(next.to_string());
                        at += 3;
                    }
                    if path.len() > 1 {
                        self.add(path, first.span().start().line);
                    }
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Paths {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.depth += 1;
        visit::visit_item_mod(self, item);
        self.depth -= 1;
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let line = item.span().start().line;
        for path in expand(&item.tree) {
            self.add(path, line);
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string());
        self.add(segments.collect(), path.span().start().line);
        visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        visit::visit_macro(self, mac);
        self.add_tokens(mac.tokens.clone());
    }
}

/// The last segment of `path`, such as `name` of `module::name`.
fn last(path: &syn::Path) -> String {
    path.segments
        .last()
        .map_or_default(|segment| segment.ident.to_string())
}

/// The line of each doc comment on an item that isn't `pub`. A variant, and an item of a trait or
/// of a trait's impl, is as public as its enum or its trait.
#[derive(Default)]
struct PrivateDocs(Vec<usize>);

impl PrivateDocs {
    fn docs(&mut self, attributes: &[syn::Attribute], visibility: &syn::Visibility) {
        if matches!(visibility, syn::Visibility::Public(_)) {
            return;
        }
        let docs = attributes.iter().filter(|attribute| {
            attribute.path().is_ident("doc") && matches!(attribute.style, syn::AttrStyle::Outer)
        });
        self.0.extend(docs.map(|doc| doc.span().start().line));
    }

    fn fields(&mut self, fields: &syn::Fields, visibility: Option<&syn::Visibility>) {
        for field in fields {
            self.docs(&field.attrs, visibility.unwrap_or(&field.vis));
        }
    }
}

impl Visit<'_> for PrivateDocs {
    fn visit_item(&mut self, item: &Item) {
        let private = syn::Visibility::Inherited;
        match item {
            Item::Const(item) => self.docs(&item.attrs, &item.vis),
            Item::Fn(item) => self.docs(&item.attrs, &item.vis),
            Item::Mod(item) => self.docs(&item.attrs, &item.vis),
            Item::Static(item) => self.docs(&item.attrs, &item.vis),
            Item::Type(item) => self.docs(&item.attrs, &item.vis),
            Item::Use(item) => self.docs(&item.attrs, &item.vis),
            Item::Macro(item) if is_exported(&item.attrs) => {
                self.docs(
                    &item.attrs,
                    &syn::Visibility::Public(syn::token::Pub::default()),
                );
            }
            Item::Macro(item) => self.docs(&item.attrs, &private),
            Item::Struct(item) => {
                self.docs(&item.attrs, &item.vis);
                self.fields(&item.fields, None);
            }
            Item::Enum(item) => {
                self.docs(&item.attrs, &item.vis);
                for variant in &item.variants {
                    self.docs(&variant.attrs, &item.vis);
                    self.fields(&variant.fields, Some(&item.vis));
                }
            }
            Item::Trait(item) => {
                self.docs(&item.attrs, &item.vis);
                for inner in &item.items {
                    let attributes = match inner {
                        syn::TraitItem::Const(inner) => &inner.attrs,
                        syn::TraitItem::Fn(inner) => &inner.attrs,
                        syn::TraitItem::Type(inner) => &inner.attrs,
                        _ => continue,
                    };
                    self.docs(attributes, &item.vis);
                }
            }
            Item::Impl(item) if item.trait_.is_none() => {
                for inner in &item.items {
                    match inner {
                        syn::ImplItem::Const(inner) => self.docs(&inner.attrs, &inner.vis),
                        syn::ImplItem::Fn(inner) => self.docs(&inner.attrs, &inner.vis),
                        syn::ImplItem::Type(inner) => self.docs(&inner.attrs, &inner.vis),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        visit::visit_item(self, item);
    }
}

/// The code of the functions that cargo-mutants skips, which it mutates in other functions, by
/// line and function. cargo-mutants 27.1 skips each function named `new` of an `impl` or a trait,
/// and each `impl Default`: see `visit_impl_item_fn`, `visit_trait_item_fn`, and `visit_item_impl`
/// in its `src/visit.rs`. In other functions it mutates each binary operator, each `!` and `-`,
/// each arm of a `match` with a `_` arm, each match guard, and each field of a struct literal
/// with `..`. Like cargo-mutants, the visit skips tests.
#[derive(Default)]
struct Unmutated {
    /// The type of the `impl`, or the trait, that the visit is in.
    of_type: String,
    /// The visit is in an `impl Default`.
    in_default: bool,
    /// The function that cargo-mutants skips, and that the visit is in.
    within: Option<String>,
    found: BTreeMap<(usize, String), Vec<String>>,
}

impl Unmutated {
    fn function(
        &mut self,
        name: &syn::Ident,
        attributes: &[syn::Attribute],
        visit: impl FnOnce(&mut Self),
    ) {
        if is_a_test(attributes) {
            return;
        }
        let skipped = self.within.is_none() && (name == "new" || self.in_default);
        if skipped {
            self.within = Some(format!("{}::{name}", self.of_type));
        }
        visit(self);
        if skipped {
            self.within = None;
        }
    }

    fn add(&mut self, at: proc_macro2::Span, code: String) {
        if let Some(function) = &self.within {
            let line = (at.start().line, function.clone());
            self.found.entry(line).or_default().push(code);
        }
    }

    fn add_operator(&mut self, operator: &impl Spanned) {
        let span = operator.span();
        let text = span.source_text().unwrap_or_default();
        self.add(span, format!("`{text}`"));
    }
}

/// `#[cfg(test)]`, or an attribute whose path ends in `test`, such as `#[tokio::test]`.
fn is_a_test(attributes: &[syn::Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        let cfg_test = attribute.path().is_ident("cfg")
            && attribute
                .parse_args::<syn::Ident>()
                .is_ok_and(|ident| ident == "test");
        cfg_test || last(attribute.path()) == "test"
    })
}

impl Visit<'_> for Unmutated {
    fn visit_item_mod(&mut self, item: &syn::ItemMod) {
        if !is_a_test(&item.attrs) {
            visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_impl(&mut self, item: &syn::ItemImpl) {
        if is_a_test(&item.attrs) {
            return;
        }
        let of_type = match &*item.self_ty {
            syn::Type::Path(path) => last(&path.path),
            _ => "_".to_owned(),
        };
        let default = item
            .trait_
            .as_ref()
            .is_some_and(|(path, _)| last(path) == "Default");
        let outer_type = std::mem::replace(&mut self.of_type, of_type);
        let outer_default = std::mem::replace(&mut self.in_default, default);
        visit::visit_item_impl(self, item);
        self.of_type = outer_type;
        self.in_default = outer_default;
    }

    fn visit_item_trait(&mut self, item: &syn::ItemTrait) {
        if is_a_test(&item.attrs) {
            return;
        }
        let outer = std::mem::replace(&mut self.of_type, item.ident.to_string());
        visit::visit_item_trait(self, item);
        self.of_type = outer;
    }

    fn visit_impl_item_fn(&mut self, item: &syn::ImplItemFn) {
        self.function(&item.sig.ident, &item.attrs, |this| {
            visit::visit_impl_item_fn(this, item);
        });
    }

    fn visit_trait_item_fn(&mut self, item: &syn::TraitItemFn) {
        self.function(&item.sig.ident, &item.attrs, |this| {
            visit::visit_trait_item_fn(this, item);
        });
    }

    fn visit_expr_binary(&mut self, expr: &syn::ExprBinary) {
        self.add_operator(&expr.op);
        visit::visit_expr_binary(self, expr);
    }

    fn visit_expr_unary(&mut self, expr: &syn::ExprUnary) {
        if matches!(expr.op, syn::UnOp::Not(_) | syn::UnOp::Neg(_)) {
            self.add_operator(&expr.op);
        }
        visit::visit_expr_unary(self, expr);
    }

    fn visit_expr_match(&mut self, expr: &syn::ExprMatch) {
        let wild = |arm: &syn::Arm| match &arm.pat {
            syn::Pat::Guard(guarded) => matches!(*guarded.pat, syn::Pat::Wild(_)),
            pat => matches!(pat, syn::Pat::Wild(_)),
        };
        let has_wild = expr.arms.iter().any(wild);
        for arm in &expr.arms {
            if let syn::Pat::Guard(guarded) = &arm.pat {
                self.add(guarded.if_token.span, "a match guard".to_owned());
            } else if has_wild && !wild(arm) {
                self.add(arm.pat.span(), "an arm of a `match` with `_`".to_owned());
            }
        }
        visit::visit_expr_match(self, expr);
    }

    fn visit_expr_struct(&mut self, expr: &syn::ExprStruct) {
        if expr.rest.is_some() {
            for field in &expr.fields {
                if let syn::Member::Named(name) = &field.member {
                    self.add(name.span(), format!("the field `{name}` beside `..`"));
                }
            }
        }
        visit::visit_expr_struct(self, expr);
    }
}
