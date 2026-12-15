use laravel::model::{BelongsToMany, Faker, HasMany, IntoCreate, MorphMany, create, factory, model};
use laravel::time::Timestamp;

use crate::models::{Attachment, Comment, Task, User};

#[model]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub description: String,
    /// The project is on the tenant's public roadmap.
    #[default]
    pub public: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[has_many]
    pub tasks: HasMany<Task>,
    #[belongs_to_many]
    pub members: BelongsToMany<User>,
    #[morph_many(Comment::commentable)]
    pub comments: MorphMany<Comment>,
    #[has_many]
    pub attachments: HasMany<Attachment>,
}

#[factory(Project)]
pub struct ProjectFactory;

impl ProjectFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Project> {
        create!(Project {
            name: fake.words(2),
            description: fake.sentence(),
        })
    }
}
