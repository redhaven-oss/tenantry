use laravel::model::{BelongsTo, Faker, IntoCreate, MorphMany, create, factory, model};
use laravel::time::Timestamp;

use crate::models::{Comment, Project, User};

#[model]
pub struct Task {
    pub id: i64,
    pub project_id: i64,
    pub assignee_id: Option<i64>,
    pub title: String,
    #[default]
    pub done: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub project: BelongsTo<Project>,
    #[belongs_to]
    pub assignee: BelongsTo<Option<User>>,
    #[morph_many(Comment::commentable)]
    pub comments: MorphMany<Comment>,
}

#[factory(Task)]
pub struct TaskFactory;

impl TaskFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Task> {
        create!(Task {
            project: Project::factory(),
            title: fake.sentence(),
        })
    }
}
