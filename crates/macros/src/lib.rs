//! Internal to `redhaven-tenantry`, and not for direct use. An application adds `redhaven-tenantry`,
//! and it brings this crate with it.
//!
//! The macros of `redhaven-tenantry`: `#[tenant_model]` and `#[hooks]` for tenant models, and
//! `tenant_migrations!` for tenant migrations.
//!
//! The crate reads and writes Rust syntax, and knows nothing of tenants or of the framework. So the
//! compiler keeps the rest of `redhaven-tenantry` out of it. The code that the macros write
//! names `redhaven_tenantry` and `laravel`, and compiles in the application.

#![warn(
    missing_docs,
    unreachable_pub,
    clippy::allow_attributes,
    clippy::dbg_macro,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::let_underscore_must_use,
    clippy::panic,
    clippy::print_stderr,
    clippy::print_stdout,
    clippy::todo,
    clippy::unimplemented,
    clippy::unwrap_used
)]

use std::ffi::OsStr;
use std::path::Path;

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{Attribute, Expr, Field, FnArg, GenericArgument, Ident, ImplItem, ImplItemFn, ItemImpl};
use syn::{Item, ItemStruct, LitStr, Meta, PathArguments, Token, Type, Visibility};
use syn::{parenthesized, parse_quote, parse_quote_spanned, token};

const ABOVE_MODEL: &str = "`#[redhaven_tenantry::tenant_model]` found no `#[model]` below it; put it \
                           above `#[model]` on the struct of a model";

const TAKES_COLUMN: &str = "`#[redhaven_tenantry::tenant_model]` takes the tenant column, as in \
                            `column = team_id`";

const ON_HOOKS: &str = "`#[redhaven_tenantry::hooks]` goes on the `impl Hooks` of a tenant model";

const CHECKED: [&str; 8] = [
    "has_one",
    "has_many",
    "belongs_to",
    "belongs_to_many",
    "morph_one",
    "morph_many",
    "morph_to_many",
    "morphed_by_many",
];

/// Makes a model a tenant model, whose rows belong to a tenant. It goes above `#[model]`, as in
/// `#[redhaven_tenantry::tenant_model] #[model] pub struct Project`.
///
/// It implements `redhaven_tenantry::TenantModel` for the model. The tenant column is `tenant_id`,
/// and `#[redhaven_tenantry::tenant_model(column = team_id)]` names another field.
///
/// It adds the model to the tenant models of the application. When the application boots, the
/// provider closes the table of each one that it doesn't name.
///
/// A model without `#[model(hooks)]` gets `hooks`, and an `impl Hooks` whose `creating` sets the
/// tenant column to the current tenant's ID. A model with `#[model(hooks)]` keeps its own
/// `impl Hooks`, and marks it with `#[redhaven_tenantry::hooks]`.
///
/// A relationship of the model to a tenant model takes that model's condition as its filter, as
/// in `#[has_many(filter = Task::scope())]`. Without it, the model doesn't compile, and neither
/// does a filter of another type. The check covers `has_one`, `has_many`, `belongs_to`,
/// `belongs_to_many`, `morph_one`, `morph_many`, `morph_to_many`, and `morphed_by_many`.
#[proc_macro_attribute]
pub fn tenant_model(args: TokenStream, item: TokenStream) -> TokenStream {
    let expanded = tenant_model_of(args.into(), item.clone().into());
    or_the_item(expanded, item)
}

/// Marks the `impl Hooks` of a tenant model with `#[model(hooks)]`. Its `creating` hook then sets
/// the tenant column to the current tenant's ID first, and runs the application's code after.
/// An `impl Hooks` without `creating` gets one that sets the tenant column.
#[proc_macro_attribute]
pub fn hooks(args: TokenStream, item: TokenStream) -> TokenStream {
    let expanded = hooks_of(args.into(), item.clone().into());
    or_the_item(expanded, item)
}

