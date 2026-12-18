//! The oracle's models. The central database has four tenant tables with tenant keys, and a join
//! table with no tenant column. Each tenant's database has two tables.
//!
//! The name of each table starts with `oracle_`, apart from the tables of the other tests.

use laravel::model::{
    BelongsTo, BelongsToMany, HasMany, MorphMany, MorphTo, MorphType, model, morph,
};
use redhaven_tenantry::{TenantKey, TenantModel};

/// A tenant's ticket.
#[redhaven_tenantry::tenant_model]
#[model(connection = "central", table = "oracle_tickets")]
pub struct Ticket {
    pub id: TenantKey,
    pub tenant_id: String,
    pub subject: String,
    pub body: String,

    #[has_many(filter = Reply::scope())]
    pub replies: HasMany<Reply>,
    #[belongs_to_many(
        table = "oracle_label_ticket",
        foreign_join_key = "ticket_id",
        related_join_key = "label_id",
        filter = Label::scope()
    )]
    pub labels: BelongsToMany<Label>,
    #[morph_many(Note::notable, filter = Note::scope())]
    pub notes: MorphMany<Note>,
}

/// A reply to a ticket of its own tenant.
#[redhaven_tenantry::tenant_model]
#[model(connection = "central", table = "oracle_replies")]
pub struct Reply {
    pub id: TenantKey,
    pub tenant_id: String,
    pub ticket_id: TenantKey,
    pub body: String,

    #[belongs_to(filter = Ticket::scope())]
    pub ticket: BelongsTo<Ticket>,
}

/// A label of tickets: a tenant model on each side of a `belongs_to_many`.
#[redhaven_tenantry::tenant_model]
#[model(connection = "central", table = "oracle_labels")]
pub struct Label {
    pub id: TenantKey,
    pub tenant_id: String,
    pub name: String,

    #[belongs_to_many(
        table = "oracle_label_ticket",
        foreign_join_key = "label_id",
        related_join_key = "ticket_id",
        filter = Ticket::scope()
    )]
    pub tickets: BelongsToMany<Ticket>,
    #[morph_many(Note::notable, filter = Note::scope())]
    pub notes: MorphMany<Note>,
}

/// What a note is about.
#[morph]
pub enum Notable {
    Ticket(Ticket),
    Label(Label),
}

/// A note on a ticket or a label: a tenant model with a `morph_to`.
#[redhaven_tenantry::tenant_model]
#[model(connection = "central", table = "oracle_notes")]
pub struct Note {
    pub id: TenantKey,
    pub tenant_id: String,
    pub notable_type: MorphType<Notable>,
    pub notable_id: TenantKey,
    pub body: String,

    #[morph_to]
    pub notable: MorphTo<Notable>,
}

/// A member, in a tenant's database.
#[model(table = "oracle_members")]
pub struct Member {
    pub id: i64,
    pub name: String,

    #[has_many]
    pub documents: HasMany<Document>,
}

/// A member's document, in a tenant's database.
#[model(table = "oracle_documents")]
pub struct Document {
    pub id: i64,
    pub member_id: i64,
    pub title: String,

    #[belongs_to]
    pub member: BelongsTo<Member>,
}
