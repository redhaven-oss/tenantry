use laravel::auth::Authenticated;
use laravel::http::UploadedFile;
use laravel::inertia;
use laravel::model::create;
use laravel::prelude::*;
use laravel::storage::{self, FileResponse};

use crate::models::{Attachment, Project, User};
use crate::usage;

#[laravel::input]
#[validate(authenticated)]
pub struct NewAttachment {
    #[validate(required, max_kilobytes(10240))]
    file: UploadedFile,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    project: Project,
    Valid(form): Valid<NewAttachment>,
) -> laravel::Result<Redirect> {
    // `path` puts the file under `tenants/acme/`, and `tenants::delete` deletes that directory.
    let path = form.file.store(redhaven_tenantry::path("attachments")).await?;
    create!(Attachment {
        project: &project,
        user: &user,
        name: form.file.client_name(),
        path,
        size: i64::try_from(form.file.size()).unwrap_or(i64::MAX),
    })
    .await?;
    usage::record("attachment.stored").await?;

    inertia::flash("toast", "File uploaded.")?;

    Ok(Redirect::back())
}

pub async fn show(project: Project, attachment: Attachment) -> laravel::Result<FileResponse> {
    laravel::abort_unless(attachment.project_id == project.id, 404)?;

    Ok(storage::download(&attachment.path)?.name(&attachment.name))
}
