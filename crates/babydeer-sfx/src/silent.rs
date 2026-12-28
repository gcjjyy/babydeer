//! Extracting without a window, for scripts.

use std::sync::Arc;

use babydeer_core::{
    Ctx, Result,
    extract::{Conflict, ConflictResolver, Resolution},
    password::Passwords,
};

use crate::{
    arguments::Arguments,
    package::{Order, Outcome, Package},
    system,
};

/// The same answer for every file.
struct Always(Resolution);

impl ConflictResolver for Always {
    fn resolve(&self, _: &Conflict<'_>) -> Resolution {
        self.0
    }
}

pub fn extract(package: &Package, arguments: &Arguments) -> Result<Outcome> {
    let folder = match &arguments.folder {
        Some(folder) => std::path::absolute(folder)?,
        None => package.suggested_folder(system::known_folder)?,
    };
    let run = !arguments.no_run;
    let order = Order {
        folder,
        temporary: run && arguments.folder.is_none() && package.is_temporary(),
        passwords: Arc::new(Passwords::new(arguments.password.clone())),
        resolver: Arc::new(Always(match arguments.replace {
            true => Resolution::Overwrite,
            false => Resolution::Rename,
        })),
        run,
    };
    package.extract(&order, &Ctx::builder().build())
}
