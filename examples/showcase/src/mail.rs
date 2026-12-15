use laravel::mail::Mailable;

use crate::models::{Project, Task};

#[derive(Mailable)]
#[mail(subject = "{project}: {count} open tasks")]
pub struct ProjectDigest {
    pub project: String,
    pub count: usize,
    pub tasks: Vec<String>,
    /// The project's page, on the tenant's host.
    pub url: String,
    /// The tenant's home page, for the header. The framework's header links to `APP_URL`.
    pub home: String,
}

impl ProjectDigest {
    pub fn new(project: &Project, open: &[Task], url: String, home: String) -> Self {
        Self {
            project: project.name.clone(),
            count: open.len(),
            tasks: open.iter().map(|task| task.title.clone()).collect(),
            url,
            home,
        }
    }
}
