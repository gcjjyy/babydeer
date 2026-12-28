//! The questions of the first start, as data, and what follows from the answers.
//!
//! Both front ends ask the same questions in their own way. Texts are keys of the
//! namespace `setup`.

use std::sync::{Mutex, PoisonError};

use babydeer_core::{Error, Result};
use babydeer_platform::{
    CommandLine, Group, Menu, NO_MENU, Options, Outcome, Part, Programs, SystemChange, SystemState,
};
use serde::{Deserialize, Serialize};

use crate::{
    App,
    i18n::{self, Texts},
    problem::Problem,
    settings::{DoubleClick, Settings},
};

/// File types, menus and the search path of the operating system.
pub trait System: Send + Sync {
    fn state(&self, programs: &Programs) -> Result<SystemState>;
    fn apply(
        &self,
        programs: &Programs,
        change: &SystemChange,
        options: &Options,
    ) -> Result<Outcome>;
    /// Write again what is registered.
    fn refresh(&self, programs: &Programs, options: &Options) -> Result<bool>;
    /// Remove everything `apply` ever registered.
    fn undo(&self, programs: &Programs) -> Result<()>;
    /// Show the page where the user picks default programs.
    fn open_settings(&self) -> Result<()>;
}

/// The system this program runs on.
#[derive(Debug, Clone, Copy, Default)]
pub struct ThisSystem;

impl System for ThisSystem {
    fn state(&self, programs: &Programs) -> Result<SystemState> {
        babydeer_platform::state(programs)
    }

    fn apply(
        &self,
        programs: &Programs,
        change: &SystemChange,
        options: &Options,
    ) -> Result<Outcome> {
        babydeer_platform::apply_with(programs, change, options)
    }

    fn refresh(&self, programs: &Programs, options: &Options) -> Result<bool> {
        babydeer_platform::refresh(programs, options)
    }

    fn undo(&self, programs: &Programs) -> Result<()> {
        babydeer_platform::undo(programs)
    }

    fn open_settings(&self) -> Result<()> {
        babydeer_platform::open_system_settings()
    }
}

/// Does what it is told, but only in memory.
#[derive(Debug, Default)]
pub struct PretendedSystem {
    state: Mutex<SystemState>,
    /// What was registered last, for tests.
    options: Mutex<Options>,
}

impl PretendedSystem {
    pub fn new(state: SystemState) -> Self {
        PretendedSystem {
            state: Mutex::new(state),
            options: Mutex::default(),
        }
    }

    /// Texts and presets of the menu.
    pub fn options(&self) -> Options {
        let options = self.options.lock();
        options.unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set_options(&self, options: &Options) {
        let mut own = self.options.lock().unwrap_or_else(PoisonError::into_inner);
        own.clone_from(options);
    }
}

impl System for PretendedSystem {
    fn state(&self, _programs: &Programs) -> Result<SystemState> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(state.clone())
    }

    fn apply(
        &self,
        programs: &Programs,
        change: &SystemChange,
        options: &Options,
    ) -> Result<Outcome> {
        self.set_options(options);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for association in &mut state.associations {
            association.ours = change.associations.contains(&association.id);
        }
        state.menu = change.menu.clone();
        state.command_line = CommandLine {
            installed: change.command_line,
            path: programs.cli.clone(),
        };
        Ok(Outcome {
            state: state.clone(),
            problems: Vec::new(),
        })
    }

    fn refresh(&self, programs: &Programs, options: &Options) -> Result<bool> {
        self.set_options(options);
        let state = self.state(programs)?;
        Ok(state.menu.installed
            || state.command_line.installed
            || state.associations.iter().any(|a| a.ours))
    }

    fn undo(&self, programs: &Programs) -> Result<()> {
        let nothing = SystemChange::default();
        self.apply(programs, &nothing, &Options::default())
            .map(drop)
    }

    fn open_settings(&self) -> Result<()> {
        Ok(())
    }
}

/// A question with its possible answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Question {
    /// Name of the field in [`Answers`].
    pub id: &'static str,
    pub text: &'static str,
    /// Why it is asked.
    pub why: &'static str,
    pub choices: Vec<Choice>,
    /// Id of the choice that describes how things are.
    pub current: Option<String>,
    /// Why it cannot be changed here.
    pub unavailable: Option<Problem>,
}

