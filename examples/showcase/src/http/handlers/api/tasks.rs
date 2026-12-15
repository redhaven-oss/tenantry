use laravel::http::StatusCode;
use laravel::model::create;
use laravel::prelude::*;

use crate::models::{Project, Task};
use crate::usage;

#[laravel::input]
#[validate(authenticated)]
pub struct NewTask {
    #[validate(required, max_length(255))]
    title: String,
}

pub async fn store(project: Project, Valid(form): Valid<NewTask>) -> laravel::Result<(StatusCode, Json<Task>)> {
    let task = create!(Task {
        project: &project,
        title: &form.title,
    })
    .await?;
    usage::record("task.created").await?;

    Ok((StatusCode::CREATED, Json(task)))
}
