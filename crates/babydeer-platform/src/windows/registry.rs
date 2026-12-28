//! What the other modules need of Windows. They only decide what to write, so they
//! can be tested on every computer, with a registry that is just a table.

use babydeer_core::Result;

/// A value in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Text(String),
    /// With variables such as `%USERPROFILE%`.
    Expandable(String),
    Number(u32),
    /// Any other type. Such values are never written.
    Other,
}

/// Keys are below `HKEY_CURRENT_USER`, where no administrator is needed. The value
/// without a name is the default value of a key.
pub trait Registry {
    fn value(&self, key: &str, name: &str) -> Result<Option<Value>>;
    /// Creates the key if necessary.
    fn set_value(&self, key: &str, name: &str, value: Value) -> Result<()>;
    /// It is no error if there is none.
    fn remove_value(&self, key: &str, name: &str) -> Result<()>;
    /// With everything below. It is no error if there is none.
    fn remove_key(&self, key: &str) -> Result<()>;
    /// Names of the keys directly below, sorted.
    fn keys(&self, key: &str) -> Vec<String>;
    /// Names of the values.
    fn values(&self, key: &str) -> Vec<String>;

    /// Whether anybody has registered the class, this user or an administrator.
    fn class_exists(&self, class: &str) -> bool;
    /// The class that opens files with this extension, whoever has chosen it.
    fn class_of(&self, extension: &str) -> Option<String>;
    /// The program that opens files with this extension, as Windows calls it.
    fn program_of(&self, extension: &str) -> Option<String>;
    /// Replaces variables such as `%USERPROFILE%`.
    fn expand(&self, text: &str) -> String;
    /// The part of the search path for programs that is the same for all users.
    fn common_search_path(&self) -> String;

    fn text(&self, key: &str, name: &str) -> Option<String> {
        match self.value(key, name) {
            Ok(Some(Value::Text(text) | Value::Expandable(text))) => Some(text),
            _ => None,
        }
    }

    fn set_text(&self, key: &str, name: &str, text: &str) -> Result<()> {
        // Every change wakes up programs that watch the registry.
        if self.text(key, name).as_deref() == Some(text) {
            return Ok(());
        }
        self.set_value(key, name, Value::Text(text.to_owned()))
    }

