use laravel::auth::Authenticated;
use laravel::inertia;
use laravel::model::create;
use laravel::prelude::*;

use crate::http::handlers::projects::comments::NewComment;
use crate::models::{Comment, Task, User};

pub async fn store(
    Authenticated(user): Authenticated<User>,
    task: Task,
    Valid(form): Valid<NewComment>,
) -> laravel::Result<Redirect> {
    create!(Comment {
        user: &user,
        commentable: &task,
        body: &form.body,
    })
    .await?;

    inertia::flash("toast", "Comment added.")?;

    Ok(Redirect::back())
}