impl Question {
    pub fn recommended(&self) -> Option<&Choice> {
        self.choices.iter().find(|c| c.recommended)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub id: String,
    /// Key of the text. Languages have none, they are called what they call
    /// themselves.
    pub text: Option<&'static str>,
    pub name: Option<&'static str>,
    /// Key of a remark.
    pub hint: Option<&'static str>,
    pub recommended: bool,
}

/// Answers to the questions. Everything without an answer stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Answers {
    /// Language code, e.g. `ko`.
    pub language: Option<String>,
    /// Which files Baby Deer opens.
    pub files: Option<Files>,
    /// What a double click on an archive does.
    pub click: Option<DoubleClick>,
    /// Entries in the right-click menu.
    pub menu: Option<bool>,
    /// Id of the usual format for new archives.
    pub format: Option<String>,
    /// Make `babydeer` available in every terminal.
    pub terminal: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Files {
    Group(FileGroup),
    /// Ids from [`SystemState::associations`].
    These(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileGroup {
    /// All archives, but no disc images: systems open those themselves.
    All,
    /// The ones most people meet.
    Common,
    None,
}

impl Files {
    fn ids(&self, state: &SystemState) -> Vec<String> {
        let these = |wanted: &dyn Fn(&babydeer_platform::Association) -> bool| {
            let found = state.associations.iter().filter(|a| wanted(a));
            found.map(|a| a.id.clone()).collect()
        };
        match self {
            Files::These(ids) => ids.clone(),
            Files::Group(FileGroup::None) => Vec::new(),
            Files::Group(FileGroup::Common) => these(&|a| a.group == Group::Essential),
            // Whoever has chosen disc images before does not want to lose them.
            Files::Group(FileGroup::All) => these(&|a| a.group != Group::Disc || a.ours),
        }
    }
}

/// How everything is at the moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SetupState {
    pub questions: Vec<Question>,
    /// `None` if this system cannot be asked.
    pub system: Option<SystemState>,
}

/// What became of the answers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SetupReport {
    pub steps: Vec<Step>,
    pub system: Option<SystemState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    /// The question it belongs to.
    pub id: &'static str,
    pub outcome: StepOutcome,
    pub problem: Option<Problem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepOutcome {
    Done,
    /// It was like that already.
    Unchanged,
    /// The user has to confirm it in the settings of the system.
    Confirm,
    Failed,
}

/// Formats worth recommending, best first.
const FORMATS: [(&str, &str, &str); 3] = [
    ("zip", "setup.formatZip", "setup.formatZipHint"),
    ("7z", "setup.format7z", "setup.format7zHint"),
    ("egg", "setup.formatEgg", "setup.formatEggHint"),
];

fn choice(id: &str, text: &'static str, hint: Option<&'static str>, recommended: bool) -> Choice {
    Choice {
        id: id.to_owned(),
        text: Some(text),
        name: None,
        hint,
        recommended,
    }
}

fn yes_or_no(yes: &'static str, hint: &'static str, no: &'static str) -> Vec<Choice> {
    vec![
        choice("yes", yes, Some(hint), true),
        choice("no", no, None, false),
    ]
}

fn yes_no(value: bool) -> String {
    if value { "yes" } else { "no" }.to_owned()
}

impl App {
    /// The questions in their order, with the present state.
    pub fn setup(&self) -> SetupState {
        let settings = self.settings().0;
        let (system, unavailable) = match self.system.state(&self.programs) {
            Ok(state) => (Some(state), None),
            Err(e) => (None, Some(Problem::from(e))),
        };
        let no_menu = system.as_ref().is_some_and(|system| system.no_menu);
        let no_menu = no_menu.then(|| Problem::from(Error::unsupported_operation(NO_MENU)));
        let question = |id, text, why, choices, current: Option<String>| Question {
            id,
            text,
            why,
            choices,
            current,
            unavailable: None,
        };
        let about_system = |id, text, why, choices, current: Option<String>| Question {
            unavailable: unavailable.clone(),
            ..question(id, text, why, choices, current)
        };

        let preferred = i18n::system_locales();
        let detected = i18n::choose(None, &preferred);
        let languages = std::iter::once(detected)
            .chain(i18n::available().filter(|l| l.code != detected.code))
            .map(|language| Choice {
                id: language.code.to_owned(),
                text: None,
                name: Some(language.name),
                hint: None,
                recommended: language.code == detected.code,
            });

        let writable = |id: &str| self.format(id).is_ok();
        let mut formats: Vec<Choice> = FORMATS
            .iter()
            .filter(|(id, ..)| writable(id))
            .map(|(id, text, hint)| choice(id, text, Some(hint), false))
            .collect();
        if let Some(first) = formats.first_mut() {
            first.recommended = true;
        }

        let files = system.as_ref().map(|state| {
            let ours: Vec<&str> = state
                .associations
                .iter()
                .filter(|a| a.ours)
                .map(|a| a.id.as_str())
                .collect();
            let group = [
                ("none", FileGroup::None),
                ("common", FileGroup::Common),
                ("all", FileGroup::All),
            ];
            let same = |g: &FileGroup| Files::Group(*g).ids(state) == ours;
            let found = group.iter().find(|(_, g)| same(g));
            found.map_or("choose", |(id, _)| id).to_owned()
        });
        let menu = system.as_ref().map(|s| yes_no(s.menu.installed));
        let terminal = system.as_ref().map(|s| yes_no(s.command_line.installed));
        SetupState {
            questions: vec![
                question(
                    "language",
                    "setup.language",
                    "setup.languageWhy",
                    languages.collect(),
                    Some(
                        i18n::choose(settings.language.as_deref(), &preferred)
                            .code
                            .to_owned(),
                    ),
                ),
                about_system(
                    "files",
                    "setup.files",
                    "setup.filesWhy",
                    vec![
                        choice(
                            "common",
                            "setup.filesCommon",
                            Some("setup.filesCommonHint"),
                            true,
                        ),
                        choice("all", "setup.filesAll", Some("setup.filesAllHint"), false),
                        choice("choose", "setup.filesChoose", None, false),
                        choice(
                            "none",
                            "setup.filesNone",
                            Some("setup.filesNoneHint"),
                            false,
                        ),
                    ],
                    files,
                ),
                question(
                    "click",
                    "setup.click",
                    "setup.clickWhy",
                    vec![
                        choice("open", "setup.clickOpen", Some("setup.clickOpenHint"), true),
                        choice(
                            "extract",
                            "setup.clickExtract",
                            Some("setup.clickExtractHint"),
                            false,
                        ),
                    ],
                    Some(match settings.extract.double_click {
                        DoubleClick::Open => "open".to_owned(),
                        DoubleClick::Extract => "extract".to_owned(),
                    }),
                ),
                Question {
                    unavailable: unavailable.clone().or(no_menu),
                    ..question(
                        "menu",
                        "setup.menu",
                        "setup.menuWhy",
                        yes_or_no("setup.menuYes", "setup.menuYesHint", "setup.menuNo"),
                        menu,
                    )
                },
                question(
                    "format",
                    "setup.format",
                    "setup.formatWhy",
                    formats,
                    Some(settings.create.options.format),
                ),
                about_system(
                    "terminal",
                    "setup.terminal",
                    "setup.terminalWhy",
                    yes_or_no(
                        "setup.terminalYes",
                        "setup.terminalYesHint",
                        "setup.terminalNo",
                    ),
                    terminal,
                ),
            ],
            system,
        }
    }

    /// The recommended answers, without questions that cannot be answered here.
    pub fn recommended_answers(&self) -> Answers {
        let mut answers = Answers::default();
        for question in self.setup().questions {
            let Some(choice) = question
                .recommended()
                .filter(|_| question.unavailable.is_none())
            else {
                continue;
            };
            // They come from this module, so they are valid.
            let _ = answers.set(question.id, &choice.id);
        }
        answers
    }

    /// Put the answers into effect, as far as possible. Refuses wrong answers
    /// before anything is changed.
    pub fn set_up(&self, answers: &Answers) -> Result<SetupReport> {
        if let Some(code) = &answers.language
            && !i18n::available().any(|l| l.code == code)
        {
            let message = format!("unknown language {code:?}");
            return Err(Error::invalid_argument(message));
        }
        if let Some(format) = &answers.format {
            self.format(format)?;
        }
        let before = self.system.state(&self.programs);
        if let (Some(Files::These(ids)), Ok(state)) = (&answers.files, &before) {
            let known = |id: &&String| state.associations.iter().any(|a| a.id == **id);
            if let Some(unknown) = ids.iter().find(|id| !known(id)) {
                return Err(Error::invalid_argument(format!(
                    "unknown file type {unknown:?}"
                )));
            }
        }

        let mut steps = self.change_settings(answers);
        let system = match before {
            Ok(before) => self.change_system(answers, before, &mut steps),
            Err(e) => {
                // "No" needs nothing from the system.
                let wanted = [
                    (
                        "files",
                        answers
                            .files
                            .as_ref()
                            .map(|f| *f != Files::Group(FileGroup::None)),
                    ),
                    ("menu", answers.menu),
                    ("terminal", answers.terminal),
                ];
                for (id, wanted) in wanted {
                    if let Some(wanted) = wanted {
                        steps.push(Step {
                            id,
                            outcome: if wanted {
                                StepOutcome::Failed
                            } else {
                                StepOutcome::Unchanged
                            },
                            problem: wanted.then(|| Problem::from(&e)),
                        });
                    }
                }
                None
            }
        };
        let order = |step: &Step| QUESTIONS.iter().position(|id| *id == step.id);
        steps.sort_by_key(order);
        Ok(SetupReport { steps, system })
    }

    fn change_settings(&self, answers: &Answers) -> Vec<Step> {
        let old = self.settings().0;
        let mut new = old.clone();
        let mut steps = Vec::new();
        let mut note = |id: &'static str, changed: bool| {
            let outcome = if changed {
                StepOutcome::Done
            } else {
                StepOutcome::Unchanged
            };
            steps.push(Step {
                id,
                outcome,
                problem: None,
            });
        };
        if let Some(language) = &answers.language {
            // Following the system is better than insisting on what it says.
            let detected = i18n::choose(None, &i18n::system_locales()).code;
            new.language = (language != detected).then(|| language.clone());
            note("language", new.language != old.language);
        }
        if let Some(click) = answers.click {
            new.extract.double_click = click;
            note(
                "click",
                new.extract.double_click != old.extract.double_click,
            );
        }
        if let Some(format) = &answers.format {
            new.create.options.format.clone_from(format);
            note(
                "format",
                new.create.options.format != old.create.options.format,
            );
        }
        new.setup_done = true;
        if let Err(e) = self.save_settings(&old, &new) {
            for step in steps.iter_mut().filter(|s| s.outcome == StepOutcome::Done) {
                step.outcome = StepOutcome::Failed;
                step.problem = Some(Problem::from(&e));
            }
        }
        steps
    }

    fn change_system(
        &self,
        answers: &Answers,
        before: SystemState,
        steps: &mut Vec<Step>,
    ) -> Option<SystemState> {
        let ours = |state: &SystemState| -> Vec<String> {
            let ours = state.associations.iter().filter(|a| a.ours);
            ours.map(|a| a.id.clone()).collect()
        };
        let wanted = match &answers.files {
            Some(files) => files.ids(&before),
            None => ours(&before),
        };
        let menu = match answers.menu {
            None => before.menu.clone(),
            Some(false) => Menu {
                installed: false,
                ..before.menu.clone()
            },
            Some(true) if before.menu.items.iter().any(|i| i.enabled) => Menu {
                installed: true,
                ..before.menu.clone()
            },
            Some(true) => Menu::recommended(),
        };
        let change = SystemChange {
            associations: wanted.clone(),
            menu,
            command_line: answers.terminal.unwrap_or(before.command_line.installed),
        };
        let same = ours(&before) == wanted
            && before.menu == change.menu
            && before.command_line.installed == change.command_line;
        let result = if same {
            Ok(Outcome {
                state: before.clone(),
                problems: Vec::new(),
            })
        } else {
            self.change_system_to(&change)
        };
        let mut note =
            |id, part: Part, answered: bool, before: bool, after: bool, confirm: bool| {
                if !answered {
                    return;
                }
                let outcome = match () {
                    () if after && before => StepOutcome::Unchanged,
                    () if after => StepOutcome::Done,
                    () if confirm => StepOutcome::Confirm,
                    () => StepOutcome::Failed,
                };
                let failed = outcome == StepOutcome::Failed;
                let refused = || {
                    let e = Error::unsupported_operation("the system has refused the change");
                    let reason = match &result {
                        Ok(done) => done.problems.iter().find(|p| p.part == part),
                        Err(e) => return Problem::from(e),
                    };
                    Problem::from(reason.map_or(&e, |problem| &problem.error))
                };
                steps.push(Step {
                    id,
                    outcome,
                    problem: failed.then(refused),
                });
            };
        let check = |state: &SystemState| {
            let ours = ours(state);
            (
                wanted.iter().all(|id| ours.contains(id)) && ours.len() == wanted.len(),
                state.menu.installed == change.menu.installed,
                state.command_line.installed == change.command_line,
            )
        };
        let old = check(&before);
        let new = result.as_ref().map_or(old, |done| check(&done.state));
        let confirm = result
            .as_ref()
            .is_ok_and(|done| done.state.needs_confirmation);
        let files = answers.files.is_some();
        note("files", Part::Associations, files, old.0, new.0, confirm);
        note(
            "menu",
            Part::Menu,
            answers.menu.is_some(),
            old.1,
            new.1,
            false,
        );
        let terminal = answers.terminal.is_some();
        note("terminal", Part::CommandLine, terminal, old.2, new.2, false);
        Some(result.map_or(before, |done| done.state))
    }

    /// What is registered with the system besides the user's choice of types and
    /// entries: texts in the user's language, and the presets that are in the menu.
    fn system_options(&self, settings: &Settings) -> Options {
        let preferred = i18n::system_locales();
        let language = i18n::choose(settings.language.as_deref(), &preferred);
        let texts = Texts::new(language);
        let presets = settings.presets.iter().filter(|preset| preset.in_menu);
        Options {
            texts: babydeer_platform::Texts::from_lookup(|key| {
                let key = format!("system.{key}");
                texts.has(&key).then(|| texts.text(&key, &[]))
            }),
            presets: presets.map(|preset| preset.name.clone()).collect(),
            extract_presets: settings
                .extract_presets
                .iter()
                .map(|p| p.name.clone())
                .collect(),
        }
    }

    /// File types, the menu and the command as the system sees them now.
    pub fn system_state(&self) -> Result<SystemState> {
        self.system.state(&self.programs)
    }

    /// Make the system look as requested. The user may have to answer questions of the
    /// system in the meantime.
    pub fn change_system_to(&self, change: &SystemChange) -> Result<Outcome> {
        let options = self.system_options(&self.settings().0);
        self.system.apply(&self.programs, change, &options)
    }

    /// Write again what is registered with the system, which is necessary after an update
    /// and when the language or the presets have changed. Does nothing if there is nothing.
    pub fn refresh_system(&self) -> Result<bool> {
        let options = self.system_options(&self.settings().0);
        self.system.refresh(&self.programs, &options)
    }

    pub fn open_system_settings(&self) -> Result<()> {
        self.system.open_settings()
    }

    /// Remove everything Baby Deer has registered with the system. Settings stay.
    pub fn undo_setup(&self) -> Result<()> {
        self.system.undo(&self.programs)
    }
}

const QUESTIONS: [&str; 6] = ["language", "files", "click", "menu", "format", "terminal"];

impl Answers {
    /// Answer one question by the id of a choice, or for `files` by a list of
    /// ids separated by commas.
    pub fn set(&mut self, question: &str, answer: &str) -> Result<()> {
        let answer = answer.trim();
        let yes = || match answer {
            "yes" | "true" => Ok(Some(true)),
            "no" | "false" => Ok(Some(false)),
            _ => Err(Error::invalid_argument(format!(
                "{answer:?} is neither yes nor no"
            ))),
        };
        match question {
            "language" => self.language = Some(answer.to_owned()),
            "files" => {
                self.files = Some(match answer {
                    "all" => Files::Group(FileGroup::All),
                    "common" => Files::Group(FileGroup::Common),
                    "none" => Files::Group(FileGroup::None),
                    list => Files::These(list.split(',').map(|s| s.trim().to_owned()).collect()),
                });
            }
            "click" => {
                self.click = Some(match answer {
                    "open" => DoubleClick::Open,
                    "extract" => DoubleClick::Extract,
                    _ => {
                        let message = format!("{answer:?} is neither open nor extract");
                        return Err(Error::invalid_argument(message));
                    }
                });
            }
            "menu" => self.menu = yes()?,
            "format" => self.format = Some(answer.to_owned()),
            "terminal" => self.terminal = yes()?,
            _ => {
                let known = QUESTIONS.join(", ");
                let message = format!("unknown question {question:?}; there are {known}");
                return Err(Error::invalid_argument(message));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use babydeer_core::{ErrorCode, testing::TestBox};
    use babydeer_platform::Association;

    use super::*;
    use crate::{options::CreateOptions, settings::Preset};

    fn system() -> SystemState {
        let association = |id: &str, group, ours| Association {
            id: id.into(),
            extensions: vec![id.into()],
            name: id.to_uppercase(),
            group,
            ours,
            current: None,
        };
        SystemState {
            associations: vec![
                association("zip", Group::Essential, false),
                association("7z", Group::Essential, false),
                association("lzh", Group::More, false),
                association("iso", Group::Disc, false),
            ],
            menu: Menu::default(),
            command_line: CommandLine::default(),
            ..SystemState::default()
        }
    }

    fn app(dir: &tempfile::TempDir) -> App {
        App::in_folder(TestBox::engine(), dir.path())
            .with_system(Arc::new(PretendedSystem::new(system())))
    }

    fn current(app: &App) -> Vec<String> {
        let questions = app.setup().questions.into_iter();
        questions.map(|q| q.current.unwrap_or_default()).collect()
    }

    fn outcomes(report: &SetupReport) -> Vec<(&str, StepOutcome)> {
        report.steps.iter().map(|s| (s.id, s.outcome)).collect()
    }

    #[test]
    fn answers_become_the_new_state() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(&dir);
        assert_eq!(&current(&app)[1..4], ["none", "open", "no"]);
        let json = r#"{"files":"common","click":"extract","menu":true,"language":"tlh"}"#;
        let answers: Answers = serde_json::from_str(json).unwrap();
        // Nobody has translated it into Klingon yet.
        assert!(app.set_up(&answers).is_err());
        assert!(!app.settings().0.setup_done);

        let answers = Answers {
            language: None,
            ..answers
        };
        use StepOutcome::*;
        let report = app.set_up(&answers).unwrap();
        assert_eq!(
            outcomes(&report),
            [("files", Done), ("click", Done), ("menu", Done)]
        );
        assert_eq!(&current(&app)[1..4], ["common", "extract", "yes"]);
        assert!(app.settings().0.setup_done);
        let again = app.set_up(&answers).unwrap();
        assert!(again.steps.iter().all(|s| s.outcome == Unchanged));

        let mut answers = Answers::default();
        answers.set("files", "zip, iso").unwrap();
        app.set_up(&answers).unwrap();
        assert_eq!(&current(&app)[1..4], ["choose", "extract", "yes"]);
        answers.set("files", "all").unwrap();
        app.set_up(&answers).unwrap();
        let ours = app
            .setup()
            .system
            .unwrap()
            .associations
            .into_iter()
            .filter(|a| a.ours);
        assert_eq!(ours.count(), 4, "disc images that were chosen stay");
        app.undo_setup().unwrap();
        assert_eq!(&current(&app)[1..4], ["none", "extract", "no"]);
        answers.set("files", "zip,nonsense").unwrap();
        assert!(app.set_up(&answers).is_err());
    }

    /// Refuses or fails like a real system may do.
    struct Difficult(Option<SystemState>);

    impl System for Difficult {
        fn state(&self, _: &Programs) -> Result<SystemState> {
            let unsupported = || Error::unsupported_operation("not available on this system");
            self.0.clone().ok_or_else(unsupported)
        }

        fn apply(&self, programs: &Programs, _: &SystemChange, _: &Options) -> Result<Outcome> {
            let full = babydeer_platform::Problem {
                part: Part::CommandLine,
                error: Error::new(ErrorCode::DiskFull, "no space left on device"),
            };
            Ok(Outcome {
                state: self.state(programs)?,
                problems: vec![full],
            })
        }

        fn refresh(&self, programs: &Programs, _: &Options) -> Result<bool> {
            self.state(programs).map(|_| false)
        }

        fn undo(&self, programs: &Programs) -> Result<()> {
            self.state(programs).map(drop)
        }

        fn open_settings(&self) -> Result<()> {
            self.state(&Programs::default()).map(drop)
        }
    }

    #[test]
    fn a_difficult_system_does_not_stop_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let all = r#"{"files":"all","menu":false,"terminal":true,"click":"extract"}"#;
        let all: Answers = serde_json::from_str(all).unwrap();
        use StepOutcome::*;

        let silent = app(&dir).with_system(Arc::new(Difficult(None)));
        assert!(silent.setup().questions[1].unavailable.is_some());
        assert_eq!(silent.recommended_answers().files, None);
        let report = silent.set_up(&all).unwrap();
        let expected = [
            ("files", Failed),
            ("click", Done),
            ("menu", Unchanged),
            ("terminal", Failed),
        ];
        assert_eq!(outcomes(&report), expected);
        assert_eq!(
            report.steps[0].problem.as_ref().unwrap().code,
            "unsupported_operation"
        );

        let state = SystemState {
            no_menu: true,
            ..system()
        };
        let simple = app(&dir).with_system(Arc::new(PretendedSystem::new(state)));
        assert!(simple.setup().questions[3].unavailable.is_some());
        assert_eq!(simple.recommended_answers().menu, None);

        let state = SystemState {
            needs_confirmation: true,
            ..system()
        };
        let strict = app(&dir).with_system(Arc::new(Difficult(Some(state))));
        let report = strict.set_up(&all).unwrap();
        assert_eq!(report.steps[0].outcome, Confirm);
        assert_eq!(report.steps[3].outcome, Failed);
        assert_eq!(report.steps[3].problem.as_ref().unwrap().code, "disk_full");
    }

    #[test]
    fn what_is_registered_speaks_the_language_of_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let pretended = Arc::new(PretendedSystem::new(system()));
        let app = App::in_folder(TestBox::engine(), dir.path())
            .with_system(Arc::clone(&pretended) as Arc<dyn System>);
        for language in i18n::available() {
            for key in babydeer_platform::Texts::keys() {
                let key = format!("system.{key}");
                assert_ne!(Texts::new(language).text(&key, &[]), key);
            }
        }
        assert!(!app.refresh_system().unwrap());
        let old = app.settings().0;
        let preset = |name: &str, in_menu| Preset {
            name: name.into(),
            options: CreateOptions::default(),
            in_menu,
        };
        let new = Settings {
            language: Some("ko".into()),
            presets: vec![preset("Mail", true), preset("Backup", false)],
            ..old.clone()
        };
        app.save_settings(&old, &new).unwrap();
        let change = SystemChange::recommended(&app.system_state().unwrap());
        assert_eq!(change.associations, ["zip", "7z"]);
        app.change_system_to(&change).unwrap();
        assert_eq!(pretended.options().presets, ["Mail"]);
        app.save_settings(
            &new,
            &Settings {
                presets: Vec::new(),
                ..new.clone()
            },
        )
        .unwrap();
        let options = pretended.options();
        assert_eq!(options.presets, [""; 0]);
        assert_eq!(options.texts.get("extract-here"), "여기에 풀기");
        assert_eq!(options.texts.get("extract-smart"), "알아서 풀기");
        assert_eq!(options.texts.get("compress-preset"), "압축: {name}");
        let old = app.settings().0;
        let mut shortcuts = old.clone();
        shortcuts
            .extract_presets
            .push(crate::settings::ExtractPreset {
                name: "도서".into(),
                path: dir.path().join("books"),
                folder: crate::options::FolderMode::Always,
                conflicts: crate::options::ConflictPolicy::Ask,
            });
        app.save_settings(&old, &shortcuts).unwrap();
        assert_eq!(pretended.options().extract_presets, ["도서"]);
        assert_eq!(
            pretended.options().texts.get("extract-preset"),
            "‘{name}’에 압축 풀기"
        );
        assert!(app.refresh_system().unwrap());
    }
}
