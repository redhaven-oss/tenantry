//! The random work on the tenant tables and in the tenants' databases, through the framework's
//! models, queries, relationships, and route model binding. Each step is one [`Op`] of one tenant.
//!
//! A condition on the tenant column with a bound value isn't here: the guard can't read it, a
//! framework limit that the README names. A tenant key is text in the SQL, so its conditions are.

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};

#[expect(
    clippy::disallowed_types,
    reason = "the oracle sends the raw SQL of its grammar, with no value from outside the test"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::{self, IntoCondition, Values};
use laravel::model::{create, row, update};
use laravel::prelude::*;
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantKey, TenantModel, central, run};

use super::known::Finding;
use super::models::{Document, Label, Member, Note, Reply, Ticket};
use super::rng::Choices;
use super::seed::{TENANTS, World, id};
use super::sql::{Dialect, Sql};

/// A key of a tenant's row, or a new key of a tenant, that a step names.
#[derive(Clone, Debug)]
pub struct Key {
    pub key: String,
}

impl Key {
    fn of(&self) -> TenantKey {
        self.key
            .parse()
            .expect("the oracle names valid tenant keys")
    }
}

impl fmt::Display for Key {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "\"{}\"", self.key)
    }
}

/// Where a step builds its query, before it runs the query in its tenant.
#[derive(Clone, Debug)]
pub enum Origin {
    /// In the same `run`.
    Here,
    /// Outside each tenant, before `run`.
    Before,
    Central,
    /// In `run` of this tenant.
    Tenant(String),
}

impl fmt::Display for Origin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Here => formatter.write_str("in the step's `run`"),
            Self::Before => formatter.write_str("before `run`"),
            Self::Central => formatter.write_str("in `central`"),
            Self::Tenant(tenant) => write!(formatter, "in `run({tenant})`"),
        }
    }
}

/// A query that a step builds at its [`Origin`], then runs in its tenant.
#[derive(Clone, Copy, Debug)]
pub enum Built {
    Ours,
    Scoped,
    /// The replies of the tenant's first ticket, through the relationship.
    Replies,
    /// The tickets of the tenant's first label, through the `belongs_to_many`.
    LabelTickets,
    /// The notes of the tenant's first ticket, through the `morph_many`.
    Notes,
    /// The members of the tenant's database.
    Members,
}

/// One step of the random work.
#[derive(Clone, Debug)]
pub enum Op {
    Ours,
    Query,
    Scoped,
    Find(Key),
    QueryFind(Key),
    FilterKey(Key),
    FindMany(Key, Key),
    OrScope(Key),
    NotScope,
    Count,
    Pluck,
    Exists,
    Union(Key),
    WithReplies,
    WithCount,
    Has,
    ReplyTicket,
    NoteNotable,
    Replies(Key),
    LabelTickets(Key),
    TicketLabels(Key),
    TicketNotes(Key),
    Built(Built, Origin),
    Create,
    CreateReply(Key),
    Insert { tenant: String, key: Key },
    Upsert(Key),
    UpdateOurs,
    UpdateKey(Key),
    UpdateOursKey(Key),
    MoveRows(String),
    DeleteKey(Key),
    DeleteOursKey(Key),
    InsertUsing,
    ModelUpdate(Key),
    ModelMove(Key, String),
    ModelUpdateValues(Key),
    ModelFresh(Key),
    ModelDelete(Key),
    Attach(Key, Key),
    Sync(Key, Vec<Key>),
    Detach(Key, Key),
    CreateNote(Key),
    NoteOnTicket(Key),
    Spawn,
    Show(Key),
    ShowReplies(Key),
    Touch(Key),
    LabelTicketsRoute(Key),
    Sql(Sql),
    Members,
    CreateMember,
    UpdateMembers,
    DeleteDocument(i64),
    MemberUpdate(String, i64),
    MemberDocuments(String, i64),
    MemberDelete(String, i64),
}

/// Picks a key of `keys`: of `me`, of another tenant, or a new key of either.
fn key(
    choices: &mut Choices,
    keys: &std::collections::BTreeMap<String, Vec<String>>,
    me: &str,
) -> Key {
    let tenants: Vec<&str> = std::iter::once(me)
        .chain(TENANTS.into_iter().filter(|tenant| *tenant != me))
        .collect();
    let tenant = *choices.pick(&tenants);
    let existing = keys.get(tenant).map_or_default(Vec::as_slice);
    let key = if existing.is_empty() || choices.chance(10) {
        TenantKey::of(id(tenant)).to_string()
    } else {
        choices.pick(existing).clone()
    };

    Key { key }
}

