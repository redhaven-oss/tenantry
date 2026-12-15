use laravel::model::{BelongsTo, MorphTo, MorphType, model, morph};
use laravel::time::Timestamp;

use crate::models::{Project, Task, User};

/// What a comment is on: a project or a task.
#[morph]
pub enum Commentable {
    Project(Project),
    Task(Task),
}

#[model]
pub struct Comment {
    pub id: i64,
    pub user_id: i64,
    pub commentable_type: MorphType<Commentable>,
    pub commentable_id: i64,
    pub body: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[morph_to]
    pub commentable: MorphTo<Commentable>,
}