/// Makes the tenant migrations of an application from the files of a folder. It goes at module
/// level, as in
/// `redhaven_tenantry::tenant_migrations!(fn tenant_migrations = "database/migrations/tenant");`.
///
/// It takes what `laravel::db::migrations!` takes: `pub` or nothing, the name of a function, and
/// the folder, from the root of the crate. The function returns the
/// `redhaven_tenantry::TenantMigrations` that `TenantryServiceProvider::tenant_database` takes.
///
/// Each `.rs` file of the folder is a migration, and the file's name without `.rs` is the
/// migration's name. The file has the `migrate` function of a migration of the framework.
/// `pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()>` runs in a transaction.
/// `pub async fn migrate(connection: &Connection) -> laravel::Result<()>` runs without one.
/// A file whose `migrate` comes from a macro call, such as `laravel::cache::tables!();`, runs in
/// a transaction.
///
/// A change to a file builds the crate again. A new file or a removed file does so when the
/// `build.rs` of the crate prints `cargo::rerun-if-changed=database/migrations`.
///
/// The `TenantMigrations` keep the folder, as it is written, so that `tenants:make-migration`
/// writes a new migration there, under the base path of the application.
#[proc_macro]
pub fn tenant_migrations(input: TokenStream) -> TokenStream {
    match tenant_migrations_of(input.into()) {
        Ok(expanded) => expanded.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn or_the_item(expanded: syn::Result<Tokens>, item: TokenStream) -> TokenStream {
    match expanded {
        Ok(expanded) => expanded.into(),
        Err(error) => {
            let mut item = Tokens::from(item);
            item.extend(error.to_compile_error());
            item.into()
        }
    }
}

fn tenant_model_of(args: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let column = column_of(args)?;
    let mut model: ItemStruct =
        syn::parse2(item).map_err(|_| syn::Error::new(Span::call_site(), ABOVE_MODEL))?;
    let attribute = model
        .attrs
        .iter_mut()
        .find(|attribute| is_last(attribute.path(), "model"))
        .ok_or_else(|| syn::Error::new(Span::call_site(), ABOVE_MODEL))?;
    let had_hooks = add_hooks(attribute)?;
    let name = &model.ident;
    let field = model
        .fields
        .iter()
        .find(|field| {
            field
                .ident
                .as_ref()
                .is_some_and(|ident| ident.unraw() == column.unraw())
        })
        .ok_or_else(|| {
            let message = format!(
                "`{name}` has no field `{column}` for the tenant column; add it, or name another \
                 field with `#[redhaven_tenantry::tenant_model(column = ..)]`"
            );
            syn::Error::new(column.span(), message)
        })?;
    let (field, value) = (&field.ident, &field.ty);

    let hooks = (!had_hooks).then(|| {
        let creating = creating();
        quote! {
            impl ::laravel::model::Hooks for #name {
                #creating
            }

            impl ::redhaven_tenantry::TenantHooks for #name {}
        }
    });

    let checks = checks(name, model.fields.iter().filter_map(relationship));

    Ok(quote! {
        #model

        #checks

        impl ::redhaven_tenantry::TenantModel for #name {
            type Value = #value;

            const COLUMN: ::laravel::model::Column<Self, #value> = Self::#field;

            fn ours() -> ::laravel::db::Builder<Self> {
                Self::query().filter(<Self as ::redhaven_tenantry::TenantModel>::scope())
            }
        }

        ::redhaven_tenantry::__private::inventory::submit! {
            ::redhaven_tenantry::__private::TenantModelEntry::of::<#name>()
        }

        #hooks
    })
}

struct Relationship<'a> {
    field: &'a Ident,
    kind: String,
    related: &'a Type,
    filter: Option<Expr>,
}

fn relationship(field: &Field) -> Option<Relationship<'_>> {
    let (kind, attribute) = field.attrs.iter().find_map(|attribute| {
        let kind = attribute.path().get_ident()?.to_string();
        CHECKED
            .contains(&kind.as_str())
            .then_some((kind, attribute))
    })?;
    Some(Relationship {
        field: field.ident.as_ref()?,
        kind,
        related: related(&field.ty)?,
        filter: filter(attribute).ok()?,
    })
}

fn related(ty: &Type) -> Option<&Type> {
    let (_, related) = first_argument(ty)?;
    match first_argument(related) {
        Some((option, inner)) if option == "Option" => Some(inner),
        _ => Some(related),
    }
}

fn first_argument(ty: &Type) -> Option<(&Ident, &Type)> {
    let Type::Path(path) = ty else { return None };
    let last = path.path.segments.last()?;
    let PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return None;
    };
    match arguments.args.first()? {
        GenericArgument::Type(argument) => Some((&last.ident, argument)),
        _ => None,
    }
}

fn filter(attribute: &Attribute) -> syn::Result<Option<Expr>> {
    let mut filter = None;
    if let Meta::Path(_) = attribute.meta {
        return Ok(filter);
    }
    attribute.parse_nested_meta(|meta| {
        if meta.path.is_ident("filter") {
            filter = Some(meta.value()?.parse()?);
        } else if meta.input.peek(Token![=]) {
            meta.value()?.parse::<Expr>()?;
        } else if meta.input.peek(token::Paren) {
            let arguments;
            parenthesized!(arguments in meta.input);
            arguments.parse::<Tokens>()?;
        }
        Ok(())
    })?;
    Ok(filter)
}

fn checks<'a>(model: &Ident, relationships: impl Iterator<Item = Relationship<'a>>) -> Tokens {
    let checks: Vec<_> = relationships
        .map(|relationship| check(model, relationship))
        .collect();
    if checks.is_empty() {
        return Tokens::new();
    }
    quote! {
        const _: () = {
            struct Related<R>(::core::marker::PhantomData<R>);
            #(#checks)*
        };
    }
}