/// Picks a key of `me` in `keys`, or a new key of `me`.
fn own(
    choices: &mut Choices,
    keys: &std::collections::BTreeMap<String, Vec<String>>,
    me: &str,
) -> Key {
    let existing = keys.get(me).map_or_default(Vec::as_slice);
    let key = if existing.is_empty() {
        TenantKey::of(id(me)).to_string()
    } else {
        choices.pick(existing).clone()
    };

    Key { key }
}

fn other(choices: &mut Choices, me: &str) -> String {
    let others: Vec<&str> = TENANTS.into_iter().filter(|tenant| *tenant != me).collect();
    (*choices.pick(&others)).to_owned()
}

/// A member of `me`, or with `others` of another tenant too.
fn member(choices: &mut Choices, world: &World, me: &str, others: bool) -> (String, i64) {
    let tenant = if others && choices.chance(50) {
        other(choices, me)
    } else {
        me.to_owned()
    };
    let ids = world.members.get(&tenant).map_or_default(Vec::as_slice);
    let member = if ids.is_empty() {
        1
    } else {
        *choices.pick(ids)
    };
    (tenant, member)
}

/// The next step of `me`.
#[expect(clippy::too_many_lines, reason = "one arm for each kind of step")]
pub fn op(choices: &mut Choices, world: &World, dialect: &Dialect, me: &str) -> Op {
    let tickets = &world.tickets;
    let replies = &world.replies;
    let labels = &world.labels;
    let join = |choices: &mut Choices, keys| {
        if Finding::JoinTable.is_open() {
            own(choices, keys, me)
        } else {
            key(choices, keys, me)
        }
    };
    match choices.below(58) {
        0 => Op::Ours,
        1 => Op::Query,
        2 => Op::Scoped,
        3 => Op::Find(key(choices, tickets, me)),
        4 => Op::QueryFind(key(choices, tickets, me)),
        5 => Op::FilterKey(key(choices, tickets, me)),
        6 => Op::FindMany(key(choices, tickets, me), key(choices, tickets, me)),
        7 => Op::OrScope(key(choices, tickets, me)),
        8 => Op::NotScope,
        9 => Op::Count,
        10 => Op::Pluck,
        11 => Op::Exists,
        12 => Op::Union(key(choices, tickets, me)),
        13 => Op::WithReplies,
        14 => Op::WithCount,
        15 => Op::Has,
        16 => Op::ReplyTicket,
        17 => Op::NoteNotable,
        18 => Op::Replies(key(choices, tickets, me)),
        19 => Op::LabelTickets(key(choices, labels, me)),
        20 => Op::TicketLabels(key(choices, tickets, me)),
        21 => Op::TicketNotes(key(choices, tickets, me)),
        22 => {
            let built = *choices.pick(&[
                Built::Ours,
                Built::Scoped,
                Built::Replies,
                Built::LabelTickets,
                Built::Notes,
                Built::Members,
            ]);
            let origin = match choices.below(4) {
                0 => Origin::Here,
                1 => Origin::Before,
                2 => Origin::Central,
                _ => Origin::Tenant(other(choices, me)),
            };
            Op::Built(built, origin)
        }
        23 => Op::Create,
        24 => Op::CreateReply(key(choices, tickets, me)),
        25 => {
            let tenant = if choices.chance(50) {
                other(choices, me)
            } else {
                me.to_owned()
            };
            Op::Insert {
                tenant,
                key: key(choices, tickets, me),
            }
        }
        26 => Op::Upsert(key(choices, tickets, me)),
        27 => Op::UpdateOurs,
        28 => Op::UpdateKey(key(choices, tickets, me)),
        29 => Op::UpdateOursKey(key(choices, tickets, me)),
        30 => Op::MoveRows(other(choices, me)),
        31 => Op::DeleteKey(key(choices, replies, me)),
        32 => Op::DeleteOursKey(key(choices, replies, me)),
        33 => Op::InsertUsing,
        34 => Op::ModelUpdate(key(choices, tickets, me)),
        35 => Op::ModelMove(key(choices, tickets, me), other(choices, me)),
        36 => Op::ModelUpdateValues(key(choices, tickets, me)),
        37 => Op::ModelFresh(key(choices, tickets, me)),
        38 => Op::ModelDelete(key(choices, replies, me)),
        39 => Op::Attach(join(choices, labels), join(choices, tickets)),
        40 => {
            let label = join(choices, labels);
            let synced = (0..choices.below(3))
                .map(|_| join(choices, tickets))
                .collect();
            Op::Sync(label, synced)
        }
        41 => Op::Detach(join(choices, labels), key(choices, tickets, me)),
        42 => Op::CreateNote(key(choices, tickets, me)),
        43 => Op::NoteOnTicket(key(choices, tickets, me)),
        44 => Op::Spawn,
        45 => Op::Show(key(choices, tickets, me)),
        46 => Op::ShowReplies(key(choices, tickets, me)),
        47 => Op::Touch(key(choices, tickets, me)),
        48 => Op::LabelTicketsRoute(key(choices, labels, me)),
        49..=52 => Op::Sql(Sql::generate(choices, world, dialect, me)),
        53 => Op::Members,
        54 => Op::CreateMember,
        55 => Op::UpdateMembers,
        56 => {
            let (_, member) = member(choices, world, me, false);
            Op::DeleteDocument(member)
        }
        _ => {
            let others = !Finding::ModelOfAnotherTenant.is_open();
            let (tenant, member) = member(choices, world, me, others);
            match choices.below(3) {
                0 => Op::MemberUpdate(tenant, member),
                1 => Op::MemberDocuments(tenant, member),
                _ => Op::MemberDelete(tenant, member),
            }
        }
    }
}

