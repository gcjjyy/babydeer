//! What the documentation shows has to work.

use std::{fs, path::Path};

use babydeer_app::i18n::Texts;
use babydeer_cli::cli;

fn read(name: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The words of a command as a shell sees them, up to a pipe, a redirection or the
/// explanation next to it.
fn words(line: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut quote = None;
    let mut before = ' ';
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, ' ') if before == ' ' => break,
            (None, '|' | '>' | '#' | '&') if before == ' ' => break,
            (None, ' ') => words.push(String::new()),
            (_, c) => words.last_mut().unwrap().push(c),
        }
        before = c;
    }
    words.retain(|w| !w.is_empty() || line.contains("''"));
    words
}

#[test]
fn every_command_in_the_documentation_exists() {
    let mut count = 0;
    for name in [
        "docs/agent-guide.md",
        "docs/CLI.md",
        "skills/babydeer/SKILL.md",
        "AGENTS.md",
    ] {
        let text = read(name);
        let in_code = text.split("```").skip(1).step_by(2).flat_map(str::lines);
        let in_text = text.split("```").step_by(2);
        let in_text = in_text.flat_map(|part| part.split('`').skip(1).step_by(2));
        for line in in_code.chain(in_text).map(str::trim) {
            let Some(at) = line
                .find("babydeer ")
                .filter(|at| *at == 0 || line.contains("="))
            else {
                continue;
            };
            // How a command is written in general, or only its name.
            let command = &line[at..];
            if command.contains(['<', '[', '…']) || !command.contains(['.', '-']) {
                continue;
            }
            let args = words(command);
            let translated = cli::translate_habits(args.iter().map(Into::into).collect()).unwrap();
            let result = cli::command(&Texts::english()).try_get_matches_from(translated);
            if let Err(e) = result {
                assert!(!e.use_stderr(), "{name}: {command}\n{e}");
            }
            count += 1;
        }
    }
    assert!(count >= 30, "{count}");
}

/// Advice about options that do not exist would be worse than none.
#[test]
fn every_option_in_a_hint_exists() {
    let mut cli = cli::command(&Texts::english());
    cli.build();
    let options: Vec<String> = cli
        .get_subcommands()
        .flat_map(|c| c.get_arguments().filter_map(clap::Arg::get_long))
        .map(str::to_owned)
        .collect();
    for language in ["en", "ko"] {
        let texts: serde_json::Map<_, _> =
            serde_json::from_str(&read(&format!("locales/{language}/cli.json"))).unwrap();
        for (key, text) in texts {
            let text = text.to_string();
            for option in text.split("--").skip(1) {
                let end = option.find(|c: char| !c.is_ascii_lowercase() && c != '-');
                let option = &option[..end.unwrap_or(option.len())];
                assert!(
                    options.iter().any(|o| o == option),
                    "{language} {key}: --{option}"
                );
            }
        }
    }
}
