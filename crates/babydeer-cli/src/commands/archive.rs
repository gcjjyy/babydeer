//! What commands that only look into one archive have in common.

use std::path::Path;

use babydeer_app::OpenArchive;
use babydeer_core::Ctx;

use crate::{
    env::Env,
    options::OpenOptions,
    outcome::{Notice, Outcome},
};

/// Open an archive and do something with it. `work` is also given the name the
/// user knows the archive by.
pub(super) fn look_into<T>(
    env: &Env,
    path: &Path,
    options: &OpenOptions,
    work: impl FnOnce(&mut OpenArchive, String) -> Result<T, Notice>,
) -> Outcome<T> {
    let name = path.display().to_string();
    let result = (|| {
        let input = env.input(path)?;
        let access = options.access(env)?;
        let about_archive = |e| Notice {
            path: Some(name.clone()),
            ..Notice::from(e)
        };
        let opened = env.app.open(&input.path, &access, &env.control);
        let mut opened = opened.map_err(about_archive)?;
        let own = opened.details.path.display().to_string();
        let warnings = opened.details.warnings.iter().map(|problem| {
            let entry = problem.path.clone().filter(|p| *p != own);
            Notice {
                path: Some(name.clone()),
                entry,
                ..Notice::of_entry(problem)
            }
        });
        let warnings: Vec<_> = warnings.collect();
        let data = work(&mut opened, name.clone()).map_err(|e| Notice {
            path: e.path.clone().or_else(|| Some(name.clone())),
            ..e
        })?;
        Ok::<_, Notice>((data, warnings))
    })();
    match result {
        Ok((data, warnings)) => Outcome::done(data).with_warnings(warnings),
        Err(e) => Outcome::failed(e),
    }
}

/// For reading without progress.
pub(super) fn context(env: &Env) -> Ctx {
    let builder = Ctx::builder()
        .cancel(env.control.cancel.clone())
        .limits(env.control.limits);
    match env.control.threads {
        Some(threads) => builder.threads(threads.get()).build(),
        None => builder.build(),
    }
}