impl fmt::Display for Op {
    #[expect(clippy::too_many_lines, reason = "one arm for each kind of step")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let central_model = |key: &Key, model: &str| {
            format!("central(|| {model}::query().find({key})), then in the step")
        };
        match self {
            Self::Ours => write!(formatter, "Ticket::ours().get()"),
            Self::Query => write!(formatter, "Ticket::query().get()"),
            Self::Scoped => write!(formatter, "Ticket::query().filter(Ticket::scope()).get()"),
            Self::Find(key) => write!(formatter, "Ticket::ours().find({key})"),
            Self::QueryFind(key) => write!(formatter, "Ticket::query().find({key})"),
            Self::FilterKey(key) => write!(
                formatter,
                "Ticket::query().filter(Ticket::id.eq({key})).get()"
            ),
            Self::FindMany(a, b) => write!(formatter, "Ticket::ours().find_many([{a}, {b}])"),
            Self::OrScope(key) => {
                write!(
                    formatter,
                    "Ticket::query().filter(Ticket::scope().into_condition().unwrap() | Ticket::id.eq({key})).get()"
                )
            }
            Self::NotScope => write!(
                formatter,
                "Ticket::query().filter(!Ticket::scope().into_condition().unwrap()).get()"
            ),
            Self::Count => write!(formatter, "Ticket::ours().count()"),
            Self::Pluck => write!(formatter, "Ticket::ours().pluck(Ticket::subject)"),
            Self::Exists => write!(formatter, "Ticket::ours().exists()"),
            Self::Union(key) => write!(
                formatter,
                "db::union([Ticket::ours(), Ticket::query().filter(Ticket::id.eq({key}))]).get()"
            ),
            Self::WithReplies => write!(formatter, "Ticket::ours().with(Ticket::replies).get()"),
            Self::WithCount => write!(
                formatter,
                "Ticket::ours().with_count(Ticket::replies).get()"
            ),
            Self::Has => write!(formatter, "Ticket::ours().has(Ticket::replies).get()"),
            Self::ReplyTicket => write!(formatter, "Reply::ours().with(Reply::ticket).get()"),
            Self::NoteNotable => write!(formatter, "Note::ours().with(Note::notable).get()"),
            Self::Replies(key) => write!(
                formatter,
                "{}: ticket.replies().get()",
                central_model(key, "Ticket")
            ),
            Self::LabelTickets(key) => write!(
                formatter,
                "{}: label.tickets().get()",
                central_model(key, "Label")
            ),
            Self::TicketLabels(key) => write!(
                formatter,
                "{}: ticket.labels().get()",
                central_model(key, "Ticket")
            ),
            Self::TicketNotes(key) => write!(
                formatter,
                "{}: ticket.notes().get()",
                central_model(key, "Ticket")
            ),
            Self::Built(built, origin) => {
                write!(formatter, "{built:?}, built {origin}, then run in the step")
            }
            Self::Create => write!(formatter, "create!(Ticket {{ subject, body }})"),
            Self::CreateReply(key) => {
                write!(formatter, "create!(Reply {{ ticket_id: {key}, body }})")
            }
            Self::Insert { tenant, key } => write!(
                formatter,
                "Ticket::insert([row!(Ticket {{ id: {key}, tenant_id: \"{tenant}\", subject, body }})])"
            ),
            Self::Upsert(key) => write!(
                formatter,
                "Ticket::upsert([row!(Ticket {{ id: {key}, tenant_id: me, .. }})], [Ticket::id], [Ticket::subject])"
            ),
            Self::UpdateOurs => write!(formatter, "Ticket::ours().update().body(mark)"),
            Self::UpdateKey(key) => {
                write!(
                    formatter,
                    "Ticket::query().filter(Ticket::id.eq({key})).update().body(mark)"
                )
            }
            Self::UpdateOursKey(key) => {
                write!(
                    formatter,
                    "Ticket::ours().filter(Ticket::id.eq({key})).update().body(mark)"
                )
            }
            Self::MoveRows(tenant) => {
                write!(formatter, "Ticket::ours().update().tenant_id(\"{tenant}\")")
            }
            Self::DeleteKey(key) => write!(
                formatter,
                "Reply::query().filter(Reply::id.eq({key})).delete()"
            ),
            Self::DeleteOursKey(key) => write!(
                formatter,
                "Reply::ours().filter(Reply::id.eq({key})).delete()"
            ),
            Self::InsertUsing => write!(
                formatter,
                "table(\"oracle_labels\").insert_using([id, tenant_id, name], table(\"oracle_tickets\").select([id, tenant_id, subject]).filter(scope(col(\"tenant_id\"))))"
            ),
            Self::ModelUpdate(key) => write!(
                formatter,
                "{}: update!(ticket {{ body: mark }})",
                central_model(key, "Ticket")
            ),
            Self::ModelMove(key, tenant) => write!(
                formatter,
                "{}: update!(ticket {{ tenant_id: \"{tenant}\" }})",
                central_model(key, "Ticket")
            ),
            Self::ModelUpdateValues(key) => write!(
                formatter,
                "{}: ticket.update_values(values! {{ body: mark }})",
                central_model(key, "Ticket")
            ),
            Self::ModelFresh(key) => write!(
                formatter,
                "{}: ticket.fresh()",
                central_model(key, "Ticket")
            ),
            Self::ModelDelete(key) => {
                write!(formatter, "{}: reply.delete()", central_model(key, "Reply"))
            }
            Self::Attach(label, ticket) => write!(
                formatter,
                "{}: label.tickets().attach({ticket})",
                central_model(label, "Label")
            ),
            Self::Sync(label, tickets) => {
                let tickets: Vec<String> = tickets.iter().map(ToString::to_string).collect();
                write!(
                    formatter,
                    "{}: label.tickets().sync([{}])",
                    central_model(label, "Label"),
                    tickets.join(", ")
                )
            }
            Self::Detach(label, ticket) => write!(
                formatter,
                "{}: label.tickets().detach({ticket})",
                central_model(label, "Label")
            ),
            Self::CreateNote(key) => write!(
                formatter,
                "{}: create!(Note {{ notable: &ticket, body }})",
                central_model(key, "Ticket")
            ),
            Self::NoteOnTicket(key) => write!(
                formatter,
                "{}: create!(ticket.notes() {{ body }})",
                central_model(key, "Ticket")
            ),
            Self::Spawn => write!(formatter, "redhaven_tenantry::spawn(Ticket::ours().get())"),
            Self::Show(key) => write!(formatter, "GET /oracle/tickets/{}", key.key),
            Self::ShowReplies(key) => write!(formatter, "GET /oracle/tickets/{}/replies", key.key),
            Self::Touch(key) => write!(formatter, "GET /oracle/tickets/{}/touch", key.key),
            Self::LabelTicketsRoute(key) => {
                write!(formatter, "GET /oracle/labels/{}/tickets", key.key)
            }
            Self::Sql(sql) => write!(formatter, "raw SQL: {sql}"),
            Self::Members => write!(formatter, "Member::query().get()"),
            Self::CreateMember => write!(formatter, "create!(Member {{ name }})"),
            Self::UpdateMembers => write!(formatter, "Member::query().update().name(mark)"),
            Self::DeleteDocument(id) => {
                write!(
                    formatter,
                    "Document::query().filter(Document::member_id.eq({id})).delete()"
                )
            }
            Self::MemberUpdate(tenant, member) => write!(
                formatter,
                "run({tenant}, || Member::query().find({member})), then in the step: update!(member {{ name: mark }})"
            ),
            Self::MemberDocuments(tenant, member) => write!(
                formatter,
                "run({tenant}, || Member::query().find({member})), then in the step: member.documents().get()"
            ),
            Self::MemberDelete(tenant, member) => write!(
                formatter,
                "run({tenant}, || Member::query().find({member})), then in the step: member.delete()"
            ),
        }
    }
}

