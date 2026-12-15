use laravel::auth::Authenticated;
use laravel::inertia;
use laravel::model::create;
use laravel::prelude::*;

use crate::models::{Comment, Project, User};

#[laravel::input]
#[validate(authenticated)]
pub struct NewComment {
    #[validate(required, max_length(5000))]
    pub body: String,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    project: Project,
    Valid(form): Valid<NewComment>,
) -> laravel::Result<Redirect> {
    create!(Comment {
        user: &user,
        commentable: &project,
        body: &form.body,
    })
    .await?;

    inertia::flash("toast", "Comment added.")?;

    Ok(Redirect::back())
}
