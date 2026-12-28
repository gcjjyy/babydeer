use std::{
    fs, io,
    path::{Path, PathBuf},
};

use babydeer_app::{
    i18n::{self, Texts},
    setup::{Answers, Choice, Question, SetupReport, SetupState, StepOutcome},
    text,
};
use babydeer_core::{Error, ErrorCode};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::Command;
use crate::{
    env::{Env, is_dash},
    outcome::{Notice, Outcome},
    text::{Align, Table, visible},
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Default, Args)]
#[group(id = "setup_mode", multiple = false)]
pub struct Setup {
    /// Take the recommended answers without asking
    #[arg(long)]
    pub defaults: bool,
    /// Show how everything is, change nothing
    #[arg(long)]
    pub status: bool,
    /// Take the answers from a JSON file, or - for standard input. Everything without an answer stays as it is
    #[arg(long, value_name = "FILE")]
    pub answers: Option<PathBuf>,
    /// Remove everything Baby Deer has registered with the system
    #[arg(long)]
    pub undo: bool,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct SetupResult {
    /// What was done, one step for each answer.
    pub steps: Vec<SetupStep>,
    /// The questions, and how things are now.
    pub questions: Vec<SetupQuestion>,
    /// File types Baby Deer can open. Their ids can be used as the answer to
    /// `files`.
    pub file_types: Vec<FileType>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SetupStep {
    /// Id of the question.
    pub id: String,
    pub outcome: SetupOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Notice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SetupOutcome {
    Done,
    /// It was like that already.
    Unchanged,
    /// The user has to confirm it in the settings of the system.
    Confirm,
    Failed,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SetupQuestion {
    /// Key in the object with the answers.
    pub id: String,
    pub question: String,
    /// Possible answers. For `menu` and `terminal`, true and false work as well.
    pub choices: Vec<SetupChoice>,
    /// Id of the answer that describes how things are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Why this cannot be changed here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<Notice>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SetupChoice {
    pub id: String,
    pub text: String,
    pub recommended: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FileType {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    /// Whether Baby Deer opens these files.
    pub ours: bool,
    /// The program that opens them now, if it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
}

fn choice_text(choice: &Choice, texts: &Texts) -> String {
    match (choice.name, choice.text) {
        (Some(name), _) => name.to_owned(),
        (None, Some(key)) => texts.text(key, &[]),
        (None, None) => choice.id.clone(),
    }
}

fn describe(state: &SetupState, report: Option<&SetupReport>) -> SetupResult {
    let english = Texts::english();
    let steps = report.iter().flat_map(|r| &r.steps).map(|step| SetupStep {
        id: step.id.to_owned(),
        outcome: match step.outcome {
            StepOutcome::Done => SetupOutcome::Done,
            StepOutcome::Unchanged => SetupOutcome::Unchanged,
            StepOutcome::Confirm => SetupOutcome::Confirm,
            StepOutcome::Failed => SetupOutcome::Failed,
        },
        error: step.problem.as_ref().map(Notice::of_file),
    });
    let questions = state.questions.iter().map(|q| SetupQuestion {
        id: q.id.to_owned(),
        question: english.text(q.text, &[]),
        choices: q
            .choices
            .iter()
            // This one only leads to another question.
            .filter(|c| c.id != "choose")
            .map(|c| SetupChoice {
                id: c.id.clone(),
                text: choice_text(c, &english),
                recommended: c.recommended,
            })
            .collect(),
        current: q.current.clone(),
        unavailable: q.unavailable.as_ref().map(Notice::of_file),
    });
    let types = state
        .system
        .iter()
        .flat_map(|s| &s.associations)
        .map(|a| FileType {
            id: a.id.clone(),
            name: a.name.clone(),
            extensions: a.extensions.clone(),
            ours: a.ours,
            program: a.current.clone(),
        });
    SetupResult {
        steps: steps.collect(),
        questions: questions.collect(),
        file_types: types.collect(),
    }
}

/// Put the answers into effect.
fn apply(env: &Env, answers: &Answers) -> Outcome<SetupResult> {
    let report = match env.app.set_up(answers) {
        Ok(report) => report,
        Err(e) => return Outcome::failed(e),
    };
    let failed: Vec<_> = report
        .steps
        .iter()
        .filter(|s| s.outcome == StepOutcome::Failed)
        .collect();
    let error = failed.first().map(|step| {
        let reason = step.problem.as_ref().map(Notice::of_file);
        let reason = reason.unwrap_or_else(|| Notice::new(ErrorCode::Internal, "unknown reason"));
        if failed.len() == report.steps.len() {
            return reason;
        }
        let message = format!("{} of {} steps failed", failed.len(), report.steps.len());
        Notice::new(ErrorCode::PartialFailure, message)
    });
    Outcome {
        data: Some(describe(&env.app.setup(), Some(&report))),
        error,
        warnings: Vec::new(),
    }
}

fn read_answers(env: &Env, path: &Path) -> Result<Answers, Notice> {
    let text = if is_dash(path) {
        env.stdin.text()?
    } else {
        fs::read_to_string(path).map_err(|e| Error::from(e).with_path(path))?
    };
    let object = serde_json::from_str(text.trim_start_matches('\u{feff}'));
    object.map_err(|e| Notice::usage(format!("the answers are not valid: {e}")).at(path))
}

impl Command for Setup {
    type Output = SetupResult;

    fn run(&self, env: &Env) -> Outcome<SetupResult> {
        if self.status {
            return Outcome::done(describe(&env.app.setup(), None));
        }
        if self.undo {
            let undo = || {
                env.confirm("cli.confirmUndo")?;
                env.app.undo_setup()?;
                Ok::<_, Notice>(describe(&env.app.setup(), None))
            };
            return undo().into();
        }
        if self.defaults {
            return apply(env, &env.app.recommended_answers());
        }
        match &self.answers {
            Some(path) => match read_answers(env, path) {
                Ok(answers) => apply(env, &answers),
                Err(e) => Outcome::failed(e),
            },
            None => {
                let e = Notice::usage("there is nobody to answer the questions");
                Outcome::failed(e.advise("cli.adviceSetup"))
            }
        }
    }

    fn print(&self, data: &SetupResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        if self.undo {
            return ui.done(&text!(texts, "cli.undone"));
        }
        // The state knows the texts in the language of the user only by key.
        if data.steps.is_empty() {
            return print_state(data, ui);
        }
        print_steps(data, texts, ui)
    }

    fn converse(&self, env: &Env, ui: &Ui) -> Option<io::Result<Outcome<()>>> {
        env.person.as_ref()?;
        if self.defaults || self.status || self.undo || self.answers.is_some() {
            return None;
        }
        Some(ask_all(env, ui))
    }
}

/// Key of the short name of a question.
fn topic(id: &str) -> &'static str {
    match id {
        "language" => "cli.setupLanguage",
        "files" => "cli.setupFiles",
        "click" => "cli.setupClick",
        "menu" => "cli.setupMenu",
        "format" => "cli.setupFormat",
        _ => "cli.setupTerminal",
    }
}

fn print_state(data: &SetupResult, ui: &Ui) -> io::Result<()> {
    let mut table = Table::new([Align::Left; 2]);
    for question in &data.questions {
        let current = question.current.as_deref();
        let value = if let Some(e) = &question.unavailable {
            ui.sentence(e)
        } else if current == Some("choose") {
            let ours = data.file_types.iter().filter(|t| t.ours);
            ours.map(|t| t.id.as_str()).collect::<Vec<_>>().join(" ")
        } else {
            current
                .map(|id| answer_text(&question.id, id, &ui.texts))
                .unwrap_or_default()
        };
        table.row([
            ui.out
                .paint(Style::Dim, &ui.texts.text(topic(&question.id), &[])),
            value,
        ]);
    }
    ui.lines(table.lines())
}

/// An answer in the language of the user.
fn answer_text(question: &str, answer: &str, texts: &Texts) -> String {
    let key = match (question, answer) {
        ("language", code) => {
            let language = i18n::available().find(|l| l.code == code);
            return language.map_or(code, |l| l.name).to_owned();
        }
        ("files", "common") => "setup.filesCommon",
        ("files", "all") => "setup.filesAll",
        ("files", "none") => "setup.filesNone",
        ("click", "open") => "setup.clickOpen",
        ("click", "extract") => "setup.clickExtract",
        (_, "yes") => "common.yes",
        (_, "no") => "common.no",
        (_, other) => return other.to_owned(),
    };
    texts.text(key, &[])
}

fn print_steps(data: &SetupResult, texts: &Texts, ui: &Ui) -> io::Result<()> {
    if ui.quiet {
        return Ok(());
    }
    let mut table = Table::new([Align::Left; 2]);
    for step in &data.steps {
        let result = match (step.outcome, &step.error) {
            (SetupOutcome::Done, _) => ui.out.paint(Style::Green, &text!(texts, "cli.stepDone")),
            (SetupOutcome::Unchanged, _) => text!(texts, "cli.stepUnchanged"),
            (SetupOutcome::Confirm, _) => ui
                .out
                .paint(Style::Yellow, &text!(texts, "cli.stepConfirm")),
            (SetupOutcome::Failed, e) => {
                let reason = e.as_ref().map(|e| ui.sentence(e)).unwrap_or_default();
                ui.out
                    .paint(Style::Red, &text!(texts, "cli.stepFailed", reason = reason))
            }
        };
        table.row([texts.text(topic(&step.id), &[]), result]);
    }
    ui.lines(table.lines())?;
    if data
        .steps
        .iter()
        .any(|s| s.outcome == SetupOutcome::Confirm)
    {
        ui.note(&text!(texts, "setup.confirmHow"));
    }
    Ok(())
}

/// Ask one question after the other. Nothing is changed before the last answer.
fn ask_all(env: &Env, ui: &Ui) -> io::Result<Outcome<()>> {
    let cancelled = || Ok(Outcome::failed(Error::cancelled()));
    let mut texts = ui.texts;
    let mut answers = Answers::default();
    let state = env.app.setup();
    let bold = |text: &str| ui.err.paint(Style::Bold, text);
    ui.note(&bold(&text!(texts, "setup.title")));
    ui.note(&text!(texts, "cli.setupKeys"));
    let possible: Vec<&Question> = state
        .questions
        .iter()
        .filter(|q| q.unavailable.is_none())
        .collect();
    for (i, question) in possible.iter().enumerate() {
        ui.note("");
        let number = format!("{}/{}", i + 1, possible.len());
        let text = texts.text(question.text, &[]);
        ui.note(&format!(
            "{}  {}",
            ui.err.paint(Style::Dim, &number),
            bold(&text)
        ));
        ui.note(&ui.err.paint(
            Style::Dim,
            &format!("     {}", texts.text(question.why, &[])),
        ));
        let lines = question.choices.iter().map(|choice| {
            let mut line = choice_text(choice, &texts);
            if let Some(hint) = choice.hint {
                line = format!("{line} - {}", texts.text(hint, &[]));
            }
            if choice.recommended {
                line = format!("{line} ({})", text!(texts, "cli.recommended"));
            }
            line
        });
        let lines: Vec<String> = lines.collect();
        // Somebody who has set it up before starts from there.
        let done_before = env.app.settings().0.setup_done;
        let current = question.current.as_deref().filter(|_| done_before);
        let start = question.choices.iter().position(|c| match current {
            Some(id) => c.id == id,
            None => c.recommended,
        });
        let start = start.unwrap_or(0);
        let Some(picked) = ui.pick(&lines, start, None, &env.control.cancel)? else {
            return cancelled();
        };
        let Some(choice) = question.choices.get(picked) else {
            continue;
        };
        ui.note(&format!("   > {}", choice_text(choice, &texts)));
        let mut answer = choice.id.clone();
        if answer == "choose" {
            match choose_types(env, ui, &texts, &state)? {
                Some(ids) => answer = ids,
                None => return cancelled(),
            }
        }
        if let Err(e) = answers.set(question.id, &answer) {
            return Ok(Outcome::failed(e));
        }
        if question.id == "language"
            && let Some(language) = i18n::available().find(|l| l.code == answer)
        {
            texts = Texts::new(language);
        }
    }
    ui.note("");
    let outcome = apply(env, &answers);
    if let Some(data) = &outcome.data {
        print_steps(data, &texts, ui)?;
    }
    for question in state.questions.iter().filter(|q| q.unavailable.is_some()) {
        let topic = texts.text(topic(question.id), &[]);
        ui.note(&text!(texts, "cli.notAvailable", topic = topic));
    }
    if outcome.error.is_none() && !ui.quiet {
        ui.note(&text!(texts, "cli.setupFinished"));
    }
    Ok(outcome.map(drop))
}

/// Let the user mark file types. Returns their ids separated by commas.
fn choose_types(
    env: &Env,
    ui: &Ui,
    texts: &Texts,
    state: &SetupState,
) -> io::Result<Option<String>> {
    let types: Vec<_> = state.system.iter().flat_map(|s| &s.associations).collect();
    let lines = types.iter().map(|t| {
        let extensions: Vec<String> = t.extensions.iter().map(|e| format!(".{e}")).collect();
        let mut line = format!("{}  {}", visible(&t.name), extensions.join(" "));
        if let Some(program) = t.current.as_deref().filter(|_| !t.ours) {
            line = format!("{line}  ({})", visible(program));
        }
        line
    });
    let lines: Vec<String> = lines.collect();
    let mut marked: Vec<bool> = types.iter().map(|t| t.ours).collect();
    ui.note(&text!(texts, "cli.setupMark"));
    let answer = ui.pick(&lines, 0, Some(&mut marked), &env.control.cancel)?;
    if answer.is_none() {
        return Ok(None);
    }
    let chosen = types.iter().zip(&marked).filter(|(_, marked)| **marked);
    let ids: Vec<&str> = chosen.map(|(t, _)| t.id.as_str()).collect();
    ui.note(&format!(
        "   > {}",
        if ids.is_empty() {
            "-".to_owned()
        } else {
            ids.join(" ")
        }
    ));
    Ok(Some(if ids.is_empty() {
        "none".to_owned()
    } else {
        ids.join(",")
    }))
}