/// The values of the oracle's models, which name their tenants.
pub trait Texts {
    fn texts(&self) -> Vec<String>;
}

impl Texts for Ticket {
    fn texts(&self) -> Vec<String> {
        vec![
            self.id.to_string(),
            self.tenant_id.clone(),
            self.subject.clone(),
            self.body.clone(),
        ]
    }
}

impl Texts for Reply {
    fn texts(&self) -> Vec<String> {
        vec![
            self.id.to_string(),
            self.tenant_id.clone(),
            self.ticket_id.to_string(),
            self.body.clone(),
        ]
    }
}

impl Texts for Label {
    fn texts(&self) -> Vec<String> {
        vec![
            self.id.to_string(),
            self.tenant_id.clone(),
            self.name.clone(),
        ]
    }
}

impl Texts for Note {
    fn texts(&self) -> Vec<String> {
        vec![
            self.id.to_string(),
            self.tenant_id.clone(),
            self.notable_id.to_string(),
            self.body.clone(),
        ]
    }
}

impl Texts for Member {
    fn texts(&self) -> Vec<String> {
        vec![self.name.clone()]
    }
}

impl Texts for Document {
    fn texts(&self) -> Vec<String> {
        vec![self.title.clone()]
    }
}

fn all<T: Texts>(models: &[T]) -> Vec<String> {
    models.iter().flat_map(Texts::texts).collect()
}