fn check(model: &Ident, relationship: Relationship<'_>) -> Tokens {
    let Relationship {
        field,
        kind,
        related,
        filter,
    } = relationship;
    let field_name = field.unraw();
    let related_name = quote!(#related).to_string().replace(' ', "");
    let fix = format!("filter = {related_name}::scope()");
    let (message, label, unfiltered, filter) = match filter {
        None => (
            format!(
                "the relationship `{field_name}` of `{model}` has no filter, and `{related_name}` \
                 is a tenant model"
            ),
            format!("add `{fix}` to its `#[{kind}]`"),
            Some(quote!(
                struct Unfiltered;
            )),
            quote_spanned!(field.span()=> Unfiltered),
        ),
        Some(filter) => (
            format!(
                "the filter of the relationship `{field_name}` of `{model}` is a `{{Self}}`, not \
                 the condition of the tenant model `{related_name}`"
            ),
            format!("expected `{related_name}::scope()`"),
            None,
            quote!(#filter),
        ),
    };
    let note = format!(
        "a relationship to a tenant model reads only the current tenant's rows: write \
         `#[{kind}({fix})]`, and `{related_name}::scope() & ..` to add a condition"
    );
    quote! {
        const _: () = {
            #[diagnostic::on_unimplemented(message = #message, label = #label, note = #note)]
            trait Filter<R> {}

            impl<R> Filter<R> for ::redhaven_tenantry::TenantScope<R> {}

            trait OfTenantModel<R> {
                fn check<F: Filter<R>>(&self, _: F) {}
            }

            impl<R: ::redhaven_tenantry::TenantModel> OfTenantModel<R> for Related<R> {}

            trait OfOtherModel {
                fn check<F>(&self, _: F) {}
            }

            impl<R> OfOtherModel for &Related<R> {}

            #unfiltered

            let _ = || (&Related::<#related>(::core::marker::PhantomData)).check(#filter);
        };
    }
}

fn column_of(args: Tokens) -> syn::Result<Ident> {
    if args.is_empty() {
        return Ok(Ident::new("tenant_id", Span::call_site()));
    }
    let column = |input: ParseStream| {
        let option: Ident = input.parse()?;
        if option != "column" {
            return Err(input.error(TAKES_COLUMN));
        }
        input.parse::<Token![=]>()?;
        let column = input.parse()?;
        input.parse::<Option<Token![,]>>()?;
        Ok(column)
    };
    column
        .parse2(args)
        .map_err(|error| syn::Error::new(error.span(), TAKES_COLUMN))
}

fn is_last(path: &syn::Path, name: &str) -> bool {
    path.segments.last().is_some_and(|last| last.ident == name)
}

fn add_hooks(attribute: &mut Attribute) -> syn::Result<bool> {
    let mut options = match &attribute.meta {
        Meta::Path(_) => Punctuated::new(),
        _ => attribute.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?,
    };
    let hooks = |option: &Meta| matches!(option, Meta::Path(path) if path.is_ident("hooks"));
    if options.iter().any(hooks) {
        return Ok(true);
    }
    options.push(parse_quote!(hooks));
    let path = attribute.path();
    *attribute = parse_quote!(#[#path(#options)]);
    Ok(false)
}

fn creating() -> ImplItemFn {
    parse_quote! {
        fn creating(
            draft: &mut ::laravel::model::Draft<Self>,
        ) -> impl ::core::future::Future<Output = ::laravel::Result<()>> + ::core::marker::Send {
            ::core::future::ready(<Self as ::redhaven_tenantry::TenantModel>::set_tenant(draft))
        }
    }
}

fn hooks_of(args: Tokens, item: Tokens) -> syn::Result<Tokens> {
    if !args.is_empty() {
        return Err(syn::Error::new_spanned(
            args,
            "`#[redhaven_tenantry::hooks]` takes no arguments",
        ));
    }
    let mut hooks: ItemImpl =
        syn::parse2(item).map_err(|_| syn::Error::new(Span::call_site(), ON_HOOKS))?;
    let of_hooks = hooks.trait_.as_ref();
    if !of_hooks.is_some_and(|(_, path, _)| is_last(path, "Hooks")) {
        return Err(syn::Error::new(Span::call_site(), ON_HOOKS));
    }
    let creating = hooks.items.iter_mut().find_map(|item| match item {
        ImplItem::Fn(function) if function.sig.ident == "creating" => Some(function),
        _ => None,
    });
    match creating {
        Some(creating) => set_the_tenant_first(creating)?,
        None => hooks.items.push(ImplItem::Fn(self::creating())),
    }

    let model = &hooks.self_ty;
    let (generics, _, bounds) = hooks.generics.split_for_impl();
    Ok(quote! {
        #hooks

        impl #generics ::redhaven_tenantry::TenantHooks for #model #bounds {}
    })
}

fn set_the_tenant_first(creating: &mut ImplItemFn) -> syn::Result<()> {
    let mut inputs = creating.sig.inputs.iter_mut();
    let (Some(FnArg::Typed(input)), None) = (inputs.next(), inputs.next()) else {
        return Err(syn::Error::new_spanned(
            &creating.sig,
            "`creating` takes one argument, the draft",
        ));
    };
    let draft = Ident::new("draft", Span::mixed_site());
    let pattern = std::mem::replace(&mut *input.pat, parse_quote!(#draft));
    let set = quote!(<Self as ::redhaven_tenantry::TenantModel>::set_tenant(&mut *#draft));
    let body = &mut creating.block;
    let span = body.brace_token.span.join();

    body.stmts = if creating.sig.asyncness.is_some() {
        let stmts = &body.stmts;
        parse_quote_spanned! {span=>
            #set?;
            let #pattern = #draft;
            #(#stmts)*
        }
    } else {
        let (set_the_tenant, hook) = (
            Ident::new("set_the_tenant", Span::mixed_site()),
            Ident::new("hook", Span::mixed_site()),
        );
        let stmts = &body.stmts;
        parse_quote_spanned! {span=>
            let #set_the_tenant = #set;
            let #pattern = #draft;
            let #hook = { #(#stmts)* };
            async move {
                match #set_the_tenant {
                    ::core::result::Result::Ok(()) => #hook.await,
                    ::core::result::Result::Err(error) => ::core::result::Result::Err(error),
                }
            }
        }
    };
    Ok(())
}

struct FolderOfMigrations {
    visibility: Visibility,
    function: Ident,
    folder: LitStr,
}

impl Parse for FolderOfMigrations {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(LitStr) {
            let folder: LitStr = input.parse()?;
            let at_module_level = format!(
                "declare tenant migrations at module level, such as \
                 `redhaven_tenantry::tenant_migrations!(fn tenant_migrations = {:?});`",
                folder.value()
            );
            return Err(syn::Error::new(folder.span(), at_module_level));
        }

        let visibility = input.parse()?;
        input.parse::<Token![fn]>()?;
        let function = input.parse()?;
        input.parse::<Token![=]>()?;
        let folder = input.parse()?;

        Ok(Self {
            visibility,
            function,
            folder,
        })
    }
}

fn tenant_migrations_of(input: Tokens) -> syn::Result<Tokens> {
    let FolderOfMigrations {
        visibility,
        function,
        folder,
    } = syn::parse2(input)?;
    let error = |message: String| syn::Error::new(folder.span(), message);
    let root = std::env::var("CARGO_MANIFEST_DIR")
        .map_err(|_| error("`CARGO_MANIFEST_DIR` isn't set".to_owned()))?;
    let path = Path::new(&root).join(folder.value());
    let mounted = path.to_str().ok_or_else(|| {
        let folder = path.display();
        error(format!("the folder `{folder}` isn't named in valid UTF-8"))
    })?;

    let mut modules = Vec::new();
    let mut wrappers = Vec::new();
    let mut added = Vec::new();
    let mut the_compiler_reports_a_file_that_does_not_parse = false;
    for (index, (migration, file)) in migration_files(&path).map_err(error)?.iter().enumerate() {
        let module = format_ident!("__{index}");
        modules.push(quote! {
            #[path = #file]
            mod #module;
        });
        let text = std::fs::read_to_string(path.join(file)).ok();
        let Some(parsed) = text.and_then(|text| syn::parse_file(&text).ok()) else {
            the_compiler_reports_a_file_that_does_not_parse = true;
            continue;
        };

        let wrapper = format_ident!("__migrate_{index}");
        let migrating = quote! {
            ::std::pin::Pin<::std::boxed::Box<
                dyn ::core::future::Future<Output = ::laravel::Result<()>>
                    + ::core::marker::Send
                    + 'a,
            >>
        };
        match form(migration, &parsed.items).map_err(error)? {
            Form::InTransaction => {
                wrappers.push(quote! {
                    fn #wrapper<'a>(tx: &'a mut ::laravel::db::Transaction<'_>) -> #migrating {
                        ::std::boxed::Box::pin(#module::migrate(tx))
                    }
                });
                added.push(quote!(.__in_transaction(#migration, #wrapper)));
            }
            Form::OnConnection => {
                wrappers.push(quote! {
                    fn #wrapper<'a>(connection: &'a ::laravel::db::Connection) -> #migrating {
                        ::std::boxed::Box::pin(#module::migrate(connection))
                    }
                });
                added.push(quote!(.__on_connection(#migration, #wrapper)));
            }
        }
    }
    if the_compiler_reports_a_file_that_does_not_parse {
        wrappers.clear();
        added.clear();
    }

    let container = format_ident!("__{}_tenant_migrations", function.unraw());
    Ok(quote! {
        #[doc(hidden)]
        #[path = #mounted]
        mod #container {
            #(#modules)*

            pub(super) fn load() -> ::redhaven_tenantry::TenantMigrations {
                #(#wrappers)*
                ::redhaven_tenantry::TenantMigrations::default().__folder(#folder) #(#added)*
            }
        }

        #visibility fn #function() -> ::redhaven_tenantry::TenantMigrations {
            #container::load()
        }
    })
}

fn migration_files(folder: &Path) -> Result<Vec<(String, String)>, String> {
    if !folder.is_dir() {
        let folder = folder.display();
        return Err(format!("there's no folder of tenant migrations `{folder}`"));
    }
    let unreadable = |error: std::io::Error| {
        let folder = folder.display();
        format!("the folder of tenant migrations `{folder}` can't be read: {error}")
    };

    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        if !path.is_file() || path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let migration = path.file_stem().and_then(OsStr::to_str);
        let Some(names) = migration.zip(path.file_name().and_then(OsStr::to_str)) else {
            let file = path.display();
            return Err(format!(
                "the tenant migration `{file}` isn't named in valid UTF-8"
            ));
        };
        if !names.0.starts_with('.') {
            files.push((names.0.to_owned(), names.1.to_owned()));
        }
    }
    files.sort();

    Ok(files)
}

#[derive(Debug, PartialEq)]
enum Form {
    InTransaction,
    OnConnection,
}

fn form(migration: &str, items: &[Item]) -> Result<Form, String> {
    let function = |name: &str| {
        items.iter().find_map(|item| match item {
            Item::Fn(function) if function.sig.ident == name => Some(function),
            _ => None,
        })
    };
    let fix = match (function("up").is_some(), function("down").is_some()) {
        (true, true) => "rename `up` to `migrate` and delete `down`",
        (true, false) => "rename `up` to `migrate`",
        (false, true) => "delete `down`",
        (false, false) => "",
    };
    if !fix.is_empty() {
        return Err(format!(
            "migrations only run forward, so {fix} in the tenant migration `{migration}`"
        ));
    }

    let Some(migrate) = function("migrate") else {
        let a_macro_call_can_define_it = items
            .iter()
            .any(|item| matches!(item, Item::Macro(call) if call.ident.is_none()));
        if a_macro_call_can_define_it {
            return Ok(Form::InTransaction);
        }
        return Err(format!(
            "the tenant migration `{migration}` has no top-level `pub async fn migrate`"
        ));
    };
    let mut parameters = migrate.sig.inputs.iter();
    match (parameters.next(), parameters.next()) {
        (Some(FnArg::Typed(only)), None) if refers_to(&only.ty, "Transaction", true) => {
            Ok(Form::InTransaction)
        }
        (Some(FnArg::Typed(only)), None) if refers_to(&only.ty, "Connection", false) => {
            Ok(Form::OnConnection)
        }
        _ => Err(format!(
            "`migrate` in the tenant migration `{migration}` must take `&mut Transaction<'_>` or \
             `&Connection`"
        )),
    }
}

fn refers_to(ty: &Type, name: &str, mutably: bool) -> bool {
    let Type::Reference(reference) = ty else {
        return false;
    };

    reference.mutability.is_some() == mutably
        && matches!(&*reference.elem, Type::Path(referred) if is_last(&referred.path, name))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use quote::quote;

    use super::{Form, form, hooks_of, migration_files, tenant_migrations_of, tenant_model_of};

    fn error(expanded: syn::Result<proc_macro2::TokenStream>) -> String {
        expanded.unwrap_err().to_string()
    }

    fn text(expanded: syn::Result<proc_macro2::TokenStream>) -> String {
        expanded.unwrap().to_string()
    }

    #[test]
    fn a_tenant_model_below_model_names_the_order() {
        let below = tenant_model_of(
            quote!(),
            quote!(
                pub struct Project {
                    pub tenant_id: i64,
                }
            ),
        );
        let not_a_struct = tenant_model_of(quote!(), quote!(impl Project {}));

        assert!(error(below).contains("put it above `#[model]`"));
        assert!(error(not_a_struct).contains("put it above `#[model]`"));
    }

    #[test]
    fn a_tenant_model_without_its_column_names_it() {
        let model = quote!(
            #[model]
            pub struct Project {
                pub team: i64,
            }
        );

        assert!(error(tenant_model_of(quote!(), model.clone())).contains("no field `tenant_id`"));
        let column = tenant_model_of(quote!(column = team_id), model.clone());
        assert!(error(column).contains("no field `team_id`"));
        for wrong in [
            quote!(table = team),
            quote!(column team),
            quote!(column = team, x),
        ] {
            let wrong = tenant_model_of(wrong, model.clone());
            assert!(error(wrong).contains("takes the tenant column"));
        }
        assert!(text(tenant_model_of(quote!(column = team,), model)).contains("Self :: team"));
    }

    #[test]
    fn a_tenant_model_adds_hooks_once() {
        let expand = |model| text(tenant_model_of(quote!(), model));

        let plain = expand(quote!(
            #[model]
            pub struct Project {
                pub tenant_id: i64,
            }
        ));
        assert!(plain.contains("# [model (hooks)]"));
        assert!(plain.contains("impl :: laravel :: model :: Hooks for Project"));
        let named = expand(quote!(
            #[laravel::model::model(table = "work")]
            struct Project {
                tenant_id: i64,
            }
        ));
        assert!(named.contains("# [laravel :: model :: model (table = \"work\" , hooks)]"));
        let own = expand(quote!(
            #[model(hooks)]
            pub struct Project {
                pub tenant_id: i64,
            }
        ));
        assert!(own.contains("# [model (hooks)]"));
        assert!(!own.contains("Hooks for Project"));
        assert!(!own.contains("TenantHooks"));
        let wrong = tenant_model_of(
            quote!(),
            quote!(
                #[model = 1]
                struct Project {
                    tenant_id: i64,
                }
            ),
        );
        assert!(wrong.is_err());
    }

    fn checks_of(fields: &proc_macro2::TokenStream) -> String {
        text(tenant_model_of(
            quote!(),
            quote!(
                #[model]
                pub struct Project {
                    pub tenant_id: i64,
                    #fields
                }
            ),
        ))
    }

    #[test]
    fn a_relationship_without_a_filter_names_the_filter() {
        let checks = checks_of(&quote!(
            #[has_many]
            pub tasks: HasMany<Task>,
        ));

        assert!(checks.contains(
            "\"the relationship `tasks` of `Project` has no filter, and `Task` is a tenant model\""
        ));
        assert!(checks.contains("\"add `filter = Task::scope()` to its `#[has_many]`\""));
        assert!(checks.contains("`#[has_many(filter = Task::scope())]`"));
        assert!(checks.contains("struct Unfiltered ;"));
        assert!(checks.contains(
            "Related :: < Task > (:: core :: marker :: PhantomData)) . check (Unfiltered)"
        ));
    }

    #[test]
    fn a_relationship_with_a_filter_checks_its_type() {
        let checks = checks_of(&quote!(
            #[has_one(foreign_key = "project_id", latest_of_many, of_many(Task::id, max), filter = Task::scope() & Task::done)]
            pub task: HasOne<Option<crate::work::Task>>,
        ));

        assert!(checks.contains(
            "\"the filter of the relationship `task` of `Project` is a `{Self}`, not the condition \
             of the tenant model `crate::work::Task`\""
        ));
        assert!(checks.contains("`#[has_one(filter = crate::work::Task::scope())]`"));
        assert!(checks.contains("check (Task :: scope () & Task :: done)"));
        assert!(checks.contains("Related :: < crate :: work :: Task >"));
        assert!(!checks.contains("Unfiltered"));
    }

    #[test]
    fn each_relationship_with_a_related_model_is_checked() {
        for kind in super::CHECKED {
            let kind = syn::Ident::new(kind, proc_macro2::Span::call_site());
            let checks = checks_of(&quote!(
                #[serde(skip)]
                #[#kind(Comment::commentable)]
                pub related: Relation<Task>,
            ));
            assert!(checks.contains("Related :: < Task >"), "{kind}");
        }
        let boxed = checks_of(&quote!(
            #[has_many]
            pub tasks: HasMany<Box<Task>>,
        ));
        assert!(boxed.contains("Related :: < Box < Task > >"));
    }

    #[test]
    fn other_fields_and_relationships_are_left_to_the_guard() {
        let checks = checks_of(&quote!(
            pub name: String,
            pub tags: Vec<String>,
            #[morph_to]
            pub commentable: MorphTo<Commentable>,
            #[has_many_through(Project::environments, Environment::deployments)]
            pub deployments: HasManyThrough<Deployment>,
            #[has_many = 1]
            pub broken: HasMany<Task>,
            #[has_many(filter)]
            pub empty: HasMany<Task>,
            #[has_many]
            pub array: [Task; 1],
            #[has_many]
            pub lifetime: HasMany<'static>,
            #[has_many]
            pub bare: HasMany,
            #[laravel::model::has_many]
            pub path: HasMany<Task>,
        ));

        assert!(!checks.contains("Related"));
        assert!(!checks.contains("const _"));
    }

    #[test]
    fn hooks_goes_on_an_impl_of_hooks() {
        let on_a_struct = hooks_of(
            quote!(),
            quote!(
                struct Project;
            ),
        );
        let on_another_trait = hooks_of(quote!(), quote!(impl Clone for Project {}));
        let inherent = hooks_of(quote!(), quote!(impl Project {}));
        let with_arguments = hooks_of(quote!(column), quote!(impl Hooks for Project {}));

        assert!(error(on_a_struct).contains("goes on the `impl Hooks`"));
        assert!(error(on_another_trait).contains("goes on the `impl Hooks`"));
        assert!(error(inherent).contains("goes on the `impl Hooks`"));
        assert!(error(with_arguments).contains("takes no arguments"));
    }

    #[test]
    fn hooks_without_creating_keeps_the_other_hooks() {
        let deleting = hooks_of(
            quote!(),
            quote!(impl Hooks for Project {
                async fn deleting(&self) -> laravel::Result<()> { Ok(()) }
            }),
        );

        let deleting = text(deleting);
        assert!(deleting.contains("async fn deleting (& self)"));
        assert!(deleting.contains("fn creating"));
    }

    #[test]
    fn hooks_needs_the_draft() {
        let two = hooks_of(
            quote!(),
            quote!(impl Hooks for Project {
                async fn creating(a: &mut Draft<Self>, b: i64) -> laravel::Result<()> { Ok(()) }
            }),
        );
        let none = hooks_of(
            quote!(),
            quote!(impl Hooks for Project {
                async fn creating() -> laravel::Result<()> { Ok(()) }
            }),
        );

        assert!(error(two).contains("takes one argument"));
        assert!(error(none).contains("takes one argument"));
    }

    fn folder(test: &str, files_and_folders_that_end_in_a_slash: &[(&str, &str)]) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "redhaven-tenantry-macros-{}-{test}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&folder).ok();
        std::fs::create_dir_all(&folder).unwrap();
        for (name, text) in files_and_folders_that_end_in_a_slash {
            match name.strip_suffix('/') {
                Some(name) => std::fs::create_dir(folder.join(name)).unwrap(),
                None => std::fs::write(folder.join(name), text).unwrap(),
            }
        }
        folder
    }

    fn migrations_of(folder: &Path) -> syn::Result<proc_macro2::TokenStream> {
        let folder = folder.to_str().unwrap();
        tenant_migrations_of(quote!(pub fn tenant_migrations = #folder))
    }

    fn form_of(file: &str) -> Result<Form, String> {
        form("create_notes", &syn::parse_file(file).unwrap().items)
    }

    const IN_A_TRANSACTION: &str =
        "pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> { Ok(()) }";
    const ON_A_CONNECTION: &str =
        "pub async fn migrate(db: &laravel::db::Connection) -> laravel::Result<()> { Ok(()) }";

    #[test]
    fn tenant_migrations_mount_the_folder_and_each_file_in_name_order() {
        let folder = folder(
            "mounts",
            &[
                ("2026_01_02_add_tags.rs", ON_A_CONNECTION),
                ("2026_01_01_create_notes.rs", IN_A_TRANSACTION),
            ],
        );
        let path = folder.to_str().unwrap();
        let expanded = text(migrations_of(&folder));

        let migrating = quote! {
            ::std::pin::Pin<::std::boxed::Box<
                dyn ::core::future::Future<Output = ::laravel::Result<()>>
                    + ::core::marker::Send
                    + 'a,
            >>
        };
        let expected = quote! {
            #[doc(hidden)]
            #[path = #path]
            mod __tenant_migrations_tenant_migrations {
                #[path = "2026_01_01_create_notes.rs"]
                mod __0;
                #[path = "2026_01_02_add_tags.rs"]
                mod __1;

                pub(super) fn load() -> ::redhaven_tenantry::TenantMigrations {
                    fn __migrate_0<'a>(tx: &'a mut ::laravel::db::Transaction<'_>) -> #migrating {
                        ::std::boxed::Box::pin(__0::migrate(tx))
                    }
                    fn __migrate_1<'a>(connection: &'a ::laravel::db::Connection) -> #migrating {
                        ::std::boxed::Box::pin(__1::migrate(connection))
                    }
                    ::redhaven_tenantry::TenantMigrations::default()
                        .__folder(#path)
                        .__in_transaction("2026_01_01_create_notes", __migrate_0)
                        .__on_connection("2026_01_02_add_tags", __migrate_1)
                }
            }

            pub fn tenant_migrations() -> ::redhaven_tenantry::TenantMigrations {
                __tenant_migrations_tenant_migrations::load()
            }
        };
        assert_eq!(expanded, expected.to_string());
    }

    #[test]
    fn tenant_migrations_read_a_folder_from_the_root_of_the_crate() {
        let expanded = text(tenant_migrations_of(quote!(
            fn r#of_tests = "../../tests/migrations/tenant"
        )));

        let root = env!("CARGO_MANIFEST_DIR");
        let mounted = format!("# [path = \"{root}/../../tests/migrations/tenant\"]");
        assert!(expanded.contains(&mounted), "{expanded}");
        assert!(expanded.contains("mod __of_tests_tenant_migrations {"));
        assert!(expanded.contains("# [path = \"2026_01_01_000000_create_notes_table.rs\"]"));
        assert!(expanded.ends_with(
            "fn r#of_tests () -> :: redhaven_tenantry :: TenantMigrations \
             { __of_tests_tenant_migrations :: load () }"
        ));
    }

    #[test]
    fn tenant_migrations_are_only_the_rust_files_of_the_folder() {
        let folder = folder(
            "files",
            &[
                ("b.rs", ""),
                ("a.rs", ""),
                (".hidden.rs", ""),
                ("notes.txt", ""),
                ("README", ""),
                ("folder.rs/", ""),
            ],
        );

        let files = migration_files(&folder).unwrap();
        let names = |(migration, file): &(String, String)| format!("{migration} in {file}");
        let files: Vec<_> = files.iter().map(names).collect();
        assert_eq!(files, ["a in a.rs", "b in b.rs"]);
    }

    #[test]
    fn tenant_migrations_of_an_empty_folder_are_none() {
        let folder = folder("empty", &[]);
        let expanded = text(migrations_of(&folder));

        assert!(expanded.contains(&loads_none(&folder)), "{expanded}");
    }

    fn loads_none(folder: &Path) -> String {
        let folder = folder.to_str().unwrap();
        quote! {
            pub(super) fn load() -> ::redhaven_tenantry::TenantMigrations {
                ::redhaven_tenantry::TenantMigrations::default().__folder(#folder)
            }
        }
        .to_string()
    }

    #[test]
    fn tenant_migrations_without_their_folder_name_it() {
        let missing = error(tenant_migrations_of(quote!(
            fn tenant_migrations = "database/migrations/missing"
        )));

        let root = env!("CARGO_MANIFEST_DIR");
        assert_eq!(
            missing,
            format!("there's no folder of tenant migrations `{root}/database/migrations/missing`")
        );
    }

    #[test]
    fn tenant_migrations_as_an_expression_name_the_declaration() {
        let expression = error(tenant_migrations_of(quote!("database/migrations/tenant")));

        assert_eq!(
            expression,
            "declare tenant migrations at module level, such as \
             `redhaven_tenantry::tenant_migrations!(fn tenant_migrations = \
             \"database/migrations/tenant\");`"
        );
    }

    #[test]
    fn a_tenant_migration_that_does_not_parse_is_left_to_the_compiler() {
        let folder = folder(
            "unparsed",
            &[
                ("a.rs", IN_A_TRANSACTION),
                ("b.rs", "pub async fn migrate("),
            ],
        );
        let expanded = text(migrations_of(&folder));

        assert!(expanded.contains("# [path = \"a.rs\"] mod __0 ;"));
        assert!(expanded.contains("# [path = \"b.rs\"] mod __1 ;"));
        assert!(expanded.contains(&loads_none(&folder)), "{expanded}");
    }

    #[test]
    fn a_tenant_migration_of_the_wrong_form_names_its_fix() {
        let folder = folder("fix", &[("create_notes.rs", "pub async fn up() {}")]);

        assert_eq!(
            error(migrations_of(&folder)),
            "migrations only run forward, so rename `up` to `migrate` in the tenant migration \
             `create_notes`"
        );
    }

    #[test]
    fn the_parameter_of_migrate_says_how_a_tenant_migration_runs() {
        assert_eq!(form_of(IN_A_TRANSACTION), Ok(Form::InTransaction));
        assert_eq!(form_of(ON_A_CONNECTION), Ok(Form::OnConnection));
        assert_eq!(
            form_of("laravel::cache::tables!();"),
            Ok(Form::InTransaction)
        );

        let must_take = "`migrate` in the tenant migration `create_notes` must take \
                         `&mut Transaction<'_>` or `&Connection`";
        for other in [
            "pub async fn migrate() {}",
            "pub async fn migrate(tx: &Transaction<'_>) {}",
            "pub async fn migrate(tx: Transaction<'_>) {}",
            "pub async fn migrate(db: &mut Connection) {}",
            "pub async fn migrate(db: &Pool) {}",
            "pub async fn migrate(db: &[Connection]) {}",
            "pub async fn migrate(db: &Connection, tx: &mut Transaction<'_>) {}",
            "pub async fn migrate(tx: &mut Transaction<'_>, db: &Connection) {}",
        ] {
            assert_eq!(form_of(other).unwrap_err(), must_take, "{other}");
        }
    }

    #[test]
    fn a_tenant_migration_without_migrate_names_what_it_needs() {
        let no_migrate = "the tenant migration `create_notes` has no top-level `pub async fn \
                          migrate`";
        assert_eq!(form_of("").unwrap_err(), no_migrate);
        assert_eq!(form_of("fn other() {}").unwrap_err(), no_migrate);
        assert_eq!(
            form_of("macro_rules! tables { () => {}; }").unwrap_err(),
            no_migrate
        );
        assert_eq!(
            form_of("mod inner { pub async fn migrate(tx: &mut Transaction<'_>) {} }").unwrap_err(),
            no_migrate
        );
    }

    #[test]
    fn a_tenant_migration_with_up_or_down_names_the_rename() {
        let forward = |fix: &str| {
            format!("migrations only run forward, so {fix} in the tenant migration `create_notes`")
        };
        assert_eq!(
            form_of("async fn up() {} async fn down() {} async fn migrate(db: &Connection) {}")
                .unwrap_err(),
            forward("rename `up` to `migrate` and delete `down`")
        );
        assert_eq!(
            form_of("async fn up() {}").unwrap_err(),
            forward("rename `up` to `migrate`")
        );
        assert_eq!(
            form_of("async fn down() {} async fn migrate(db: &Connection) {}").unwrap_err(),
            forward("delete `down`")
        );
    }
}