    /// Leaves no empty keys behind, but never touches one with content.
    fn remove_if_empty(&self, key: &str) -> Result<()> {
        if self.keys(key).is_empty() && self.values(key).is_empty() {
            self.remove_key(key)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
pub mod memory {
    //! A registry in memory, with the rules by which Windows finds a program.

    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, BTreeSet},
        ops::Range,
    };

    use babydeer_core::Error;

    use super::*;

    /// Names are in lower case as keys of the maps, because Windows ignores case.
    type Values = BTreeMap<String, (String, Value)>;

    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    struct Key {
        name: String,
        values: Values,
    }

    #[derive(Debug, Default)]
    pub struct Memory {
        keys: RefCell<BTreeMap<String, Key>>,
        /// Extension → class, registered by an administrator.
        pub machine: BTreeMap<&'static str, &'static str>,
        /// Extension → class, clicked by the user in the settings of Windows.
        pub chosen: BTreeMap<&'static str, &'static str>,
        pub common_search_path: String,
        /// How often something was really changed.
        pub changes: Cell<usize>,
        /// Changes that are refused, counted from now on.
        pub refused: RefCell<Range<usize>>,
    }

    impl Memory {
        fn change(&self) -> Result<()> {
            let mut refused = self.refused.borrow_mut();
            let is_refused = refused.contains(&0);
            *refused = refused.start.saturating_sub(1)..refused.end.saturating_sub(1);
            if is_refused {
                return Err(Error::cancelled());
            }
            self.changes.update(|changes| changes + 1);
            Ok(())
        }

        /// Everything in it, to compare it later.
        pub fn content(&self) -> Vec<(String, String, Value)> {
            let keys = self.keys.borrow();
            let values = |key: &Key| {
                let name = key.name.clone();
                key.values
                    .values()
                    .map(move |(n, v)| (name.clone(), n.clone(), v.clone()))
                    .collect::<Vec<_>>()
            };
            keys.values().flat_map(values).collect()
        }

        /// Also keys without values.
        pub fn key_names(&self) -> BTreeSet<String> {
            self.keys.borrow().keys().cloned().collect()
        }
    }

    impl Registry for Memory {
        fn value(&self, key: &str, name: &str) -> Result<Option<Value>> {
            let keys = self.keys.borrow();
            let values = keys.get(&key.to_lowercase()).map(|key| &key.values);
            Ok(values
                .and_then(|v| v.get(&name.to_lowercase()))
                .map(|(_, v)| v.clone()))
        }

        fn set_value(&self, key: &str, name: &str, value: Value) -> Result<()> {
            assert!(value != Value::Other);
            self.change()?;
            let mut keys = self.keys.borrow_mut();
            let ends = key
                .match_indices('\\')
                .map(|(end, _)| end)
                .chain([key.len()]);
            for end in ends {
                let name = key[..end].to_owned();
                let new = || Key {
                    name: name.clone(),
                    values: Values::new(),
                };
                keys.entry(name.to_lowercase()).or_insert_with(new);
            }
            let values = &mut keys.get_mut(&key.to_lowercase()).unwrap().values;
            values.insert(name.to_lowercase(), (name.to_owned(), value));
            Ok(())
        }

        fn remove_value(&self, key: &str, name: &str) -> Result<()> {
            let name = name.to_lowercase();
            let mut keys = self.keys.borrow_mut();
            let values = keys.get_mut(&key.to_lowercase()).map(|key| &mut key.values);
            if let Some(values) = values.filter(|values| values.contains_key(&name)) {
                self.change()?;
                values.remove(&name);
            }
            Ok(())
        }

        fn remove_key(&self, key: &str) -> Result<()> {
            assert!(key.contains('\\'), "too much would be lost with {key}");
            let key = key.to_lowercase();
            let below = format!("{key}\\");
            let mut keys = self.keys.borrow_mut();
            let is_wanted = |name: &String| *name == key || name.starts_with(&below);
            if keys.keys().any(is_wanted) {
                self.change()?;
                keys.retain(|name, _| !is_wanted(name));
            }
            Ok(())
        }

        fn keys(&self, key: &str) -> Vec<String> {
            let below = format!("{}\\", key.to_lowercase());
            let keys = self.keys.borrow();
            let inside = keys.range(below.clone()..);
            let inside = inside.map_while(|(path, key)| Some((path.strip_prefix(&below)?, key)));
            let direct = inside.filter(|(rest, _)| !rest.contains('\\'));
            let name =
                |(rest, key): (&str, &Key)| key.name[key.name.len() - rest.len()..].to_owned();
            direct.map(name).collect()
        }

        fn values(&self, key: &str) -> Vec<String> {
            let keys = self.keys.borrow();
            let values = keys.get(&key.to_lowercase()).map(|key| &key.values);
            values
                .into_iter()
                .flatten()
                .map(|(_, (name, _))| name.clone())
                .collect()
        }

        fn class_exists(&self, class: &str) -> bool {
            let key = format!("software\\classes\\{}", class.to_lowercase());
            self.keys.borrow().contains_key(&key) || self.machine.values().any(|c| *c == class)
        }

        fn class_of(&self, extension: &str) -> Option<String> {
            let own = self.text(&format!("Software\\Classes\\.{extension}"), "");
            let machine = self.machine.get(extension).map(|class| (*class).to_owned());
            let chosen = self.chosen.get(extension).map(|class| (*class).to_owned());
            // A class that does not exist is ignored.
            [chosen, own, machine]
                .into_iter()
                .flatten()
                .find(|class| self.class_exists(class))
        }

        fn program_of(&self, extension: &str) -> Option<String> {
            self.class_of(extension)
                .map(|class| format!("Program of {class}"))
        }

        fn expand(&self, text: &str) -> String {
            text.replace("%HOME%", r"C:\Users\mina")
        }

        fn common_search_path(&self) -> String {
            self.common_search_path.clone()
        }
    }
}