/// A new mark of the current tenant, for a value that a step writes. Each is new, so a write of
/// it changes the row again.
fn mark(kind: &str) -> laravel::Result<String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let tenant: String = redhaven_tenantry::id()?;
    Ok(format!(
        "{tenant}|{kind}|w{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

async fn ticket_of(key: &Key) -> laravel::Result<Ticket> {
    let key = key.of();
    central(|| Ticket::query().find_or_fail(key)).await
}

async fn label_of(key: &Key) -> laravel::Result<Label> {
    let key = key.of();
    central(|| Label::query().find_or_fail(key)).await
}

async fn reply_of(key: &Key) -> laravel::Result<Reply> {
    let key = key.of();
    central(|| Reply::query().find_or_fail(key)).await
}

async fn member_of(tenant: &str, member: i64) -> laravel::Result<Member> {
    run(id(tenant), || Member::query().find_or_fail(member)).await
}

/// The query of `built`, in the tenant or the context of the call.
async fn build(built: Built) -> laravel::Result<Box<dyn Run>> {
    Ok(match built {
        Built::Ours => Box::new(Ticket::ours()),
        Built::Scoped => Box::new(Ticket::query().filter(Ticket::scope())),
        Built::Replies => {
            let ticket = first_ticket().await?;
            Box::new(ticket.replies())
        }
        Built::LabelTickets => {
            let label = first_label().await?;
            Box::new(label.tickets().query())
        }
        Built::Notes => {
            let ticket = first_ticket().await?;
            Box::new(ticket.notes())
        }
        Built::Members => Box::new(Member::query()),
    })
}

/// The first ticket of the current tenant, or of any tenant outside each.
async fn first_ticket() -> laravel::Result<Ticket> {
    if redhaven_tenantry::id::<String>().is_ok() {
        Ticket::ours().first_or_fail().await
    } else {
        central(|| Ticket::query().first_or_fail()).await
    }
}

/// The first label of the current tenant, or of any tenant outside each.
async fn first_label() -> laravel::Result<Label> {
    if redhaven_tenantry::id::<String>().is_ok() {
        Label::ours().first_or_fail().await
    } else {
        central(|| Label::query().first_or_fail()).await
    }
}

type Pending = std::pin::Pin<Box<dyn Future<Output = laravel::Result<Vec<String>>> + Send>>;

/// A query that a step runs later.
pub trait Run: Send {
    fn texts(&self) -> Pending;
}

impl<M: Texts + laravel::model::Model + Send + 'static> Run for db::Builder<M> {
    fn texts(&self) -> Pending {
        let get = self.get();
        Box::pin(async move { Ok(all(&get.await?)) })
    }
}

impl Op {
    /// Runs the step as `me`, and returns the values that it read.
    #[expect(clippy::too_many_lines, reason = "one arm for each kind of step")]
    pub async fn execute(&self, me: &str, app: &Application) -> laravel::Result<Vec<String>> {
        match self {
            Self::Show(key) => return get(app, me, &format!("/oracle/tickets/{}", key.key)).await,
            Self::ShowReplies(key) => {
                return get(app, me, &format!("/oracle/tickets/{}/replies", key.key)).await;
            }
            Self::Touch(key) => {
                return get(app, me, &format!("/oracle/tickets/{}/touch", key.key)).await;
            }
            Self::LabelTicketsRoute(key) => {
                return get(app, me, &format!("/oracle/labels/{}/tickets", key.key)).await;
            }
            Self::Built(built, origin) => {
                let query = match origin {
                    Origin::Here => {
                        return run(id(me), async || build(*built).await?.texts().await).await;
                    }
                    Origin::Before => build(*built).await?,
                    Origin::Central => central(|| build(*built)).await?,
                    Origin::Tenant(other) => run(id(other), || build(*built)).await?,
                };
                return run(id(me), || query.texts()).await;
            }
            Self::Replies(key) | Self::TicketLabels(key) | Self::TicketNotes(key) => {
                let ticket = ticket_of(key).await?;
                return run(id(me), async || match self {
                    Self::Replies(_) => Ok(all(&ticket.replies().get().await?)),
                    Self::TicketLabels(_) => Ok(all(&ticket.labels().get().await?)),
                    _ => Ok(all(&ticket.notes().get().await?)),
                })
                .await;
            }
            Self::LabelTickets(key) => {
                let label = label_of(key).await?;
                return run(id(me), async || Ok(all(&label.tickets().get().await?))).await;
            }
            Self::ModelUpdate(key)
            | Self::ModelMove(key, _)
            | Self::ModelUpdateValues(key)
            | Self::ModelFresh(key) => {
                let mut ticket = ticket_of(key).await?;
                return run(id(me), async || {
                    match self {
                        Self::ModelUpdate(_) => {
                            let body = mark("model")?;
                            update!(ticket { body: body }).await?;
                        }
                        Self::ModelMove(_, tenant) => {
                            update!(ticket {
                                tenant_id: tenant.clone()
                            })
                            .await?;
                        }
                        Self::ModelUpdateValues(_) => {
                            ticket
                                .update_values(Values::new().set("body", mark("values")?))
                                .await?;
                        }
                        _ => {
                            return Ok(ticket
                                .fresh()
                                .await?
                                .map_or_default(|ticket| ticket.texts()));
                        }
                    }
                    Ok(Vec::new())
                })
                .await;
            }
            Self::ModelDelete(key) => {
                let reply = reply_of(key).await?;
                return run(id(me), async || reply.delete().await.map(|()| Vec::new())).await;
            }
            Self::Attach(label, ticket) | Self::Detach(label, ticket) => {
                let label = label_of(label).await?;
                let ticket = ticket.of();
                return run(id(me), async || {
                    match self {
                        Self::Attach(..) => label.tickets().attach(ticket).await?,
                        _ => {
                            label.tickets().detach(ticket).await?;
                        }
                    }
                    Ok(Vec::new())
                })
                .await;
            }
            Self::Sync(label, tickets) => {
                let label = label_of(label).await?;
                let tickets: Vec<TenantKey> = tickets.iter().map(Key::of).collect();
                return run(id(me), async || {
                    label.tickets().sync(tickets).await.map(|_| Vec::new())
                })
                .await;
            }
            Self::CreateNote(key) | Self::NoteOnTicket(key) => {
                let ticket = ticket_of(key).await?;
                return run(id(me), async || {
                    let body = mark("note")?;
                    let note = match self {
                        Self::CreateNote(_) => {
                            create!(Note {
                                notable: &ticket,
                                body: body
                            })
                            .await?
                        }
                        _ => create!(ticket.notes() { body: body }).await?,
                    };
                    Ok(note.texts())
                })
                .await;
            }
            Self::MemberUpdate(tenant, member)
            | Self::MemberDocuments(tenant, member)
            | Self::MemberDelete(tenant, member) => {
                let mut member = member_of(tenant, *member).await?;
                return run(id(me), async || match self {
                    Self::MemberUpdate(..) => {
                        let name = mark("member")?;
                        update!(member { name: name }).await?;
                        Ok(Vec::new())
                    }
                    Self::MemberDocuments(..) => Ok(all(&member.documents().get().await?)),
                    _ => member.delete().await.map(|()| Vec::new()),
                })
                .await;
            }
            Self::Sql(sql) => {
                let text = sql.text.clone();
                return run(id(me), async || {
                    let rows = sql
                        .connection()?
                        .query(AssertSqlSafe(text))
                        .select()
                        .await?;
                    Ok(super::check::texts(&rows))
                })
                .await;
            }
            _ => {}
        }

        run(id(me), async || self.in_tenant(me).await).await
    }

    /// The steps that run their query in the tenant, as it builds it.
    #[expect(clippy::too_many_lines, reason = "one arm for each kind of step")]
    async fn in_tenant(&self, me: &str) -> laravel::Result<Vec<String>> {
        Ok(match self {
            Self::Ours => all(&Ticket::ours().get().await?),
            Self::Query => all(&Ticket::query().get().await?),
            Self::Scoped => all(&Ticket::query().filter(Ticket::scope()).get().await?),
            Self::Find(key) => Ticket::ours()
                .find(key.of())
                .await?
                .map_or_default(|ticket| ticket.texts()),
            Self::QueryFind(key) => Ticket::query()
                .find(key.of())
                .await?
                .map_or_default(|ticket| ticket.texts()),
            Self::FilterKey(key) => all(&Ticket::query()
                .filter(Ticket::id.eq(key.of()))
                .get()
                .await?),
            Self::FindMany(a, b) => all(&Ticket::ours().find_many([a.of(), b.of()]).await?),
            Self::OrScope(key) => all(&Ticket::query()
                .filter(scope_condition() | Ticket::id.eq(key.of()))
                .get()
                .await?),
            Self::NotScope => all(&Ticket::query().filter(!scope_condition()).get().await?),
            Self::Count => {
                Ticket::ours().count().await?;
                Vec::new()
            }
            Self::Pluck => Ticket::ours().pluck(Ticket::subject).await?,
            Self::Exists => {
                Ticket::ours().exists().await?;
                Vec::new()
            }
            Self::Union(key) => all(&db::union([
                Ticket::ours(),
                Ticket::query().filter(Ticket::id.eq(key.of())),
            ])
            .get()
            .await?),
            Self::WithReplies => Ticket::ours()
                .with(Ticket::replies)
                .get()
                .await?
                .iter()
                .flat_map(|ticket| ticket.texts().into_iter().chain(all(&ticket.replies)))
                .collect(),
            Self::WithCount => all(&Ticket::ours().with_count(Ticket::replies).get().await?),
            Self::Has => all(&Ticket::ours().has(Ticket::replies).get().await?),
            Self::ReplyTicket => Reply::ours()
                .with(Reply::ticket)
                .get()
                .await?
                .iter()
                .flat_map(|reply| reply.texts().into_iter().chain(reply.ticket.texts()))
                .collect(),
            Self::NoteNotable => {
                let notes = Note::ours().with(Note::notable).get().await?;
                notes
                    .iter()
                    .flat_map(|note| {
                        let notable = match &*note.notable {
                            super::models::Notable::Ticket(ticket) => ticket.texts(),
                            super::models::Notable::Label(label) => label.texts(),
                        };
                        note.texts().into_iter().chain(notable)
                    })
                    .collect()
            }
            Self::Create => {
                let mark = mark("ticket")?;
                create!(Ticket {
                    subject: mark.clone(),
                    body: mark,
                })
                .await?
                .texts()
            }
            Self::CreateReply(key) => create!(Reply {
                ticket_id: key.of(),
                body: mark("reply")?,
            })
            .await?
            .texts(),
            Self::Insert { tenant, key } => {
                let mark = mark("insert")?;
                Ticket::insert([row!(Ticket {
                    id: key.of(),
                    tenant_id: tenant.clone(),
                    subject: mark.clone(),
                    body: mark,
                })])
                .await?;
                Vec::new()
            }
            Self::Upsert(key) => {
                let mark = mark("upsert")?;
                let row = row!(Ticket {
                    id: key.of(),
                    tenant_id: me.to_owned(),
                    subject: mark.clone(),
                    body: mark,
                });
                Ticket::upsert([row], [Ticket::id], [Ticket::subject]).await?;
                Vec::new()
            }
            Self::UpdateOurs => {
                Ticket::ours().update().body(mark("update")?).await?;
                Vec::new()
            }
            Self::UpdateKey(key) => {
                Ticket::query()
                    .filter(Ticket::id.eq(key.of()))
                    .update()
                    .body(mark("update")?)
                    .await?;
                Vec::new()
            }
            Self::UpdateOursKey(key) => {
                Ticket::ours()
                    .filter(Ticket::id.eq(key.of()))
                    .update()
                    .body(mark("update")?)
                    .await?;
                Vec::new()
            }
            Self::MoveRows(tenant) => {
                Ticket::ours().update().tenant_id(tenant.clone()).await?;
                Vec::new()
            }
            Self::DeleteKey(key) => {
                Reply::query()
                    .filter(Reply::id.eq(key.of()))
                    .delete()
                    .await?;
                Vec::new()
            }
            Self::DeleteOursKey(key) => {
                Reply::ours()
                    .filter(Reply::id.eq(key.of()))
                    .delete()
                    .await?;
                Vec::new()
            }
            Self::InsertUsing => {
                let central = db::connection("central")?;
                let tickets = central
                    .table("oracle_tickets")
                    .select(["id", "tenant_id", "subject"])
                    .filter(redhaven_tenantry::scope(db::col("tenant_id")));
                central
                    .table("oracle_labels")
                    .insert_using(["id", "tenant_id", "name"], tickets)
                    .await?;
                Vec::new()
            }
            Self::Spawn => redhaven_tenantry::spawn(async { Ticket::ours().get().await })
                .await
                .map_err(|error| laravel::Error::msg(error.to_string()))?
                .map(|tickets| all(&tickets))?,
            Self::Members => all(&Member::query().get().await?),
            Self::CreateMember => create!(Member {
                name: mark("member")?
            })
            .await?
            .texts(),
            Self::UpdateMembers => {
                Member::query().update().name(mark("member")?).await?;
                Vec::new()
            }
            Self::DeleteDocument(member) => {
                Document::query()
                    .filter(Document::member_id.eq(*member))
                    .delete()
                    .await?;
                Vec::new()
            }
            _ => unreachable!("`execute` runs the other steps"),
        })
    }
}

/// The tenant's condition of a ticket, out of the type that allows `&` alone, as an app can take it.
fn scope_condition() -> db::Condition {
    Ticket::scope()
        .into_condition()
        .expect("the tenant's condition is a condition")
}

/// The words of the response to a `GET` of `path` as `me`, when it succeeds.
async fn get(app: &Application, me: &str, path: &str) -> laravel::Result<Vec<String>> {
    let response = app.get(path).header("X-Tenant", me).await;
    let text = response.text();
    if !response.status().is_success() {
        return Err(laravel::Error::msg(format!(
            "{}: {text}",
            response.status()
        )));
    }
    Ok(text.split_whitespace().map(str::to_owned).collect())
}

/// The routes of the oracle: each binds a tenant model with `Ours`, and writes the values that it
/// read.
pub fn routes(route: &mut Router) {
    route.get("/oracle/tickets/{ticket}", show);
    route.get("/oracle/tickets/{ticket}/replies", replies);
    route.get("/oracle/tickets/{ticket}/touch", touch);
    route.get("/oracle/labels/{label}/tickets", label_tickets);
}

async fn show(ticket: redhaven_tenantry::Ours<Ticket>) -> String {
    ticket.texts().join(" ")
}

async fn replies(ticket: redhaven_tenantry::Ours<Ticket>) -> laravel::Result<String> {
    Ok(all(&ticket.replies().get().await?).join(" "))
}

async fn touch(ticket: redhaven_tenantry::Ours<Ticket>) -> laravel::Result<String> {
    let mut ticket = ticket.into_inner();
    let body = mark("touch")?;
    update!(ticket { body: body }).await?;
    Ok(ticket.texts().join(" "))
}

async fn label_tickets(label: redhaven_tenantry::Ours<Label>) -> laravel::Result<String> {
    Ok(all(&label.tickets().get().await?).join(" "))
}
