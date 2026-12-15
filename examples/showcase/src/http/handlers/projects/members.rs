use laravel::inertia;
use laravel::prelude::*;

use crate::models::{Project, User};

#[laravel::input]
#[validate(authenticated)]
pub struct NewMember {
    #[validate(required, exists(User::id))]
    user_id: i64,
}

pub async fn store(project: Project, Valid(form): Valid<NewMember>) -> laravel::Result<Redirect> {
    let user = User::find_or_fail(form.user_id).await?;
    if !project.members().query().filter(User::id.eq(user.id)).exists().await? {
        project.members().attach(&user).await?;
    }

    inertia::flash("toast", format!("{} joined the project.", user.name))?;

    Ok(Redirect::back())
}
