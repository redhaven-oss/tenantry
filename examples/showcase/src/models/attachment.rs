use laravel::model::{BelongsTo, model};
use laravel::time::Timestamp;

use crate::models::{Project, User};

/// A file of a project. Its `path` is under the tenant's directory, `tenants/<id>/`.
#[model]
pub struct Attachment {
    pub id: i64,
    pub project_id: i64,
    pub user_id: i64,
    pub name: String,
    pub path: String,
    pub size: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub project: BelongsTo<Project>,
    #[belongs_to]
    pub user: BelongsTo<User>,
}
