//! The user's choice of programs, `mimeapps.list`:
//!
//! ```text
//! [Default Applications]
//! application/zip=io.github.gcjjyy.babydeer.desktop;org.gnome.FileRoller.desktop;
//! [Added Associations]
//! [Removed Associations]
//! ```
//! <https://specifications.freedesktop.org/mime-apps-spec/latest/>
//!
//! The first installed program of a list counts. So Baby Deer is put in front of the
//! previous choice instead of replacing it, and taking it away brings the previous
//! one back, whatever the user has changed in between.
//!
//! The file belongs to the user and to other programs. Everything else in it stays
//! as it is, byte by byte.

/// The programs that open a type.
pub const DEFAULT: &str = "[Default Applications]";
/// Programs that are offered for a type besides those that know it by themselves.
pub const ADDED: &str = "[Added Associations]";
/// Programs that are not offered although they know the type.
pub const REMOVED: &str = "[Removed Associations]";
/// The only group of `mimeinfo.cache`: programs that know a type by themselves.
pub const CACHE: &str = "[MIME Cache]";

#[derive(Debug, Default)]
pub struct AppsList(Vec<Group>);

#[derive(Debug)]
struct Group {
    /// `None` for lines before the first group.
    header: Option<String>,
    lines: Vec<String>,
}

impl Group {
    fn is(&self, name: &str) -> bool {
        self.header
            .as_ref()
            .is_some_and(|header| header.trim_end() == name)
    }

    /// Whether it is one of those in which programs are chosen.
    fn is_choice(&self) -> bool {
        [DEFAULT, ADDED, REMOVED].iter().any(|name| self.is(name))
    }
}

impl AppsList {
    pub fn parse(text: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        if text.is_empty() {
            return AppsList(groups);
        }
        // Splitting at line feeds only keeps everything, also a last line without one.
        for line in text.split('\n') {
            if line.starts_with('[') {
                groups.push(Group {
                    header: Some(line.to_owned()),
                    lines: Vec::new(),
                });
            } else if let Some(last) = groups.last_mut() {
                last.lines.push(line.to_owned());
            } else {
                groups.push(Group {
                    header: None,
                    lines: vec![line.to_owned()],
                });
            }
        }
        AppsList(groups)
    }

    pub fn render(&self) -> String {
        let lines = self.0.iter().flat_map(|g| g.header.iter().chain(&g.lines));
        lines.map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.0
            .iter()
            .all(|g| g.header.is_none() && g.lines.iter().all(|l| l.trim().is_empty()))
    }

    /// The programs listed for a type.
    pub fn get(&self, group: &str, mime: &str) -> Vec<&str> {
        let lines = self.0.iter().filter(|g| g.is(group)).flat_map(|g| &g.lines);
        // Of two lines for the same type, the last one counts.
        let mut found = lines
            .filter_map(|line| split(line))
            .filter(|(key, _)| *key == mime);
        found
            .next_back()
            .map(|(_, value)| programs(value).collect())
            .unwrap_or_default()
    }

    /// The programs in all lists of the user's choice.
    pub fn programs(&self) -> impl Iterator<Item = &str> {
        let groups = self.0.iter().filter(|group| group.is_choice());
        let lines = groups.flat_map(|group| &group.lines);
        lines
            .filter_map(|line| split(line))
            .flat_map(|(_, value)| programs(value))
    }

    /// Puts a program in front of the others for a type.
    pub fn put_first(&mut self, group: &str, mime: &str, program: &str) {
        let mut lines = self
            .0
            .iter_mut()
            .filter(|g| g.is(group))
            .flat_map(|g| &mut g.lines);
        let line = lines.rfind(|line| split(line).is_some_and(|(key, _)| key == mime));
        // An empty list hides earlier ones, so it has to be there again afterwards.
        if let Some(line) = line.filter(|line| !is_empty(line)) {
            *line = changed(line, |_, entries| {
                entries.retain(|other| other.trim() != program);
                entries.insert(0, program);
            });
            return;
        }
        let line = format!("{mime}={program};");
        if let Some(group) = self.0.iter_mut().rfind(|g| g.is(group)) {
            // After the last line, in front of the space to the next group.
            let used = group.lines.iter().rposition(|line| !line.trim().is_empty());
            group.lines.insert(used.map_or(0, |last| last + 1), line);
        } else {
            self.0.push(Group {
                header: Some(group.to_owned()),
                lines: vec![line, String::new()],
            });
        }
    }

    /// Gives programs another name, without changing their places.
    pub fn rename(&mut self, is_old: impl Fn(&str) -> bool, new: &str) {
        let groups = self.0.iter_mut().filter(|group| group.is_choice());
        for line in groups.flat_map(|group| &mut group.lines) {
            *line = changed(line, |_, entries| {
                let mut found = false;
                entries.retain_mut(|entry| {
                    if !is_old(entry.trim()) {
                        return true;
                    }
                    if entry.trim() != new {
                        *entry = new;
                    }
                    !std::mem::replace(&mut found, true)
                });
            });
        }
    }

    /// Removes the programs for which `keep(type, program)` is false. Lines and groups
    /// without content go with them.
    pub fn retain(&mut self, keep: impl Fn(&str, &str) -> bool) {
        self.0.retain_mut(|group| {
            if !group.is_choice() {
                return true;
            }
            let before = group.lines.len();
            group.lines.retain_mut(|line| {
                let new = changed(line, |mime, entries| {
                    entries.retain(|entry| entry.trim().is_empty() || keep(mime, entry.trim()));
                });
                let is_same = new == *line;
                *line = new;
                is_same || !is_empty(line)
            });
            group.lines.len() == before || group.lines.iter().any(|line| !line.trim().is_empty())
        });
    }
}

/// Type and list of a line.
fn split(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    (!key.starts_with('#')).then_some((key, value))
}

fn programs(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(';')
        .map(str::trim)
        .filter(|program| !program.is_empty())
}

/// Whether the line is a list without programs.
fn is_empty(line: &str) -> bool {
    split(line).is_some_and(|(_, value)| programs(value).next().is_none())
}

/// A line with other entries. Each has the space around it, which stays, and the last
/// one is empty if there is a semicolon at the end: some programs write one, some do
/// not.
fn changed<'a>(line: &'a str, change: impl FnOnce(&str, &mut Vec<&'a str>)) -> String {
    let Some((mime, value)) = split(line) else {
        return line.to_owned();
    };
    let list = value.trim_start_matches([' ', '\t']);
    let start = line.get(..line.len() - list.len()).unwrap_or_default();
    let mut entries: Vec<&str> = list.split(';').collect();
    change(mime, &mut entries);
    format!("{start}{}", entries.join(";"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZIP: &str = "application/zip";
    const OURS: &str = "t.desktop";

    #[test]
    fn everything_else_stays_as_it_is() {
        for before in [
            "",
            "# mine\n[Default Applications]\napplication/zip=org.gnome.FileRoller.desktop\n\
             text/plain=vim.desktop;\n\n[Added Associations]\nx=y\n",
            "\n[Added Associations]\r\napplication/zip=a.desktop;b.desktop\r\n[Other]\n=\nzip",
            "[Added Associations]\na=b;\n\n\n[Default Applications]\nc=d;e\n\n[X]\n[X]\n",
            "[Default Applications]\napplication/zip=a.desktop",
            "[Default Applications]\napplication/zip = a.desktop ; b.desktop ;\n",
            "[Default Applications]\napplication/zip=a.desktop\napplication/zip=;\n",
            "[Default Applications]\napplication/zip=a.desktop\napplication/zip=\n\n[X]\n",
        ] {
            let mut list = AppsList::parse(before);
            assert_eq!(list.render(), before);
            list.put_first(DEFAULT, ZIP, OURS);
            list.put_first(DEFAULT, "application/x-egg", OURS);
            list.put_first(REMOVED, ZIP, OURS);
            assert_eq!(list.get(DEFAULT, ZIP).first(), Some(&OURS));
            assert_eq!(list.get(REMOVED, ZIP), [OURS]);
            let mut list = AppsList::parse(&list.render());
            list.retain(|_, program| program != OURS);
            assert_eq!(list.render(), before);
        }
    }

    #[test]
    fn adds_lines_where_they_belong() {
        let mut list = AppsList::parse("[Default Applications]\na=b\n\n[Added Associations]\n");
        list.put_first(DEFAULT, ZIP, OURS);
        list.put_first(DEFAULT, "a", OURS);
        list.put_first(DEFAULT, "a", OURS);
        let expected = "[Default Applications]\na=t.desktop;b\napplication/zip=t.desktop;\n\n\
                        [Added Associations]\n";
        assert_eq!(list.render(), expected);
    }

    #[test]
    fn another_name_takes_the_same_place() {
        let text = "[Default Applications]\na = x; t.desktop;y\nb=t.desktop;z;T.desktop\n";
        let mut list = AppsList::parse(text);
        list.rename(|program| program.eq_ignore_ascii_case(OURS), "new");
        let expected = "[Default Applications]\na = x;new;y\nb=new;z\n";
        assert_eq!(list.render(), expected);
    }

    #[test]
    fn repeated_groups_and_lines_are_one() {
        let text = "[Default Applications]\na=x\na=t.desktop\n[B]\na=z\n\
                    [Default Applications]\na=t.desktop;y\n";
        let mut list = AppsList::parse(text);
        assert_eq!(list.get(DEFAULT, "a"), [OURS, "y"]);
        list.retain(|_, program| program != OURS);
        let rest = "[Default Applications]\na=x\n[B]\na=z\n[Default Applications]\na=y\n";
        assert_eq!(list.render(), rest);
    }
}
